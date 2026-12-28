//! Waiting tasks of a mob and a player that ride a vehicle into another world, whose old world
//! then unloads: each runs once, where its entity is.

use soulshale_plugin::{Concurrent, ConcurrentPlugin, Load, Owner, scheduler};

use super::*;

/// Longer than the vehicle needs to a loaded place.
const DELAY: u64 = 300;

/// Whose task ran, and the index of the world it found its entity in.
static RAN: Mutex<Vec<(u128, u32)>> = Mutex::new(Vec::new());

struct Waits;

impl ConcurrentPlugin for Waits {
    fn load(_: &mut Load<Self, Concurrent>) -> soulshale_plugin::Result<Self> {
        Ok(Self)
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Waits>>()
}

#[test]
fn tasks_of_a_vehicles_riders_run_once_in_their_new_world() {
    let name = "tasks_of_a_vehicles_riders_run_once_in_their_new_world";
    if !own_process::is_own(module_path!(), name) {
        return;
    }
    let mut scene = scene("tasks", Answer::Go);
    let host = scene.server.global.plugin.plugins.clone();
    let manifest = "id = \"waits\"\nname = \"waits\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"waits\"\n";
    host.load_linked(manifest, entry).expect("the plugin loads");
    host.enable_linked("waits", &mut lent::LentWorlds::new(&mut scene.server));
    drop(std::panic::take_hook());

    // Into a world that can unload.
    let arena = open(&scene.server.services(), "Arena", 0).unwrap();
    let id = WorldId(u16::try_from(arena.index).unwrap());
    scene.server.step_until_loaded(id);
    let to = scene.far(id);
    assert_eq!(scene.send(BOAT, to), Ok(()));
    let all = |world| {
        move |s: &mut Server| on(s, world, |w| w.entities().player_by_uuid(RIDER).is_some())
    };
    assert!(step_until(&mut scene.server, all(id)));
    assert!(scene.whole(id));

    scene.hold_far();
    let ready = step_until(&mut scene.server, |s| {
        on(s, NETHER, |w| {
            w.level()
                .entities_loaded(soulshale_base::ChunkPos::new(250, 0))
        })
    });
    assert!(ready, "the chunk takes entities");
    // From a callback of their world: the tasks wait on its queue.
    scheduler::run_on(Owner::World(arena), 0, |_| {
        for uuid in [PIG, RIDER] {
            let uuid = soulshale_abi::Uuid::from_u128(uuid);
            scheduler::run_on(Owner::of_entity(uuid), DELAY, move |ctx| {
                let at = ctx.entity(uuid).location()?;
                RAN.lock().unwrap().push((uuid.to_u128(), at.world.index));
                Ok(())
            })?;
        }
        Ok(())
    })
    .unwrap();
    scene.server.step_once();
    assert!(host.has_world_tasks(arena.index));

    let to = scene.far(NETHER);
    assert_eq!(scene.send_from(id, BOAT, to), Ok(()));
    assert!(step_until(&mut scene.server, all(NETHER)));
    let mut worlds = lent::LentWorlds::new(&mut scene.server);
    worlds.lend();
    worlds
        .unload_now(arena, true)
        .expect("no task keeps the world");
    drop(worlds);
    assert_eq!(*RAN.lock().unwrap(), [], "not due yet");

    assert!(step_until(&mut scene.server, |_| RAN.lock().unwrap().len() >= 2));
    for _ in 0..5 {
        scene.server.step_once();
    }
    let mut ran = RAN.lock().unwrap().clone();
    ran.sort_unstable();
    let nether = u32::from(NETHER.0);
    assert_eq!(ran, [(PIG, nether), (RIDER, nether)]);
    assert_eq!(scene.count(HOME), [0, 0, 0]);
    assert_eq!(scene.count(NETHER), [1, 1, 1]);
    assert!(scene.whole(NETHER));
    scene.end();
}
