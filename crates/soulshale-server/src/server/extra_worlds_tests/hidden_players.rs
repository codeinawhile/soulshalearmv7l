use super::*;
use crate::player_list::{PlayerList, Uuid as PlayerUuid};
use soulshale_abi::Uuid as AbiUuid;
use soulshale_plugin::{Command, Load, Plugin, raw};
use soulshale_plugin_host::GlobalWorlds as _;
use soulshale_plugin_host::api::PlayersWrite as _;
use soulshale_protocol::packets::play::clientbound::{
    AddEntity, PlayerInfoRemove, PlayerInfoUpdate, RemoveEntities, SystemChat,
};
use soulshale_protocol::{Decode as _, Packet};

/// What a client gets.
#[derive(Default)]
struct Client(Mutex<Vec<Vec<u8>>>);

impl soulshale_game::player::PacketSink for Client {
    fn send_body(&self, body: Vec<u8>) -> bool {
        self.0.lock().unwrap().push(body);
        true
    }
    fn send_shared(&self, packet: &Arc<soulshale_protocol::SharedPacket>) -> bool {
        self.send_body(packet.body().to_vec())
    }
    fn close(&self) {}
    fn is_closed(&self) -> bool {
        false
    }
    fn latency_ms(&self) -> u32 {
        0
    }
}

impl Client {
    /// The ids of the packets since the last call that name `uuid` (its spawn, its tab list
    /// entry, its waypoint) or remove entities.
    fn about(&self, uuid: u128) -> Vec<i32> {
        let wire = uuid.to_be_bytes();
        let packets = std::mem::take(&mut *self.0.lock().unwrap());
        (packets.iter())
            .filter_map(|body| {
                Some((
                    soulshale_protocol::codec::Reader::new(body).varint().ok()?,
                    body,
                ))
            })
            .filter(|(id, body)| {
                *id == RemoveEntities::ID || body.windows(wire.len()).any(|w| w == wire)
            })
            .map(|(id, _)| id)
            .collect()
    }
}

const VIEWER: u128 = 0x1111_2222_3333_4444_5555_6666_7777_0001;
const HIDDEN: u128 = 0x1111_2222_3333_4444_5555_6666_7777_0002;

/// `hideEntity` (or `showEntity`) of `entity` for the viewer, by a plugin that has the world.
fn hide(server: &mut Server, entity: u128, hidden: bool) {
    let frame = Arc::clone(&server.frame);
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    let mut world = crate::plugins::PluginWorld(worlds.world(0).unwrap(), &*frame);
    let (viewer, entity) = (AbiUuid::from_u128(VIEWER), AbiUuid::from_u128(entity));
    world.set_entity_hidden(viewer, entity, hidden).unwrap();
}

/// `setVisibleByDefault` of the hidden player, by a plugin that has the world.
fn by_default(server: &mut Server, visible: bool) {
    use soulshale_abi::{Value, entities::prop::VISIBLE_BY_DEFAULT};
    use soulshale_plugin_host::api::{EntitiesRead as _, EntitiesWrite as _};
    let frame = Arc::clone(&server.frame);
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    let mut world = crate::plugins::PluginWorld(worlds.world(0).unwrap(), &*frame);
    let id = AbiUuid::from_u128(HIDDEN);
    let value = world.get(id, VISIBLE_BY_DEFAULT).unwrap();
    let value = Value {
        f: f64::from(u8::from(visible)),
        i: i64::from(visible),
        ..value
    };
    world.set(id, VISIBLE_BY_DEFAULT, &value).unwrap();
}

fn steps(server: &mut Server, n: u32) {
    for _ in 0..n {
        server.step_once();
    }
}

/// Ticks until the client has the entity `uuid`: the chunks of a player that just joined load
/// in their own time, and the tracker looks again only when the player or the entity moved to
/// another chunk. The packets about it so far.
fn step_until_seen(server: &mut Server, client: &Client, uuid: u128) -> Vec<i32> {
    let deadline = Instant::now() + WAIT;
    let mut seen = client.about(uuid);
    while !seen.contains(&AddEntity::ID) {
        assert!(Instant::now() < deadline, "never seen: {seen:?}");
        let mut worlds = lent::LentWorlds::new(server);
        worlds.lend();
        let entities = worlds.world(0).unwrap().entities_mut();
        let viewer = entities.player_by_uuid(VIEWER).unwrap();
        let viewer = entities.player_mut(viewer).unwrap();
        viewer.connection.movement.chunk_move = true;
        drop(worlds);
        steps(server, 1);
        seen.extend(client.about(uuid));
    }
    seen
}

fn players(server: &Server) -> &PlayerList {
    &server.global.roster.players
}

fn names(server: &Server) -> Vec<String> {
    let seen = players(server).visible_to(PlayerUuid(VIEWER));
    seen.into_iter().map(|p| p.name).collect()
}

/// A hidden player leaves the client at once, first the entity, then the tab list entry, and
/// nothing names it any more: no movement, no waypoint, no entry in `/list` or the suggested
/// names. Shown again it all comes back.
#[test]
fn a_hidden_player_is_gone_everywhere() {
    let (dir, mut server) = start("hidden-player", "");
    let client = Arc::new(Client::default());
    let _viewer = server.join_unread("Viewer", VIEWER, Some(Arc::clone(&client) as _), 2);
    server.step_until_held(WorldId(0), VIEWER);
    let _hidden = server.join_unread("Vanished", HIDDEN, None, 2);
    server.step_until_held(WorldId(0), HIDDEN);
    let seen = step_until_seen(&mut server, &client, HIDDEN);
    assert!(seen.len() >= 3, "entry, spawn and waypoint: {seen:?}");
    steps(&mut server, 2);
    client.about(HIDDEN);
    assert_eq!(names(&server), ["Viewer", "Vanished"]);

    hide(&mut server, HIDDEN, true);
    assert_eq!(
        client.about(HIDDEN),
        [RemoveEntities::ID, PlayerInfoRemove::ID]
    );
    // Again: nothing more to remove.
    hide(&mut server, HIDDEN, true);
    assert_eq!(client.about(HIDDEN), [0; 0]);
    assert_eq!(names(&server), ["Viewer"]);
    steps(&mut server, 1);
    // The waypoint goes with the tick's update; its packet names the player once.
    assert_eq!(client.about(HIDDEN).len(), 1);
    server.run_console_command("tp Vanished 5.5 -60 5.5");
    server.run_console_command("gamemode creative Vanished");
    steps(&mut server, 3);
    assert_eq!(client.about(HIDDEN), [0; 0]);

    hide(&mut server, HIDDEN, false);
    steps(&mut server, 2);
    assert!(client.about(HIDDEN).len() >= 3);
    assert_eq!(names(&server), ["Viewer", "Vanished"]);
    // Hidden and shown in one go, the client gets it anew (how plugins refresh a player).
    hide(&mut server, HIDDEN, true);
    hide(&mut server, HIDDEN, false);
    steps(&mut server, 1);
    let seen = client.about(HIDDEN);
    assert_eq!(seen[..2], [RemoveEntities::ID, PlayerInfoRemove::ID]);
    assert!(seen.len() >= 4, "{seen:?}");
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// The first `hideEntity` of a tick counts for what enters in the same tick.
#[test]
fn a_mob_hidden_as_it_enters_never_shows() {
    let (dir, mut server) = start("hidden-mob", "");
    let client = Arc::new(Client::default());
    let _viewer = server.join_unread("Viewer", VIEWER, Some(Arc::clone(&client) as _), 2);
    server.step_until_held(WorldId(0), VIEWER);
    let summon = |uuid: u128| {
        let [a, b, c, d]: [i32; 4] = std::array::from_fn(|i| {
            let wire = uuid.to_be_bytes();
            i32::from_be_bytes(wire[i * 4..][..4].try_into().unwrap())
        });
        format!("execute at Viewer run summon zombie ~ ~ ~ {{NoAI:1b,UUID:[I;{a},{b},{c},{d}]}}")
    };
    // One that shows, to know that the check sees it.
    server.run_console_command(&summon(HIDDEN));
    step_until_seen(&mut server, &client, HIDDEN);
    let mob = HIDDEN + 1;
    // The entity phase has not run since: the tracker has not paired it yet.
    hide(&mut server, mob, true);
    server.run_console_command(&summon(mob));
    steps(&mut server, 3);
    assert_eq!(client.about(mob), [0; 0]);
    // The hide goes with the mob (Paper's `onEntityRemove`).
    server.run_console_command("kill @e[type=zombie]");
    steps(&mut server, 25);
    let told = |server: &Server| {
        let (_, presence) = players(server).presence(PlayerUuid(VIEWER)).unwrap();
        presence.told(mob)
    };
    assert_eq!(told(&server), None);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// A hide ends with the hidden player's session, and its tab list entry goes to nobody before
/// its join listeners ran.
#[test]
fn a_hide_ends_with_the_session_and_an_entry_waits_for_the_join() {
    let (dir, mut server) = start("hidden-session", "");
    let client = Arc::new(Client::default());
    let _viewer = server.join_unread("Viewer", VIEWER, Some(Arc::clone(&client) as _), 2);
    server.step_until_held(WorldId(0), VIEWER);
    let _hidden = server.join_unread("Vanished", HIDDEN, None, 2);
    server.step_until_held(WorldId(0), HIDDEN);
    hide(&mut server, HIDDEN, true);

    let list = PlayerList::new(5);
    for mut entry in players(&server).snapshot() {
        entry.listed = entry.uuid.0 == VIEWER;
        assert!(list.add(entry));
    }
    let (_, presence) = list.presence(PlayerUuid(VIEWER)).unwrap();
    presence.forget_told(HIDDEN);
    client.about(HIDDEN);
    let update = |list: &PlayerList| {
        let entries = list.info_entries();
        list.broadcast_info(&soulshale_game::player::player_info_add(&entries), None);
        client.about(HIDDEN).len()
    };
    assert_eq!(update(&list), 0, "its join listeners have not run");
    assert_eq!(list.list(PlayerUuid(VIEWER)).len(), 1);
    // Hidden meanwhile: neither an entry nor its removal.
    list.change_sight(HIDDEN, |_| {
        assert!(presence.tell(HIDDEN, None, Some(false)));
    })
    .send();
    assert_eq!(list.list(PlayerUuid(HIDDEN)).len(), 2);
    assert_eq!(update(&list), 0);
    assert!(
        list.listed_at(PlayerUuid(HIDDEN))
            .contains(&PlayerUuid(HIDDEN))
    );
    assert!(
        !list
            .listed_at(PlayerUuid(HIDDEN))
            .contains(&PlayerUuid(VIEWER))
    );

    // Gone, it is forgotten: back again, the viewer sees it.
    let gone = list.remove(PlayerUuid(HIDDEN)).unwrap();
    assert_eq!(presence.told(HIDDEN), None);
    assert!(list.add(gone));
    assert_eq!(update(&list), 1);
    // Hidden by default, only those told to see it do.
    let (_, own) = list.presence(PlayerUuid(HIDDEN)).unwrap();
    own.set_hidden_by_default(true);
    assert_eq!(list.visible_to(PlayerUuid(VIEWER)).len(), 1);
    assert_eq!(list.visible_to(PlayerUuid(HIDDEN)).len(), 2);
    assert!(presence.tell(HIDDEN, None, Some(true)));
    assert_eq!(list.visible_to(PlayerUuid(VIEWER)).len(), 2);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// Of two players that join in one tick, the second does not get the join message of the first
/// (`PlayerList.placeNewPlayer`); the one already there gets both, and all see each other.
#[test]
fn a_join_message_goes_to_nobody_who_is_still_joining() {
    let (dir, mut server) = start("joins-in-one-tick", "");
    let clients: [Arc<Client>; 3] = std::array::from_fn(|_| Arc::default());
    let join = |server: &mut Server, i: usize| {
        let name = ["Viewer", "First", "Second"][i];
        server.join_unread(
            name,
            VIEWER + i as u128,
            Some(Arc::clone(&clients[i]) as _),
            2,
        )
    };
    let _viewer = join(&mut server, 0);
    server.step_until_held(WorldId(0), VIEWER);
    let _first = join(&mut server, 1);
    let _second = join(&mut server, 2);
    server.step_until_held(WorldId(0), VIEWER + 1);
    server.step_until_held(WorldId(0), VIEWER + 2);
    // How many packets of this kind with these bytes the client got.
    let gets = |i: usize, kind: i32, bytes: &[u8]| {
        let packets = clients[i].0.lock().unwrap();
        (packets.iter())
            .filter(|body| {
                let id = soulshale_protocol::codec::Reader::new(body).varint();
                id.is_ok_and(|id| id == kind) && body.windows(bytes.len()).any(|w| w == bytes)
            })
            .count()
    };
    let messages = |i| [b"First".as_slice(), b"Second"].map(|name| gets(i, SystemChat::ID, name));
    assert_eq!([0, 1, 2].map(messages), [[1, 1], [1, 1], [0, 1]]);
    for (i, other) in [(0, 1), (0, 2), (1, 0), (1, 2), (2, 0), (2, 1)] {
        let uuid = (VIEWER + other).to_be_bytes();
        assert_eq!(gets(i, PlayerInfoUpdate::ID, &uuid), 1, "{other} at {i}");
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// `can_see` and `hidden_from` read back who the viewer may not see, from any thread: by
/// default, for one viewer, in another world, and no longer after the player quit.
#[test]
fn plugins_read_what_is_hidden_from_a_viewer() {
    const NETHER: WorldId = WorldId(1);

    let (dir, mut server) = start("hidden-read", "");
    let _viewer = server.join_unread("Viewer", VIEWER, None, 2);
    server.step_until_held(WorldId(0), VIEWER);
    let hidden = server.join_unread("Vanished", HIDDEN, None, 2);
    server.step_until_held(WorldId(0), HIDDEN);
    let services = server.services();
    let caller = Caller::server();
    let id = AbiUuid::from_u128;
    let sees = |viewer: u128, entity: u128| {
        PlayersGlobal::can_see(&services, &caller, id(viewer), id(entity)).map_err(|e| e.code)
    };
    let hidden_from = |viewer: u128| {
        let mut out = Vec::new();
        PlayersGlobal::hidden_from(&services, &caller, id(viewer), &mut |u| {
            out.push(u.to_u128());
        })
        .map(|()| out)
        .map_err(|e| e.code)
    };
    assert_eq!(sees(VIEWER, HIDDEN), Ok(true));
    assert_eq!(hidden_from(VIEWER), Ok(vec![]));

    // Hidden by default: from the others, not from itself; then shown to the viewer again.
    by_default(&mut server, false);
    assert_eq!(sees(VIEWER, HIDDEN), Ok(false));
    assert_eq!(hidden_from(VIEWER), Ok(vec![HIDDEN]));
    assert_eq!(sees(HIDDEN, HIDDEN), Ok(true));
    assert_eq!(hidden_from(HIDDEN), Ok(vec![]));
    hide(&mut server, HIDDEN, false);
    assert_eq!(sees(VIEWER, HIDDEN), Ok(true));
    assert_eq!(hidden_from(VIEWER), Ok(vec![]));
    by_default(&mut server, true);

    // Hidden for the viewer only, also from another world, and with another entity.
    let mob = HIDDEN + 1;
    assert_eq!(sees(VIEWER, mob), Err(status::NOT_FOUND));
    hide(&mut server, HIDDEN, true);
    hide(&mut server, mob, true);
    server.run_console_command("execute in minecraft:the_nether run tp Vanished 0 100 0");
    server.step_until_held(NETHER, HIDDEN);
    assert_eq!(sees(VIEWER, HIDDEN), Ok(false));
    assert_eq!(sees(VIEWER, mob), Ok(false));
    assert_eq!(sees(HIDDEN, VIEWER), Ok(true));
    assert_eq!(hidden_from(VIEWER), Ok(vec![HIDDEN, mob]));

    // The hide ends with the session.
    drop(hidden);
    let deadline = Instant::now() + WAIT;
    while players(&server).contains(PlayerUuid(HIDDEN)) {
        assert!(Instant::now() < deadline, "never quits");
        server.step_once();
    }
    assert_eq!(sees(VIEWER, HIDDEN), Err(status::NOT_FOUND));
    assert_eq!(hidden_from(VIEWER), Ok(vec![mob]));
    assert_eq!(hidden_from(HIDDEN), Err(status::NOT_FOUND));
    let _hidden = server.join_unread("Vanished", HIDDEN, None, 2);
    server.step_until_held(WorldId(0), HIDDEN);
    assert_eq!(sees(VIEWER, HIDDEN), Ok(true));
    assert_eq!(hidden_from(VIEWER), Ok(vec![mob]));
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// A native plugin whose commands hide the player from the viewer, show it again and take back
/// what it said.
struct Vanish;

impl Plugin for Vanish {
    fn load(load: &mut Load<Self>) -> soulshale_plugin::Result<Self> {
        for (command, hidden) in [("vanish", true), ("appear", false)] {
            load.command(Command::literal(command).executes(move |_, ctx, _| {
                let id = AbiUuid::from_u128;
                raw::players::set_entity_hidden(ctx, id(VIEWER), id(HIDDEN), hidden)?;
                Ok(1)
            }))?;
        }
        load.command(Command::literal("unsay").executes(move |_, ctx, _| {
            let id = AbiUuid::from_u128;
            raw::players::clear_entity_hidden(ctx, id(VIEWER), id(HIDDEN))?;
            Ok(1)
        }))?;
        Ok(Self)
    }
}

extern "C" fn vanish() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Vanish>>()
}

/// Loads and enables [`Vanish`].
fn enable_vanish(server: &mut Server) -> soulshale_plugin_host::PluginHost {
    let host = server.global.plugin.plugins.clone();
    let manifest = "id = \"vanish\"\nname = \"vanish\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"vanish\"\n";
    host.load_linked(manifest, vanish)
        .expect("the plugin loads");
    let on = host.enable_linked("vanish", &mut lent::LentWorlds::new(server));
    assert_eq!(on, soulshale_plugin_host::Switched::On { pack: false });
    // The SDK's hook logs panics in the plugin's name: this test's own would not be seen.
    drop(std::panic::take_hook());
    host
}

/// Runs a command of [`Vanish`].
fn native(server: &mut Server, command: &str) {
    server.run_console_command(command);
    steps(server, 2);
}

/// A player stays hidden while any plugin hides it: neither a native plugin nor another one (the
/// Bukkit layer; here the server's own call) shows whom the other hides. A plugin that is turned
/// off hides nobody any more.
#[test]
fn a_player_stays_hidden_while_any_plugin_hides_it() {
    if !own_process::is_own(
        module_path!(),
        "a_player_stays_hidden_while_any_plugin_hides_it",
    ) {
        return;
    }
    let (dir, mut server) = start("hidden-votes", "");
    let client = Arc::new(Client::default());
    let _viewer = server.join_unread("Viewer", VIEWER, Some(Arc::clone(&client) as _), 2);
    server.step_until_held(WorldId(0), VIEWER);
    let _hidden = server.join_unread("Vanished", HIDDEN, None, 2);
    server.step_until_held(WorldId(0), HIDDEN);
    step_until_seen(&mut server, &client, HIDDEN);
    let host = enable_vanish(&mut server);
    steps(&mut server, 1);
    let services = server.services();
    // Whether the viewer sees the player, and what the server's own caller learns of the others.
    let sees = || {
        let (viewer, entity) = (AbiUuid::from_u128(VIEWER), AbiUuid::from_u128(HIDDEN));
        let caller = Caller::server();
        (
            PlayersGlobal::can_see(&services, &caller, viewer, entity).unwrap(),
            PlayersGlobal::told_by_others(&services, &caller, viewer, entity).unwrap(),
        )
    };

    // The native plugin does not show whom the layer hides.
    hide(&mut server, HIDDEN, true);
    native(&mut server, "appear");
    assert_eq!(sees(), (false, -1));
    // And the other way round: the client gets nothing of the player.
    native(&mut server, "vanish");
    client.about(HIDDEN);
    hide(&mut server, HIDDEN, false);
    steps(&mut server, 2);
    assert_eq!(sees(), (false, 0));
    assert_eq!(client.about(HIDDEN), [0; 0]);
    native(&mut server, "appear");
    assert_eq!(sees(), (true, -1));
    assert!(client.about(HIDDEN).contains(&AddEntity::ID));

    // Turned off, its hide goes, not that of the others.
    native(&mut server, "vanish");
    assert_eq!(sees(), (false, 0));
    client.about(HIDDEN);
    host.turn_off(
        "vanish",
        &mut lent::LentWorlds::new(&mut server),
        Box::new(|_| ()),
    )
    .expect("the plugin stops");
    assert_eq!(sees(), (true, -1));
    steps(&mut server, 2);
    assert!(client.about(HIDDEN).contains(&AddEntity::ID));
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// Two players that die in the same tick leave each other's client and a third one's once: their
/// bodies wait for the respawn and are not announced again, neither to a client that comes near nor
/// when they quit.
#[test]
fn a_dead_player_is_removed_once() {
    let (dir, mut server) = start("dead-players", "");
    let other = HIDDEN + 1;
    let clients = [VIEWER, HIDDEN, other].map(|uuid| (uuid, Arc::new(Client::default())));
    let mut joined = Vec::new();
    for (uuid, client) in &clients {
        let name = format!("Player{}", uuid & 7);
        joined.push(server.join_unread(&name, *uuid, Some(Arc::clone(client) as _), 2));
        server.step_until_held(WorldId(0), *uuid);
    }
    // Until the clients count as loaded nothing hurts the players.
    steps(&mut server, 65);
    // Their chunks came one after the other: the tracker looks at all of them again.
    let mut worlds = lent::LentWorlds::new(&mut server);
    worlds.lend();
    for (_, player) in worlds.world(0).unwrap().entities_mut().all_players_mut() {
        player.connection.movement.chunk_move = true;
    }
    drop(worlds);
    steps(&mut server, 2);
    let network_ids = clients.each_ref().map(|(uuid, _)| {
        let Worlds::Sequential(worlds) = &server.worlds else {
            panic!("sequential worlds");
        };
        let entities = worlds[0].as_ref().unwrap().entities();
        let id = entities.player_by_uuid(*uuid).unwrap();
        entities.store.get(id).unwrap().network_id().0
    });
    let removed = |client: &Client| {
        let packets = std::mem::take(&mut *client.0.lock().unwrap());
        let mut ids: Vec<i32> = (packets.iter())
            .filter_map(|body| {
                let mut r = soulshale_protocol::codec::Reader::new(body);
                let remove = r.varint().ok()? == RemoveEntities::ID;
                remove.then(|| RemoveEntities::decode(&mut r).unwrap().ids.0)
            })
            .flatten()
            .filter(|id| network_ids.contains(id))
            .collect();
        ids.sort_unstable();
        ids
    };
    for (_, client) in &clients {
        assert_eq!(removed(client), [0; 0]);
    }
    let [near, first, second] = network_ids;
    server.run_console_command("kill Player2");
    server.run_console_command("kill Player3");
    steps(&mut server, 25);
    let got = clients.each_ref().map(|(_, client)| removed(client));
    assert_eq!(
        got,
        [vec![first, second], vec![near, second], vec![near, first]]
    );

    server.run_console_command("tp Player1 40.5 -60 0.5");
    steps(&mut server, 2);
    server.run_console_command("tp Player1 0.5 -60 0.5");
    let seen = clients[0].1.about(HIDDEN);
    assert!(!seen.contains(&AddEntity::ID), "{seen:?}");
    joined.truncate(1);
    steps(&mut server, 5);
    assert_eq!(server.global.roster.players.count(), 1);
    assert_eq!(removed(&clients[0].1), [0; 0]);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// A plugin's hide outlasts another plugin's change of the default, whichever came first, and
/// taking it back shows nobody who is hidden by default. What the plugin that changes the default
/// said itself goes, as in Bukkit.
#[test]
fn a_hide_outlasts_another_plugins_change_of_the_default() {
    if !own_process::is_own(
        module_path!(),
        "a_hide_outlasts_another_plugins_change_of_the_default",
    ) {
        return;
    }
    let (dir, mut server) = start("hidden-default", "");
    let client = Arc::new(Client::default());
    let _viewer = server.join_unread("Viewer", VIEWER, Some(Arc::clone(&client) as _), 2);
    server.step_until_held(WorldId(0), VIEWER);
    let _hidden = server.join_unread("Vanished", HIDDEN, None, 2);
    server.step_until_held(WorldId(0), HIDDEN);
    step_until_seen(&mut server, &client, HIDDEN);
    let _host = enable_vanish(&mut server);
    steps(&mut server, 1);
    let services = server.services();
    let sees = || {
        let (viewer, entity) = (AbiUuid::from_u128(VIEWER), AbiUuid::from_u128(HIDDEN));
        PlayersGlobal::can_see(&services, &Caller::server(), viewer, entity).unwrap()
    };

    // Hidden before the default goes off, then while it is off: when the default is on again, the
    // client gets nothing of the player.
    for hide_first in [true, false] {
        if hide_first {
            native(&mut server, "vanish");
        }
        by_default(&mut server, false);
        if !hide_first {
            native(&mut server, "vanish");
        }
        steps(&mut server, 1);
        client.about(HIDDEN);
        by_default(&mut server, true);
        steps(&mut server, 2);
        assert!(!sees(), "{hide_first}");
        assert_eq!(client.about(HIDDEN), [0; 0], "{hide_first}");
        native(&mut server, "unsay");
        assert!(sees(), "{hide_first}");
        assert!(client.about(HIDDEN).contains(&AddEntity::ID));
    }

    // The other way round: the plugin ends its hide, the player stays hidden by default. A show
    // still shows it, until it is taken back or the default changes.
    native(&mut server, "vanish");
    by_default(&mut server, false);
    client.about(HIDDEN);
    native(&mut server, "unsay");
    assert!(!sees());
    assert_eq!(client.about(HIDDEN), [0; 0]);
    native(&mut server, "appear");
    assert!(sees());
    client.about(HIDDEN);
    native(&mut server, "unsay");
    assert!(!sees());
    let gone = client.about(HIDDEN);
    assert_eq!(gone[..2], [RemoveEntities::ID, PlayerInfoRemove::ID]);
    native(&mut server, "appear");
    by_default(&mut server, true);
    by_default(&mut server, false);
    assert!(!sees());

    // Who changes the default forgets its own hide with it.
    hide(&mut server, HIDDEN, true);
    by_default(&mut server, true);
    assert!(sees());
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
