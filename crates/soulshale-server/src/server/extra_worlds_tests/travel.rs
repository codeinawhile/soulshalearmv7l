//! Changes of world like Paper's (`docs/architecture/travel.md`): the player stays in its world
//! until the hand-over step places it in the new one, an aborted step leaves it untouched, a
//! vehicle stack with a player moves whole, and the step's two worlds save only together.

use super::*;
use soulshale_data::item::ids::OAK_LOG;
use soulshale_game::hooks::{Event, EventKind, GameHooks, HookWorld};
use soulshale_game::item::ItemStack;
use soulshale_plugin_host::GlobalWorlds as _;

/// The teleport events of portals: their cause and whether the event's world held the player
/// (its writes and `getTrackedBy` reach it there).
#[derive(Default)]
struct Teleports {
    seen: Mutex<Vec<(u32, bool)>>,
    cancel: bool,
}

impl GameHooks for Teleports {
    fn wants(&self, kind: EventKind) -> bool {
        kind == EventKind::PlayerTeleport
    }

    fn event(&self, world: HookWorld<'_>, event: &mut Event) {
        let entities = world.level.map(|l| &*l.entities).or(world.entities);
        let holds = entities.is_some_and(|e| e.player_by_uuid(event.entity).is_some());
        self.seen.lock().unwrap().push((event.cause, holds));
        event.cancelled = self.cancel;
    }
}

#[path = "vehicle_moves.rs"]
mod vehicle_moves;

#[path = "arrival_events.rs"]
mod arrival_events;

const UUID: u128 = 0x1885;

/// Runs `f` on the world `id`, lent between ticks.
pub(super) fn on<R>(server: &mut Server, id: WorldId, f: impl FnOnce(&mut ServerWorld) -> R) -> R {
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    f(worlds.world(id.index()).unwrap())
}

/// A player of the overworld with 5 oak logs (connected while the returned sender lives), the
/// End's id, and the player's block.
fn ready(
    server: &mut Server,
    hooks: &Arc<Teleports>,
) -> (
    soulshale_protocol::InboundSender,
    WorldId,
    soulshale_base::BlockPos,
) {
    let end = server
        .global
        .world
        .dimensions
        .world("minecraft:the_end")
        .unwrap();
    for id in [WorldId(0), end] {
        on(server, id, |w| w.level_mut().set_hooks(hooks.clone()));
    }
    let inbound = server.join_unread("Traveller", UUID, None, 2);
    let deadline = Instant::now() + WAIT;
    while !on(server, WorldId(0), |w| {
        w.entities().player_by_uuid(UUID).is_some()
    }) && Instant::now() < deadline
    {
        server.step_once();
    }
    let pos = on(server, WorldId(0), |w| {
        let entities = w.entities_mut();
        let id = entities.player_by_uuid(UUID).unwrap();
        entities.player_mut(id).unwrap().inventory.items[0] = ItemStack::new(OAK_LOG.0, 5);
        entities.store.get(id).unwrap().pos()
    });
    let at = soulshale_base::BlockPos::containing(pos.x, pos.y, pos.z);
    (inbound, end, at)
}

pub(super) fn end_portal(server: &mut Server, at: soulshale_base::BlockPos) {
    let portal = soulshale_data::block::ids::END_PORTAL.default_state();
    on(server, WorldId(0), |w| {
        w.level_mut()
            .set_block(at, portal, soulshale_game::level::update::ALL)
    });
}

/// The player stands in the End portal at `at`: its client would report the move that finds
/// the portal block (`setAsInsidePortal`); this test has none.
fn step_inside(server: &mut Server, at: soulshale_base::BlockPos) {
    on(server, WorldId(0), |w| {
        let entities = w.entities_mut();
        if let Some(p) = entities
            .player_by_uuid(UUID)
            .and_then(|id| entities.player_mut(id))
        {
            p.survival
                .portal
                .set_inside(soulshale_game::portal::PortalKind::End, at);
        }
    });
    server.step_once();
}

/// The oak logs of the player in `world`, `None` if it is not there.
fn logs(server: &mut Server, world: WorldId) -> Option<i32> {
    on(server, world, |w| {
        let entities = w.entities();
        let id = entities.player_by_uuid(UUID)?;
        let items = &entities.player(id)?.inventory.items;
        Some(
            items
                .iter()
                .filter(|s| s.item == OAK_LOG.0)
                .map(|s| s.count)
                .sum(),
        )
    })
}

/// Through an End portal the player stays a player of the overworld until the step: Paper's
/// `PlayerTeleportEvent` fires there with the player in it, then the player is in the End
/// only, with its items once, and no departure is left.
#[test]
fn a_portal_traveller_stays_in_its_world_until_it_is_placed() {
    let (dir, mut server) = start("travel-stays", "");
    let hooks = Arc::new(Teleports::default());
    let (_inbound, end, at) = ready(&mut server, &hooks);
    end_portal(&mut server, at);
    let deadline = Instant::now() + WAIT;
    while logs(&mut server, end).is_none() && Instant::now() < deadline {
        step_inside(&mut server, at);
    }
    let seen = hooks.seen.lock().unwrap().clone();
    assert_eq!(
        seen,
        [(soulshale_abi::events::teleport_cause::END_PORTAL, true)],
        "fired once, against the world that holds the player"
    );
    assert_eq!(logs(&mut server, end), Some(5));
    assert_eq!(logs(&mut server, WorldId(0)), None);
    assert_eq!(server.world_of(UUID), Some(end));
    assert_eq!(server.global.departures.count(), 0);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// The portal cooldown runs out while the traveller waits for the target's chunks: it arrives
/// with a full one all the same, else a portal it stands in there takes it back at once.
#[test]
fn a_portal_traveller_that_waited_arrives_on_cooldown() {
    let (dir, mut server) = start("travel-cooldown", "");
    let (_inbound, end, _) = ready(&mut server, &Arc::new(Teleports::default()));
    on(&mut server, WorldId(0), |w| {
        let id = w.entities().player_by_uuid(UUID).unwrap();
        let portal = &mut w.entities_mut().player_mut(id).unwrap().survival.portal;
        assert_eq!(portal.cooldown, 0);
        let departure = w.end_departure(id, end);
        w.add_departure(departure);
    });
    let deadline = Instant::now() + WAIT;
    while logs(&mut server, end).is_none() && Instant::now() < deadline {
        server.step_once();
    }
    let cooldown = on(&mut server, end, |w| {
        let entities = w.entities();
        let id = entities.player_by_uuid(UUID)?;
        Some(entities.player(id)?.survival.portal.cooldown)
    });
    assert_eq!(
        cooldown,
        Some(soulshale_game::portal::PLAYER_PORTAL_COOLDOWN)
    );
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// A cancelled portal teleport leaves the player in its world, unchanged, and frees the
/// departure.
#[test]
fn a_cancelled_portal_teleport_leaves_the_player_untouched() {
    let (dir, mut server) = start("travel-cancelled", "");
    let hooks = Arc::new(Teleports {
        cancel: true,
        ..Teleports::default()
    });
    let (_inbound, end, at) = ready(&mut server, &hooks);
    end_portal(&mut server, at);
    let deadline = Instant::now() + WAIT;
    while hooks.seen.lock().unwrap().is_empty() && Instant::now() < deadline {
        step_inside(&mut server, at);
    }
    server.step_once();
    assert!(!hooks.seen.lock().unwrap().is_empty(), "the event fired");
    assert_eq!(logs(&mut server, WorldId(0)), Some(5));
    assert_eq!(logs(&mut server, end), None);
    assert_eq!(server.world_of(UUID), Some(WorldId(0)));
    assert_eq!(server.global.departures.count(), 0);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// A boat with a pig and a player goes through an End portal as one stack: all three arrive
/// together and nothing stays behind. The step links both worlds in the journal: a save of
/// one alone (either order) is refused, so a crash before the joint save recovers the stack
/// once in the overworld, and the joint save has it once in the End.
#[test]
fn a_vehicle_stack_with_a_player_travels_whole_and_saves_jointly() {
    let (dir, mut server) = start("travel-stack", "");
    let global = server.global.clone();
    let level = &global.world.level;
    level
        .auto_save
        .store(false, std::sync::atomic::Ordering::Relaxed);
    let journal = level.writer().journal().unwrap().clone();
    let hooks = Arc::new(Teleports::default());
    let (_inbound, end, at) = ready(&mut server, &hooks);
    let (x, y, z) = (
        f64::from(at.x) + 0.5,
        f64::from(at.y),
        f64::from(at.z) + 0.5,
    );
    server.run_console_command(&format!(
        "summon minecraft:oak_boat {x} {y} {z} {{Passengers:[{{id:\"minecraft:pig\",NoAI:1b}}]}}"
    ));
    server.run_console_command("ride Traveller mount @e[type=minecraft:oak_boat,limit=1]");
    server.step_once();
    let stack = |server: &mut Server, world: WorldId| {
        on(server, world, |w| {
            let entities = w.entities();
            let of = |kind| {
                entities
                    .store
                    .ids()
                    .find(|&id| entities.store.get(id).is_some_and(|e| e.kind() == kind))
            };
            let boat = of(soulshale_data::entity::ids::OAK_BOAT)?;
            let pig = of(soulshale_data::entity::ids::PIG)?;
            let player = entities.player_by_uuid(UUID)?;
            let riders = entities.passengers_of(boat);
            Some(riders.contains(&player) && riders.contains(&pig))
        })
    };
    assert_eq!(
        stack(&mut server, WorldId(0)),
        Some(true),
        "the stack is built"
    );
    let main = handle(&server.services(), WorldId(0));
    let disk = PlayerDataStore::files(level.data.dir());
    let on_disk = || {
        let saved = disk.load(UUID).unwrap().unwrap();
        let (dimension, data) = (saved.dimension, saved.other);
        let logs: i32 = soulshale_game::inventory::PlayerInventory::load(&data)
            .items
            .iter()
            .filter(|s| s.item == OAK_LOG.0)
            .map(|s| s.count)
            .sum();
        (dimension, logs, data.get("RootVehicle").is_some())
    };
    {
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        worlds.save_now(main, true).unwrap();
    }
    let before = ("minecraft:overworld".to_owned(), 5, true);
    assert_eq!(on_disk(), before);

    end_portal(&mut server, at);
    server.step_until_held(end, UUID);
    assert_eq!(
        stack(&mut server, end),
        Some(true),
        "the stack arrived whole"
    );
    assert_eq!(
        stack(&mut server, WorldId(0)),
        None,
        "nothing stayed behind"
    );
    assert_eq!(logs(&mut server, end), Some(5));
    assert_eq!(on_disk(), before);
    // Either world's save takes the other one with it: a crash now recovers the stack once.
    {
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        worlds.save_now(main, true).unwrap();
    }
    assert!(level.writer().barrier());
    assert!(journal.independent(0).is_ok());
    assert!(journal.independent(end.0).is_ok());
    assert_eq!(on_disk(), ("minecraft:the_end".to_owned(), 5, true));
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// A mob in an End portal is never lost to the tasks of its owner: between ticks a world holds
/// it or it is on its way into one, until it is in the End; then it is in no other world.
#[test]
fn a_travelling_mob_is_found_between_every_two_ticks() {
    const PIG: u128 = 0x2052;
    let dir = std::env::temp_dir().join(format!("soulshale-travel-mob-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    // Chunks load in the background, so the mob waits for those of the End.
    let toml = "[performance.tick]\nparallel-dimensions = true\n";
    let mut server = start_loading(&dir, toml, false);
    let (_inbound, end, at) = ready(&mut server, &Arc::new(Teleports::default()));
    let at = soulshale_base::BlockPos { x: at.x + 3, ..at };
    let (x, y, z) = (f64::from(at.x) + 0.5, at.y, f64::from(at.z) + 0.5);
    end_portal(&mut server, at);
    server.run_console_command(&format!(
        "summon minecraft:pig {x} {y} {z} {{UUID:[I;0,0,0,{PIG}],NoGravity:1b}}"
    ));
    let deadline = Instant::now() + WAIT;
    let mut found = Some(0);
    let mut waited = false;
    while found != Some(u32::from(end.0)) && Instant::now() < deadline {
        server.step_once();
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        found = worlds.entity_world(PIG);
        let travelling = worlds.travelling(PIG);
        assert_ne!(found.is_some(), travelling, "in one place: {found:?}");
        waited |= travelling;
    }
    assert_eq!(found, Some(u32::from(end.0)), "it arrived");
    assert!(waited, "it waited for the chunks of the End");
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// The players' exits from vehicles.
#[derive(Default)]
struct PlayerExits(Mutex<usize>);

impl GameHooks for PlayerExits {
    fn wants(&self, kind: EventKind) -> bool {
        kind == EventKind::VehicleExit
    }

    fn event_entities(
        &self,
        level: Option<&soulshale_game::level::Level>,
        _: &mut soulshale_game::entities::Entities,
        event: &mut Event,
    ) {
        assert!(level.is_some(), "the handler reads blocks");
        *self.0.lock().unwrap() += usize::from(event.entity == UUID);
        event.cancelled = true;
    }
}

/// A riding player that dies, goes to another world or quits gets off, also when a plugin cancels
/// it; at a quit the vehicle's own removal asks again, as on Paper. The boat stays, only the
/// quitting player takes it along.
#[test]
fn a_riding_player_that_leaves_gets_off() {
    let (dir, mut server) = start("travel-exits", "");
    let hooks = Arc::new(Teleports::default());
    let (_inbound, end, at) = ready(&mut server, &hooks);
    let boats = |server: &mut Server| {
        on(server, WorldId(0), |w| {
            let store = &w.entities().store;
            let boat = |&id: &_| {
                store
                    .get(id)
                    .is_some_and(|e| e.kind() == soulshale_data::entity::ids::OAK_BOAT)
            };
            store.ids().filter(boat).count()
        })
    };
    for (i, way) in ["die", "travel", "quit"].into_iter().enumerate() {
        let exits = Arc::new(PlayerExits::default());
        let (x, y, z) = (at.x, at.y, at.z);
        server.run_console_command(&format!(
            "summon minecraft:oak_boat {x} {y} {z} {{Tags:[\"{way}\"]}}"
        ));
        server.run_console_command(&format!(
            "ride Traveller mount @e[type=minecraft:oak_boat,tag={way},limit=1]"
        ));
        on(&mut server, WorldId(0), |w| {
            let entities = w.entities();
            let id = entities.player_by_uuid(UUID).unwrap();
            assert!(entities.vehicle_of(id).is_some(), "{way}: on the boat");
            w.level_mut().set_hooks(exits.clone());
        });
        match way {
            "die" => {
                // Its client has not loaded: `/kill` cannot hurt it yet.
                on(&mut server, WorldId(0), |w| {
                    let entities = w.entities_mut();
                    let id = entities.player_by_uuid(UUID).unwrap();
                    entities.player_mut(id).unwrap().survival.health = 0.0;
                });
                for _ in 0..25 {
                    server.step_once();
                }
                on(&mut server, WorldId(0), |w| {
                    let entities = w.entities_mut();
                    let id = entities.player_by_uuid(UUID).unwrap();
                    assert_eq!(entities.vehicle_of(id), None);
                    let survival = &mut entities.player_mut(id).unwrap().survival;
                    assert!(survival.removed);
                    // Alive again without a client that asks for the respawn.
                    survival.removed = false;
                    survival.death_time = 0;
                    survival.health = 20.0;
                });
            }
            "travel" => {
                server.run_console_command(&format!(
                    "execute in minecraft:the_end run tp Traveller {x} {y} {z}"
                ));
                server.step_until_held(end, UUID);
                server.run_console_command(&format!(
                    "execute in minecraft:overworld run tp Traveller {x} {y} {z}"
                ));
                server.step_until_held(WorldId(0), UUID);
            }
            _ => {
                let global = Arc::clone(&server.global);
                on(&mut server, WorldId(0), |w| {
                    let how = crate::players::Leave::Disconnected;
                    let leaving = w.leave_start(&global, UUID, how).unwrap();
                    w.leave_end(&global, leaving, None);
                    assert!(!w.holds_player(UUID));
                });
            }
        }
        assert_eq!(*exits.0.lock().unwrap(), [1, 1, 2][i], "{way}");
        assert_eq!(boats(&mut server), [1, 2, 2][i], "{way}");
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// A departure whose target world was unloaded and another loaded into its slot meanwhile
/// goes: the player stays in its world and no departure is left.
#[test]
fn a_departure_to_a_world_unloaded_meanwhile_goes() {
    let (dir, mut server) = start(
        "travel-generation",
        "[extra-worlds.lobby]\ngenerator = \"void\"\n",
    );
    let hooks = Arc::new(Teleports::default());
    let (_inbound, _end, _at) = ready(&mut server, &hooks);
    let dims = server.global.world.dimensions.clone();
    let lobby = dims.world("minecraft:lobby").unwrap();
    on(&mut server, WorldId(0), |w| {
        let id = w.entities().player_by_uuid(UUID).unwrap();
        let departure = w.command_departure(id, lobby, soulshale_base::Vec3::new(0.5, 64.0, 0.5));
        w.add_departure(departure);
    });
    server.unload_world(lobby, true).unwrap();
    let spec =
        crate::worlds::WorldSpec::from_config(&soulshale_config::ExtraWorld::new("lobby")).unwrap();
    assert_eq!(server.open_world(&spec, false).unwrap(), lobby);
    for _ in 0..3 {
        server.step_once();
    }
    assert_eq!(server.world_of(UUID), Some(WorldId(0)));
    assert_eq!(logs(&mut server, WorldId(0)), Some(5));
    assert_eq!(server.global.departures.count(), 0);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// A save somebody waits for (`save-all`, a backup) waits while something is between two
/// worlds, instead of failing.
#[test]
fn a_save_waits_for_a_traveller_between_two_worlds() {
    let (dir, mut server) = start("save-waits", "");
    let journal = server.global.world.level.writer().journal().cloned();
    let traveller = journal.expect("joint saves").travelling(0, 1);
    let (done, saved) = std::sync::mpsc::channel();
    server.save_everything(
        true,
        true,
        Some(Box::new(move |ok| done.send(ok.is_ok()).unwrap())),
    );
    let travels = Instant::now() + Duration::from_secs(1);
    while Instant::now() < travels {
        server.step_once();
        assert!(saved.try_recv().is_err(), "answered while it travels");
    }
    drop(traveller);
    let deadline = Instant::now() + WAIT;
    let ok = loop {
        if let Ok(ok) = saved.try_recv() {
            break ok;
        }
        assert!(Instant::now() < deadline, "the save goes on");
        server.step_once();
    };
    assert!(ok);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// Writes to a player that wait for the world's next apply point, made in its portal's teleport
/// event.
struct TeleportWrites(Arc<soulshale_plugin_bridge::world_slots::WorldSlot>);

impl GameHooks for TeleportWrites {
    fn wants(&self, kind: EventKind) -> bool {
        kind == EventKind::PlayerTeleport
    }

    fn event(&self, _: HookWorld<'_>, _: &mut Event) {
        queue_food(&self.0, 7);
    }
}

/// Queues `Player.setFoodLevel(food)`, as a handler of an event that lends the world read-only.
fn queue_food(slot: &soulshale_plugin_bridge::world_slots::WorldSlot, food: i64) {
    use soulshale_abi::entities::prop;
    use soulshale_plugin_host::api::{EntitiesWrite, Subject};
    let player = soulshale_abi::Uuid::from_u128(UUID);
    let write = move |w: &mut dyn soulshale_plugin_host::api::World| {
        let value = soulshale_abi::Value {
            tag: soulshale_abi::value_tag::INT,
            i: food,
            f: 0.0,
            v: soulshale_abi::Vec3 {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
            uuid: soulshale_abi::Uuid::NIL,
            key: soulshale_abi::key::NONE,
            text: soulshale_abi::Str::new(""),
        };
        EntitiesWrite::set(w, player, prop::PLAYER_FOOD, &value)
    };
    slot.writes
        .push(Subject::Entity(player), None, Vec::new(), Box::new(write));
}

/// What handlers write to a player in the events of a change of world, or of leaving, goes with
/// it: into the other world, and into its saved data. On Paper such a write applies at once.
#[test]
fn queued_writes_go_with_a_player_that_leaves() {
    let (dir, mut server) = start("travel-writes", "");
    let global = server.global.clone();
    let (_inbound, end, at) = ready(&mut server, &Arc::new(Teleports::default()));
    // Keeps the worlds' slots.
    let kept = [WorldId(0), end].map(|id| Arc::new(crate::plugins::world_hooks(&global, id)));
    let slot = |id| crate::plugins::world_slot(&global, id).expect("a slot");
    let writes = Arc::new(TeleportWrites(slot(WorldId(0))));
    on(&mut server, WorldId(0), |w| w.level_mut().set_hooks(writes));
    on(&mut server, end, |w| {
        w.level_mut().set_hooks(kept[1].clone());
    });
    end_portal(&mut server, at);
    let deadline = Instant::now() + WAIT;
    while logs(&mut server, end).is_none() && Instant::now() < deadline {
        step_inside(&mut server, at);
    }
    let food = on(&mut server, end, |w| {
        let entities = w.entities();
        let id = entities.player_by_uuid(UUID)?;
        Some(entities.player(id)?.survival.food.food_level)
    });
    assert_eq!(food, Some(7), "written in the teleport event");
    assert!(!slot(WorldId(0)).writes.is_pending());

    on(&mut server, end, |w| {
        let how = crate::players::Leave::Disconnected;
        let leaving = w.leave_start(&global, UUID, how).expect("in the End");
        queue_food(&slot(end), 5);
        w.leave_end(&global, leaving, None);
    });
    // Quits are written with the next save of all worlds.
    server.shutdown();
    let disk = PlayerDataStore::files(global.world.level.data.dir());
    let saved = disk.load(UUID).unwrap().unwrap().other;
    assert_eq!(
        saved.get("foodLevel").and_then(soulshale_nbt::Tag::as_f64),
        Some(5.0),
        "written in the events of leaving"
    );
    let _ = fs::remove_dir_all(&dir);
}

/// What a handler does as the player leaves a world: it takes the logs of the chest boat there
/// into the player's inventory at once, and sets the food by a write that waits.
struct Leaving {
    slot: Arc<soulshale_plugin_bridge::world_slots::WorldSlot>,
    /// Whether the player was in the event's world, for each event.
    seen: Mutex<Vec<bool>>,
}

impl GameHooks for Leaving {
    fn wants(&self, kind: EventKind) -> bool {
        kind == EventKind::EntityWorldChange
    }

    fn event(&self, _: HookWorld<'_>, _: &mut Event) {}

    fn event_level(&self, lent: &mut soulshale_game::hooks::LentLevel<'_>, event: &mut Event) {
        use soulshale_game::hooks::codes::gameplay_action::REMOVE_FROM_WORLD;
        if event.entity != UUID || event.flags >> 24 != REMOVE_FROM_WORLD {
            return;
        }
        let entities = &mut lent.level.entities;
        let player = entities.player_by_uuid(UUID);
        self.seen.lock().unwrap().push(player.is_some());
        let boat = chest_boat(entities);
        let items = boat.and_then(|id| entities.container_items_mut(id));
        let taken = items.map_or(ItemStack::EMPTY, |items| std::mem::take(&mut items[0]));
        let player = player.and_then(|id| entities.player_mut(id)).unwrap();
        player.inventory.items[1] = taken;
        queue_food(&self.slot, 7);
    }
}

fn chest_boat(
    entities: &soulshale_game::entities::Entities,
) -> Option<soulshale_world::entity::EntityId> {
    let kind = soulshale_data::entity::ids::OAK_CHEST_BOAT;
    let mut ids = entities.store.ids();
    ids.find(|&id| entities.store.get(id).is_some_and(|e| e.kind() == kind))
}

/// Paper's `EntityRemoveFromWorldEvent` of a player that changes worlds, alone or with the boat
/// it rides: once, while it is in the old world. What a handler gives it there it has in the new
/// world and in its file, once: an item from the boat's chest is not in the boat that arrives.
#[test]
fn what_a_player_gets_as_it_leaves_a_world_is_there_once() {
    for riding in [false, true] {
        let (dir, mut server) = start(&format!("travel-leaving-{riding}"), "");
        let global = server.global.clone();
        let (_inbound, end, at) = ready(&mut server, &Arc::new(Teleports::default()));
        // Keeps the worlds' slots.
        let _kept = [WorldId(0), end].map(|id| crate::plugins::world_hooks(&global, id));
        let (x, y, z) = (
            f64::from(at.x) + 0.5,
            f64::from(at.y),
            f64::from(at.z) + 0.5,
        );
        server.run_console_command(&format!(
            "summon minecraft:oak_chest_boat {x} {y} {z} {{Items:[{{Slot:0b,id:\"minecraft:oak_log\",count:3}}]}}"
        ));
        if riding {
            server.run_console_command(
                "ride Traveller mount @e[type=minecraft:oak_chest_boat,limit=1]",
            );
        }
        server.step_once();
        let hooks = Arc::new(Leaving {
            slot: crate::plugins::world_slot(&global, WorldId(0)).expect("a slot"),
            seen: Mutex::default(),
        });
        on(&mut server, WorldId(0), |w| {
            w.level_mut().set_hooks(hooks.clone());
        });
        if riding {
            end_portal(&mut server, at);
        } else {
            server
                .run_console_command("execute in minecraft:the_end run tp Traveller 100.5 60 0.5");
        }
        server.step_until_held(end, UUID);
        assert_eq!(*hooks.seen.lock().unwrap(), [true], "riding: {riding}");
        assert_eq!(logs(&mut server, end), Some(8), "riding: {riding}");
        assert_eq!(logs(&mut server, WorldId(0)), None);
        for world in [WorldId(0), end] {
            let boat = on(&mut server, world, |w| {
                let entities = w.entities();
                let items = entities.container_items(chest_boat(entities)?)?;
                Some(items.iter().all(ItemStack::is_empty))
            });
            let here = riding == (world == end);
            assert_eq!(boat, here.then_some(true), "riding: {riding}");
        }
        server.shutdown();
        let disk = PlayerDataStore::files(global.world.level.data.dir());
        let saved = disk.load(UUID).unwrap().unwrap();
        let items = soulshale_game::inventory::PlayerInventory::load(&saved.other).items;
        let count: i32 = items
            .iter()
            .filter(|s| s.item == OAK_LOG.0)
            .map(|s| s.count)
            .sum();
        assert_eq!((saved.dimension.as_str(), count), ("minecraft:the_end", 8));
        let food = saved
            .other
            .get("foodLevel")
            .and_then(soulshale_nbt::Tag::as_f64);
        assert_eq!(food, Some(7.0), "riding: {riding}");
        let _ = fs::remove_dir_all(&dir);
    }
}
