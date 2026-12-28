//! Which worlds handle their input in the joint input phase (`world/joint_input.rs`), and that
//! the players end the same as when every world always does.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use soulshale_abi::Uuid;
use soulshale_plugin::{Ctx, Load, Player, Plugin, event};
use soulshale_protocol::packets::play::serverbound::{
    AcceptTeleportation, Attack, ContainerClick, ContainerInput, Hand, HashedStack, MoveFlags,
    MovePlayerPos, PlayerLoaded, UseItemOn,
};
use soulshale_protocol::sets::ServerboundPlay;
use soulshale_protocol::{Inbound, InboundSender};

use super::travel::on;
use super::*;

/// The players' places: two in the overworld, one in the nether.
const HOMES: [(&str, [f64; 3]); 3] = [
    ("minecraft:overworld", [8.5, 180.0, 8.5]),
    ("minecraft:overworld", [10.5, 180.0, 8.5]),
    ("minecraft:the_nether", [8.5, 100.0, 8.5]),
];
const CHEST: soulshale_base::BlockPos = soulshale_base::BlockPos::new(9, 180, 10);

/// What the next click makes the plugin do to the other players: move them 3 blocks or kick them.
#[derive(Clone, Copy)]
enum Act {
    Teleport,
    Kick,
}

/// The first UUID of the round's players.
static FIRST: Mutex<u128> = Mutex::new(0);
static ACT: Mutex<Option<Act>> = Mutex::new(None);
static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn index(uuid: Uuid) -> u128 {
    uuid.to_u128() - *FIRST.lock().unwrap()
}

fn player(index: u128) -> Player {
    Player::new(Uuid::from_u128(*FIRST.lock().unwrap() + index))
}

fn log(line: String) {
    LOG.lock().unwrap().push(line);
}

/// Where a player is, as a handler reads it.
fn place(ctx: &Ctx<'_>, index: u128) -> String {
    ctx.entity(player(index).uuid())
        .location()
        .map_or("gone".to_owned(), |l| {
            format!("{} {:.2} {:.2}", l.world.index, l.pos.x, l.pos.z)
        })
}

struct Listener;

impl Plugin for Listener {
    fn load(load: &mut Load<Self>) -> soulshale_plugin::Result<Self> {
        load.on::<event::PlayerJoin>().handle(|_, _, e| {
            log(format!("join {}", index(e.player())));
            Ok(())
        })?;
        // Neither comes of a step: they leave the moves outside the phase.
        load.on::<event::BorderSizeChange>()
            .handle(|_, _, _| Ok(()))?;
        load.on::<event::FurnaceStartSmelt>()
            .handle(|_, _, _| Ok(()))?;
        load.on::<event::PlayerLeave>().handle(|_, ctx, e| {
            log(format!(
                "leave {} sees {}",
                index(e.player()),
                place(ctx, 2)
            ));
            Ok(())
        })?;
        load.on::<event::PlayerAttackEntity>().handle(|_, ctx, e| {
            log(format!(
                "attack by {} at {}",
                index(e.player()),
                place(ctx, 1)
            ));
            Ok(())
        })?;
        load.on::<event::PlayerInteract>().handle(|_, ctx, e| {
            log(format!(
                "click by {}: {}, {}",
                index(e.player()),
                place(ctx, 1),
                place(ctx, 2)
            ));
            let Some(act) = ACT.lock().unwrap().take() else {
                return Ok(());
            };
            for other in [1, 2] {
                match act {
                    Act::Teleport => {
                        let entity = ctx.entity(player(other).uuid());
                        let mut to = entity.location()?;
                        to.pos.x -= 3.0;
                        entity.teleport(&to)?;
                    }
                    Act::Kick => player(other).kick("out")?,
                }
                log(format!("then {}", place(ctx, other)));
            }
            Ok(())
        })?;
        Ok(Self)
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Listener>>()
}

/// How many worlds the next tick handles in the joint input phase, without changing it.
fn joint(server: &Server) -> usize {
    let waiting = &server.global.plugin.input_waiting;
    let before = waiting.load(Ordering::Acquire);
    let worlds = crate::world::decide_shared_input(&server.global);
    waiting.store(before, Ordering::Release);
    worlds
}

fn send(inbound: &InboundSender, packet: ServerboundPlay) {
    assert!(inbound.try_send(Inbound { seq: 0, packet }));
}

fn step_to([x, y, z]: [f64; 3]) -> ServerboundPlay {
    let flags = MoveFlags {
        on_ground: true,
        horizontal_collision: false,
    };
    ServerboundPlay::MovePlayerPos(MovePlayerPos { x, y, z, flags })
}

fn click(pos: soulshale_base::BlockPos) -> ServerboundPlay {
    ServerboundPlay::UseItemOn(UseItemOn {
        hand: Hand::MainHand,
        pos,
        face: 1,
        cursor_x: 0.5,
        cursor_y: 1.0,
        cursor_z: 0.5,
        inside: false,
        world_border_hit: false,
        sequence: 1,
    })
}

/// Confirms the teleport the player `uuid` waits for.
fn accept(server: &mut Server, world: WorldId, uuid: u128, inbound: &InboundSender) {
    let pending = on(server, world, |w| {
        let id = w.entities().player_by_uuid(uuid)?;
        let player = w.entities().player(id)?;
        player.connection.movement.pending_teleport()
    });
    if let Some((id, to)) = pending {
        send(
            inbound,
            ServerboundPlay::AcceptTeleportation(AcceptTeleportation {
                id,
                x: to.x,
                y: to.y,
                z: to.z,
                y_rot: 0.0,
                x_rot: 0.0,
            }),
        );
    }
}

/// A connection nobody reads, which a kick closes.
#[derive(Default)]
struct Client(AtomicBool);

impl soulshale_game::player::PacketSink for Client {
    fn send_body(&self, _: Vec<u8>) -> bool {
        true
    }
    fn send_shared(&self, _: &Arc<soulshale_protocol::SharedPacket>) -> bool {
        true
    }
    fn close(&self) {
        self.0.store(true, Ordering::Release);
    }
    fn is_closed(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
    fn latency_ms(&self) -> u32 {
        0
    }
}

struct Round {
    first: u128,
    /// Every world always handles its input in the phase, as before it was decided by packets.
    always: bool,
    inbound: Vec<Option<InboundSender>>,
}

impl Round {
    fn new(server: &mut Server, first: u128, always: bool) -> Round {
        *FIRST.lock().unwrap() = first;
        LOG.lock().unwrap().clear();
        let mut round = Round {
            first,
            always,
            inbound: Vec::new(),
        };
        for (i, (world, at)) in (0..).zip(HOMES) {
            let name = format!("P{}", first + i);
            let to = (world, at, [0.0, 0.0]);
            let inbound =
                server.join_new_at(&name, first + i, Some(Arc::default() as Arc<Client>), 2, to);
            let world = server.global.world.dimensions.world(world).unwrap();
            let deadline = Instant::now() + WAIT;
            while !server.holds_player(world, first + i) && Instant::now() < deadline {
                round.step(server);
            }
            accept(server, world, first + i, &inbound);
            send(&inbound, ServerboundPlay::PlayerLoaded(PlayerLoaded));
            round.inbound.push(Some(inbound));
        }
        round.step(server);
        round
    }

    fn step(&self, server: &mut Server) {
        if self.always {
            crate::world::wait_for_joint_input(&server.global);
        }
        server.step_once();
    }

    fn send(&self, player: usize, packet: ServerboundPlay) {
        send(self.inbound[player].as_ref().unwrap(), packet);
    }

    /// The place, health and diamonds of the players, the chest's diamonds, and the events.
    fn end(&self, server: &mut Server) -> Vec<String> {
        for _ in 0..3 {
            self.step(server);
        }
        let mut out = std::mem::take(&mut *LOG.lock().unwrap());
        let diamond = soulshale_data::item::ids::DIAMOND.0;
        for world in [WorldId(0), WorldId(1)] {
            on(server, world, |w| {
                for i in 0..4 {
                    let entities = w.entities();
                    let Some(id) = entities.player_by_uuid(self.first + i) else {
                        continue;
                    };
                    let (e, p) = (
                        entities.store.get(id).unwrap(),
                        entities.player(id).unwrap(),
                    );
                    let items = p.inventory.items.iter().chain([p.inventory.carried()]);
                    let diamonds: i32 =
                        (items.filter(|s| s.item == diamond).map(|s| s.count)).sum();
                    out.push(format!(
                        "{i} in {world:?} at {:.2} {:.2} {:.2}, health {}, diamonds {diamonds}",
                        e.pos().x,
                        e.pos().y,
                        e.pos().z,
                        p.survival.health
                    ));
                }
            });
        }
        out
    }

    /// Ends the round: everybody left, in the phase.
    fn leave(mut self, server: &mut Server) {
        self.inbound.clear();
        let deadline = Instant::now() + WAIT;
        while server.global.roster.players.count() > 0 && Instant::now() < deadline {
            self.step(server);
        }
        assert_eq!(server.global.roster.players.count(), 0);
    }
}

/// Two players take the only stack of one chest in the same tick.
fn one_chest(server: &mut Server, round: &Round) {
    server.run_console_command("setblock 9 180 10 chest{Items:[{Slot:0b,id:diamond,count:7}]}");
    for player in [0, 1] {
        round.send(player, click(CHEST));
    }
    round.step(server);
    for player in [0, 1] {
        let uuid = round.first + u128::try_from(player).unwrap();
        let container_id = on(server, WorldId(0), |w| {
            let id = w.entities().player_by_uuid(uuid).unwrap();
            let inventory = &w.entities().player(id).unwrap().inventory;
            inventory.container.as_ref().unwrap().state.container_id
        });
        round.send(
            player,
            ServerboundPlay::ContainerClick(Box::new(ContainerClick {
                container_id,
                state_id: 0,
                slot: 0,
                button: 0,
                input: ContainerInput::Pickup,
                changed: Vec::new(),
                carried: HashedStack { item: None },
            })),
        );
    }
    round.step(server);
}

/// One player steps and attacks another, who steps in the same tick.
fn attack_and_moves(server: &mut Server, round: &Round) {
    let target = on(server, WorldId(0), |w| {
        let id = w.entities().player_by_uuid(round.first + 1).unwrap();
        w.entities().store.get(id).unwrap().network_id().0
    });
    round.send(0, step_to([8.7, 180.0, 8.5]));
    round.send(0, ServerboundPlay::Attack(Attack { entity_id: target }));
    round.send(0, step_to([8.9, 180.0, 8.5]));
    round.send(1, step_to([10.6, 180.0, 8.5]));
    round.step(server);
}

/// The handler of a click teleports or kicks the two others, who step in the same tick.
fn click_acts(server: &mut Server, round: &Round, act: Act) {
    *ACT.lock().unwrap() = Some(act);
    round.send(1, step_to([10.7, 180.0, 8.5]));
    round.send(2, step_to([8.7, 100.0, 8.5]));
    round.send(0, click(soulshale_base::BlockPos::new(8, 179, 8)));
    round.step(server);
    assert!(ACT.lock().unwrap().is_none(), "the click fired its event");
}

/// One player leaves in the tick another joins in.
fn join_and_leave(server: &mut Server, round: &mut Round) {
    let (world, at) = HOMES[0];
    let name = format!("P{}", round.first + 3);
    let to = (world, at, [0.0, 0.0]);
    let inbound = server.join_new_at(
        &name,
        round.first + 3,
        Some(Arc::default() as Arc<Client>),
        2,
        to,
    );
    round.inbound[1] = None;
    round.inbound.push(Some(inbound));
    let deadline = Instant::now() + WAIT;
    while !server.holds_player(WorldId(0), round.first + 3) && Instant::now() < deadline {
        round.step(server);
    }
}

fn start_server(name: &str) -> (PathBuf, Server) {
    let (dir, mut server) = start(name, "");
    let host = server.global.plugin.plugins.clone();
    let manifest = "id = \"listener\"\nname = \"listener\"\nversion = \"1.0.0\"\napi = \"1.0\"\n\
                    library = \"listener\"\n";
    host.load_linked(manifest, entry).expect("the plugin loads");
    let on = host.enable_linked("listener", &mut lent::LentWorlds::new(&mut server));
    assert_eq!(on, soulshale_plugin_host::Switched::On { pack: false });
    drop(std::panic::take_hook());
    for line in [
        "forceload add 0 0 15 15",
        "execute in the_nether run forceload add 0 0 15 15",
        "gamerule natural_health_regeneration false",
        "gamerule spawn_mobs false",
    ] {
        server.run_console_command(line);
    }
    let loaded = |server: &mut Server, id| {
        let pos = soulshale_base::ChunkPos::new(0, 0);
        super::travel::on(server, id, |w| w.level().chunks.chunk(pos).is_some())
    };
    let deadline = Instant::now() + WAIT;
    while !(loaded(&mut server, WorldId(0)) && loaded(&mut server, WorldId(1)))
        && Instant::now() < deadline
    {
        server.step_once();
    }
    for line in [
        "fill 4 179 4 13 179 13 stone",
        "execute in the_nether run fill 4 99 4 13 99 13 stone",
        "execute in the_nether run fill 4 100 4 13 103 13 air",
    ] {
        server.run_console_command(line);
    }
    (dir, server)
}

#[test]
fn input_ends_the_same_as_when_every_world_is_always_joint() {
    if !own_process::is_own(
        module_path!(),
        "input_ends_the_same_as_when_every_world_is_always_joint",
    ) {
        return;
    }
    let (dir, mut server) = start_server("joint-same");
    let mut first = 1000;
    let mut wrong = Vec::new();
    for case in [
        "chest",
        "attack",
        "teleport",
        "kick",
        "bad move",
        "join and leave",
    ] {
        let [before, now] = [true, false].map(|always| {
            first += 100;
            let mut round = Round::new(&mut server, first, always);
            match case {
                "chest" => one_chest(&mut server, &round),
                "attack" => attack_and_moves(&mut server, &round),
                "teleport" => click_acts(&mut server, &round, Act::Teleport),
                "kick" => click_acts(&mut server, &round, Act::Kick),
                // Nobody listens to moves: the kick comes outside the phase, the quit in it.
                "bad move" => {
                    round.send(1, step_to([f64::NAN, 180.0, 8.5]));
                    round.send(0, step_to([8.6, 180.0, 8.5]));
                    round.step(&mut server);
                }
                _ => join_and_leave(&mut server, &mut round),
            }
            let end = round.end(&mut server);
            round.leave(&mut server);
            end
        });
        let had = |text: &str| now.iter().filter(|l| l.contains(text)).count();
        let expected = match case {
            "chest" => (had("diamonds 7"), had("diamonds 0")) == (1, 2),
            "attack" => (had("attack by 0"), had("health 19")) == (1, 1),
            "teleport" => (had("at 7.50"), had("at 5.50")) == (1, 1),
            "kick" => (had("leave"), had("diamonds")) == (2, 1),
            "bad move" => (had("leave 1"), had("diamonds")) == (1, 2),
            _ => (had("join 3"), had("leave 1")) == (1, 1),
        };
        if before != now || !expected {
            wrong.push(format!("{case}: always joint {before:#?}, now {now:#?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn only_input_with_a_listened_event_makes_its_world_joint() {
    if !own_process::is_own(
        module_path!(),
        "only_input_with_a_listened_event_makes_its_world_joint",
    ) {
        return;
    }
    let (dir, mut server) = start_server("joint-worlds");
    let mut round = Round::new(&mut server, 1000, false);
    server.step_once();
    assert_eq!(joint(&server), 0, "no input");
    for player in [0, 2] {
        let [x, y, z] = HOMES[player].1;
        round.send(player, step_to([x + 0.1, y, z]));
    }
    assert_eq!(joint(&server), 0, "nobody listens to moves");
    round.send(0, click(CHEST));
    assert_eq!(joint(&server), 1, "a click in the overworld");
    round.send(2, click(soulshale_base::BlockPos::new(8, 99, 8)));
    assert_eq!(joint(&server), 2, "a click in the nether");
    server.step_once();
    assert_eq!(joint(&server), 0, "all handled");

    round.inbound[0] = None;
    assert_eq!(joint(&server), 1, "a player of the overworld leaves");
    round.leave(&mut server);
    assert_eq!(joint(&server), 0, "nobody is left");
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

const RECEIVER: u128 = 0x540b;

/// Gives the clicking player's diamond to the other player, into the first free slot.
struct Giver;

impl Plugin for Giver {
    fn load(load: &mut Load<Self>) -> soulshale_plugin::Result<Self> {
        load.on::<event::InventoryClick>().handle(|_, ctx, e| {
            let (from, to) = (e.player(), ctx.entity(Uuid::from_u128(RECEIVER)));
            let stack = ctx.entity(from).slot("container.1")?;
            let free = ["container.0", "container.1"]
                .into_iter()
                .find(|slot| to.slot(slot).is_ok_and(|s| s.is_empty()));
            to.set_slot(free.expect("a free slot"), &stack)?;
            let empty = soulshale_abi::item_stack::EMPTY;
            let empty = soulshale_plugin::ItemStack::from_handle(empty);
            ctx.entity(from).set_slot("container.1", &empty)
        })?;
        Ok(Self)
    }
}

extern "C" fn giver() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Giver>>()
}

/// A plugin that hears clicks but none of the events that move the input into the joint phase
/// still finds the other players in the world.
#[test]
fn a_click_heard_in_the_step_finds_the_other_players() {
    use super::player_commands::{PLAYER, with_plugin};
    use soulshale_data::item::ids::{DIAMOND, EMERALD};
    use soulshale_game::item::ItemStack;

    if !own_process::is_own(
        module_path!(),
        "a_click_heard_in_the_step_finds_the_other_players",
    ) {
        return;
    }
    let (dir, mut server, inbound) = with_plugin("click-in-step", "giver", giver);
    let _other = server.join_unread("Receiver", RECEIVER, None, 2);
    server.step_until_held(WorldId(0), RECEIVER);
    let slots = |server: &mut Server, uuid, put: Option<(usize, u16)>| {
        on(server, WorldId(0), |w| {
            let entities = w.entities_mut();
            let id = entities.player_by_uuid(uuid).unwrap();
            let items = &mut entities.player_mut(id).unwrap().inventory.items;
            if let Some((slot, item)) = put {
                items[slot] = ItemStack::new(item, 1);
            }
            [items[0].item, items[1].item]
        })
    };
    slots(&mut server, RECEIVER, Some((0, EMERALD.0)));
    slots(&mut server, PLAYER, Some((1, DIAMOND.0)));
    let click = ContainerClick {
        container_id: 0,
        state_id: 0,
        slot: 20,
        button: 0,
        input: ContainerInput::Pickup,
        changed: Vec::new(),
        carried: HashedStack { item: None },
    };
    send(&inbound, ServerboundPlay::ContainerClick(Box::new(click)));
    server.step_once();
    server.step_once();
    let none = ItemStack::EMPTY.item;
    assert_eq!(slots(&mut server, PLAYER, None), [none; 2]);
    assert_eq!(slots(&mut server, RECEIVER, None), [EMERALD.0, DIAMOND.0]);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
