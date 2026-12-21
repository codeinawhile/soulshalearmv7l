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

const UUID: u128 = 0x1885;

/// Runs `f` on the world `id`, lent between ticks.
fn on<R>(server: &mut Server, id: WorldId, f: impl FnOnce(&mut ServerWorld) -> R) -> R {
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
    server.step_until_held(WorldId(0), UUID);
    let pos = on(server, WorldId(0), |w| {
        let entities = w.entities_mut();
        let id = entities.player_by_uuid(UUID).unwrap();
        entities.player_mut(id).unwrap().inventory.items[0] = ItemStack::new(OAK_LOG.0, 5);
        entities.store.get(id).unwrap().pos()
    });
    let at = soulshale_base::BlockPos::containing(pos.x, pos.y, pos.z);
    (inbound, end, at)
}

fn end_portal(server: &mut Server, at: soulshale_base::BlockPos) {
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
    let end_handle = handle(&server.services(), end);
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
    // A crash between the worlds' saves: neither saves alone, in either order.
    {
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        assert_eq!(worlds.save_now(main, true), Err(status::DENIED));
        assert_eq!(worlds.save_now(end_handle, true), Err(status::DENIED));
    }
    assert_eq!(
        on_disk(),
        before,
        "a crash now recovers the stack once, at home"
    );
    // The joint save the refusals asked for.
    level
        .auto_save
        .store(true, std::sync::atomic::Ordering::Relaxed);
    server.commit_transfers(false);
    assert!(level.writer().barrier());
    assert!(journal.independent(0).is_ok());
    assert!(journal.independent(end.0).is_ok());
    assert_eq!(on_disk(), ("minecraft:the_end".to_owned(), 5, true));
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
