//! The kicks the server decides outside commands: a second login, a connection that does not
//! answer, a refused resource pack and packets that break the rules. Plugins hear of each with
//! every world lent, and a second login never doubles a player or its items.

use std::sync::atomic::{AtomicBool, Ordering};

use soulshale_abi::events::kick_cause;
use soulshale_data::item::ids as items;
use soulshale_game::item::ItemStack;
use soulshale_game::player::ChatMessage;
use soulshale_net::KickCause;
use soulshale_plugin::{Event, Load, Plugin, event};
use soulshale_plugin_bridge::PluginFrame as _;
use soulshale_protocol::Inbound;
use soulshale_protocol::chat::{ChatTypeBound, MessageSignature};
use soulshale_protocol::client::{ClientError, TestClient};
use soulshale_protocol::packets::handshake::Intent;
use soulshale_protocol::packets::play::serverbound::{
    Attack, ChatCommand, Hand, Interact, MoveFlags, MovePlayerPos, PlayerLoaded, SetCarriedItem,
};
use soulshale_protocol::sets::{ClientboundPlay, ServerboundPlay};
use soulshale_protocol::text::Component;
use soulshale_protocol::types::{LpVec3, Uuid as WireUuid};

use super::travel::on;
use super::*;

/// The cause of each kick since the last look, and whether the handler could read the player's
/// world and another one.
static HEARD: Mutex<Vec<(u32, bool)>> = Mutex::new(Vec::new());
/// The ids of the unknown entities players used.
static UNKNOWN: Mutex<Vec<i32>> = Mutex::new(Vec::new());
/// Whether the plugin cancels the kicks.
static KEEP: AtomicBool = AtomicBool::new(false);

struct Hears;

impl Plugin for Hears {
    fn load(load: &mut Load<Self>) -> soulshale_plugin::Result<Self> {
        load.on::<event::PlayerKick>()
            .nested()
            .handle(|_, ctx, e| {
                let any = soulshale_plugin::Key::NONE;
                let at = ctx.entity(e.player()).location()?;
                let other = soulshale_plugin::World::find("minecraft:arena")
                    .or_else(|_| soulshale_plugin::World::find("arena"))?;
                let read = [at.world, other.0]
                    .iter()
                    .all(|&w| ctx.world(w).entities_near(at.pos, 8.0, any).is_ok());
                HEARD.lock().unwrap().push((e.cause(), read));
                if KEEP.load(Ordering::Relaxed) {
                    e.cancel();
                }
                Ok(())
            })?;
        load.on::<event::PlayerUseUnknownEntity>()
            .handle(|_, _, e| {
                UNKNOWN.lock().unwrap().push(e.entity_id());
                Ok(())
            })?;
        Ok(Self)
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Hears>>()
}

/// A client of the player Alice, on its own thread: the reason it was disconnected with.
fn client(server: &Server) -> std::thread::JoinHandle<String> {
    let opener = server.virtual_opener().unwrap();
    let named = soulshale_platform::thread::named("Alice".to_owned());
    let spawned = named.spawn(move || {
        let mut client = TestClient::new(crate::test_bot::Stream::open(&opener, "Alice"));
        let joined = client
            .handshake("localhost", 25565, Intent::Login)
            .and_then(|()| client.login("Alice", None))
            .and_then(|_| client.configure());
        if let Err(e) = joined {
            return e.to_string();
        }
        loop {
            match client.recv_raw() {
                Ok(body) => {
                    if let Ok(ClientboundPlay::Disconnect(d)) = ClientboundPlay::decode(&body) {
                        return d.reason.plain();
                    }
                }
                Err(ClientError::Disconnected(reason)) => return reason,
                Err(e) => return e.to_string(),
            }
        }
    });
    spawned.unwrap()
}

/// Ticks until `done`.
fn until(server: &mut Server, what: &str, done: impl Fn(&mut Server) -> bool) {
    let deadline = Instant::now() + WAIT;
    while !done(server) {
        assert!(Instant::now() < deadline, "{what}");
        server.step_once();
    }
}

fn heard() -> Vec<(u32, bool)> {
    std::mem::take(&mut *HEARD.lock().unwrap())
}

fn sink(server: &Server, uuid: u128) -> Arc<dyn soulshale_game::player::PacketSink> {
    let players = &server.global.roster.players;
    players
        .connection(crate::player_list::Uuid(uuid))
        .unwrap()
        .0
}

/// The diamonds of all players and on the ground of the overworld, and its players.
fn diamonds(server: &mut Server) -> (i32, usize) {
    on(server, WorldId(0), |w| {
        let entities = w.entities();
        let diamond = |s: &ItemStack| {
            if s.item == items::DIAMOND.0 {
                s.count
            } else {
                0
            }
        };
        let ground: i32 = (entities.store.ids())
            .filter_map(|id| entities.item(id))
            .map(|i| diamond(&i.stack))
            .sum();
        let (mut held, mut players) = (0, 0);
        for (_, p) in entities.all_players() {
            players += 1;
            held += p.inventory.items.iter().map(diamond).sum::<i32>();
            held += diamond(p.inventory.carried());
        }
        (ground + held, players)
    })
}

#[test]
fn plugins_hear_of_kicks_the_server_decides() {
    if !own_process::is_own(module_path!(), "plugins_hear_of_kicks_the_server_decides") {
        return;
    }
    let (dir, mut server) = start(
        "asked-kicks",
        "[extra-worlds.arena]\ngenerator = \"void\"\n",
    );
    let host = server.global.plugin.plugins.clone();
    let manifest = "id = \"hears\"\nname = \"hears\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"hears\"\n";
    host.load_linked(manifest, entry).expect("the plugin loads");
    let turned = host.enable_linked("hears", &mut lent::LentWorlds::new(&mut server));
    assert_eq!(turned, soulshale_plugin_host::Switched::On { pack: false });
    // The SDK's hook logs panics in the plugin's name: this test's own would not be seen.
    drop(std::panic::take_hook());

    let alice = WireUuid::offline("Alice").0;
    let first = client(&server);
    until(&mut server, "Alice joins", |s| {
        s.holds_player(WorldId(0), alice)
    });
    on(&mut server, WorldId(0), |w| {
        let id = w.entities().player_by_uuid(alice).unwrap();
        let inventory = &mut w.entities_mut().player_mut(id).unwrap().inventory;
        inventory.items[0] = ItemStack::new(items::DIAMOND.0, 5);
        *inventory.carried_mut() = ItemStack::new(items::DIAMOND.0, 3);
    });

    // A second login while the plugin keeps the player: nothing changes, and the new one gives up
    // after Vanilla's limit.
    KEEP.store(true, Ordering::Relaxed);
    let old = sink(&server, alice);
    let second = client(&server);
    until(&mut server, "the login is heard", |_| {
        !HEARD.lock().unwrap().is_empty()
    });
    assert_eq!(heard(), [(kick_cause::DUPLICATE_LOGIN, true)]);
    until(&mut server, "the second login ends", |_| {
        second.is_finished()
    });
    assert_eq!(second.join().unwrap(), "multiplayer.disconnect.slow_login");
    assert!(Arc::ptr_eq(&old, &sink(&server, alice)) && !old.is_closed());
    assert_eq!(diamonds(&mut server), (8, 1));
    assert_eq!(heard(), [], "once for a login");

    // The network's kicks of the player in the game, which a plugin may refuse too.
    let hook = crate::plugins::asked_kicks::hook(&server.frame.plugin_arc());
    let ask = |server: &Server, cause: KickCause| {
        let details = (server.global.roster.players)
            .with(crate::player_list::Uuid(alice), |p| p.details.clone());
        let details = details.flatten().unwrap();
        hook.ask(WireUuid(alice), &details, &Component::text("out"), cause)
    };
    for (cause, told) in [
        (KickCause::Timeout, kick_cause::TIMEOUT),
        (KickCause::ResourcePack, kick_cause::RESOURCE_PACK),
    ] {
        // Asked twice before the server looks: one event.
        assert!(ask(&server, cause) && ask(&server, cause));
        server.step_once();
        assert_eq!(heard(), [(told, true)]);
        assert!(server.holds_player(WorldId(0), alice) && !old.is_closed());
    }

    // The plugin lets the second login through: the old player is gone and saved before the new
    // one joins, with every item once.
    KEEP.store(false, Ordering::Relaxed);
    let third = client(&server);
    until(&mut server, "the first login ends", |_| first.is_finished());
    assert_eq!(
        first.join().unwrap(),
        "multiplayer.disconnect.duplicate_login"
    );
    until(&mut server, "the third login joins", |s| {
        s.holds_player(WorldId(0), alice)
    });
    assert_eq!(heard(), [(kick_cause::DUPLICATE_LOGIN, true)]);
    assert!(old.is_closed() && !Arc::ptr_eq(&old, &sink(&server, alice)));
    assert_eq!(diamonds(&mut server), (8, 1));

    // The connection closes before the event runs: no event, and the player leaves although the
    // plugin would keep it.
    KEEP.store(true, Ordering::Relaxed);
    assert!(ask(&server, KickCause::Timeout));
    sink(&server, alice).close();
    until(&mut server, "Alice leaves", |s| {
        !s.holds_player(WorldId(0), alice)
    });
    assert_eq!(heard(), []);
    drop(third);

    broken_rules(&mut server);
    invalid_attacks(&mut server);
    commanded(&mut server);

    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// Kicks for packets that break the rules, and for chat that is never acknowledged.
fn broken_rules(server: &mut Server) {
    // A client breaks the rules and the plugin keeps it: the bad packets do nothing, those after
    // them count, each once.
    let bob = server.join_unread("Bob", 2, None, 2);
    server.step_until_held(WorldId(0), 2);
    // As it comes from the connection.
    let impossible = || {
        let packet = ServerboundPlay::MovePlayerPos(MovePlayerPos {
            x: f64::NAN,
            y: 0.0,
            z: 0.0,
            flags: MoveFlags::default(),
        });
        ServerboundPlay::decode(&packet.encode_body()).unwrap()
    };
    let illegal = ServerboundPlay::ChatCommand(ChatCommand {
        command: "say \u{7}".to_owned(),
    });
    let slot = ServerboundPlay::SetCarriedItem(SetCarriedItem { slot: 3 });
    for packet in [impossible(), illegal, slot] {
        assert!(bob.try_send(Inbound { seq: 0, packet }));
    }
    until(server, "Bob's last packet counts", |s| {
        on(s, WorldId(0), |w| {
            let id = w.entities().player_by_uuid(2).expect("Bob stays");
            w.entities().player(id).unwrap().inventory.selected == 3
        })
    });
    // Chat comes before the other packets of a tick.
    assert_eq!(
        heard(),
        [
            (kick_cause::ILLEGAL_CHARACTERS, true),
            (kick_cause::INVALID_PLAYER_MOVEMENT, true)
        ]
    );
    KEEP.store(false, Ordering::Relaxed);
    let packet = impossible();
    assert!(bob.try_send(Inbound { seq: 0, packet }));
    until(server, "Bob leaves", |s| !s.holds_player(WorldId(0), 2));
    assert_eq!(heard(), [(kick_cause::INVALID_PLAYER_MOVEMENT, true)]);

    // A client that never acknowledges chat leaves whatever the plugin says.
    KEEP.store(true, Ordering::Relaxed);
    let _carol = server.join_unread("Carol", 3, None, 2);
    server.step_until_held(WorldId(0), 3);
    let message = ChatMessage {
        signature: Some(MessageSignature(Box::new([7; 256]))),
        ..ChatMessage::unsigned(1, "hello".to_owned())
    };
    let chat_type = ChatTypeBound {
        chat_type: 0,
        name: Component::text("someone"),
        target_name: None,
    };
    let players = &server.global.roster.players;
    assert!(players.send_chat(crate::player_list::Uuid(3), &message, &chat_type, 0));
    until(server, "Carol leaves", |s| !s.holds_player(WorldId(0), 3));
    assert_eq!(heard(), [(kick_cause::TOO_MANY_PENDING_CHATS, true)]);
}

/// Attacks on the player itself and on an item: Vanilla's kick. What only Paper kicks for does so
/// only with its plugins.
fn invalid_attacks(server: &mut Server) {
    KEEP.store(true, Ordering::Relaxed);
    let dora = server.join_unread("Dora", 4, None, 2);
    server.step_until_held(WorldId(0), 4);
    let itself = on(server, WorldId(0), |w| {
        let id = w.entities().player_by_uuid(4).unwrap();
        let network_id = w.entities().store.get(id).unwrap().network_id().0;
        let interact = soulshale_game::player::EntityAction::Interact {
            entity: network_id,
            hand: Hand::MainHand,
            location: soulshale_base::Vec3::ZERO,
            sneaking: false,
        };
        let refused = |paper| {
            let (level, entities) = (w.level(), w.entities());
            crate::mobs::refused(level, entities, id, &interact, paper).map(|(_, cause)| cause)
        };
        assert_eq!(refused(false), None);
        assert_eq!(refused(true), Some(kick_cause::SELF_INTERACTION));
        network_id
    });
    let send = |packet| assert!(dora.try_send(Inbound { seq: 0, packet }));
    let attack = |entity_id| ServerboundPlay::Attack(Attack { entity_id });
    send(ServerboundPlay::PlayerLoaded(PlayerLoaded));
    send(attack(itself));
    until(server, "the attack on itself is heard", |_| {
        !HEARD.lock().unwrap().is_empty()
    });
    assert_eq!(heard(), [(kick_cause::SELF_INTERACTION, true)]);
    send(attack(item_at_dora(server, 98)));
    until(server, "the attack on an item is heard", |_| {
        !HEARD.lock().unwrap().is_empty()
    });
    assert_eq!(heard(), [(kick_cause::INVALID_ENTITY_ATTACKED, true)]);
    assert!(server.holds_player(WorldId(0), 4));

    // Using an item does nothing, and it is no unknown entity.
    let interact = |entity_id| {
        ServerboundPlay::Interact(Interact {
            entity_id,
            hand: Hand::MainHand,
            location: LpVec3(soulshale_protocol::types::Vec3 {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            }),
            using_secondary_action: false,
        })
    };
    UNKNOWN.lock().unwrap().clear();
    send(interact(item_at_dora(server, 97)));
    send(interact(1_000_000));
    until(server, "the use of an unknown entity is heard", |_| {
        !UNKNOWN.lock().unwrap().is_empty()
    });
    assert_eq!(*UNKNOWN.lock().unwrap(), [1_000_000]);

    KEEP.store(false, Ordering::Relaxed);
    send(attack(item_at_dora(server, 99)));
    until(server, "Dora leaves", |s| !s.holds_player(WorldId(0), 4));
    assert_eq!(heard(), [(kick_cause::INVALID_ENTITY_ATTACKED, true)]);
}

/// `/kick` answers the same whether or not a plugin keeps the player, as on Paper.
fn commanded(server: &mut Server) {
    /// A connection that only remembers whether it was closed.
    #[derive(Default)]
    struct Closes(AtomicBool);

    impl soulshale_game::player::PacketSink for Closes {
        fn send_body(&self, _: Vec<u8>) -> bool {
            true
        }
        fn send_shared(&self, _: &Arc<soulshale_protocol::SharedPacket>) -> bool {
            true
        }
        fn close(&self) {
            self.0.store(true, Ordering::Relaxed);
        }
        fn is_closed(&self) -> bool {
            self.0.load(Ordering::Relaxed)
        }
        fn latency_ms(&self) -> u32 {
            0
        }
    }

    let connection = Arc::new(Closes::default());
    let _erin = server.join_unread("Erin", 5, Some(connection.clone()), 2);
    server.step_until_held(WorldId(0), 5);
    let mut kick = |keep| {
        KEEP.store(keep, Ordering::Relaxed);
        let answer = super::kills::rcon(server, "kick Erin enough");
        assert_eq!(heard(), [(kick_cause::COMMAND, true)]);
        assert_eq!(connection.0.load(Ordering::Relaxed), !keep);
        answer
    };
    // The tests run without Vanilla's language file: the answer is its key.
    assert_eq!(kick(true), "commands.kick.success");
    assert_eq!(kick(false), "commands.kick.success");
}

/// The network id of a new item at Dora, which falls out of reach soon.
fn item_at_dora(server: &mut Server, uuid: u128) -> i32 {
    on(server, WorldId(0), |w| {
        let id = w.entities().player_by_uuid(4).unwrap();
        let pos = w.entities().store.get(id).unwrap().pos();
        let network_id = w.level().network_ids_arc().next();
        let stone = ItemStack::new(items::STONE.0, 1);
        let data = soulshale_game::item_entity::ItemData::new(stone, 32767, None, 0);
        let none = soulshale_base::Vec3::ZERO;
        w.entities_mut()
            .spawn_item(None, network_id, uuid, pos, none, 0.0, data);
        network_id.0
    })
}
