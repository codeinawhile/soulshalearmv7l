use super::*;

#[test]
fn a_world_callback_in_sequential_mode_uses_a_waiting_world_at_once() {
    use crate::plugins::PluginWorld;
    use soulshale_abi::{BlockPos, blocks::set_mode};
    use soulshale_handover::Refused;
    use soulshale_plugin_host::Handover;
    use soulshale_plugin_host::api::{BlocksRead, BlocksWrite, ChunksWrite, Owned};

    let (dir, mut server) = start("idle-world", "[extra-worlds.arena]\ngenerator = \"void\"\n");
    server.step_once();
    let arena = server
        .global
        .world
        .dimensions
        .world("minecraft:arena")
        .expect("the arena is loaded");
    let services = server.services();
    let (global, frame) = (server.global.clone(), server.frame.clone());
    // The worlds' plugin slots, which only exist with plugins: their hooks own them.
    let _hooks: Vec<_> = (0..=arena.0)
        .map(|i| crate::plugins::world_hooks(&global, WorldId(i)))
        .collect();
    let pos = BlockPos { x: 3, y: 80, z: 5 };
    let stone = u32::from(soulshale_data::block::ids::STONE.default_state().0);
    let Worlds::Sequential(worlds) = &mut server.worlds else {
        unreachable!("sequential test server")
    };
    // As while the worlds tick: the server thread owns them all, so asking their owner (H)
    // is refused and only the direct way to a waiting world answers.
    let owned = crate::plugins::own_worlds(&global, worlds.iter().flatten());
    let mut read = None;
    {
        let (current, after) = worlds.split_first_mut().expect("the overworld");
        let current = current.as_mut().expect("the overworld is loaded");
        let others = crate::world::idle::IdleWorlds::new(&mut [], after);
        crate::world::idle::with_registered(&others, || {
            // The overworld's callback, its world held as the view of the step.
            let slot = crate::plugins::world_slot(&global, current.id()).expect("a slot");
            slot.handover
                .hold(&mut PluginWorld(current, &*frame), false, || {
                    let index = u32::from(arena.0);
                    services
                        .with_world(index, true, &mut |w, whole| {
                            assert!(whole, "a waiting world is whole");
                            let world = w.handle();
                            ChunksWrite::load(w, world, 0, 0).unwrap();
                            assert!(
                                BlocksWrite::set(w, world, pos, stone, set_mode::NO_PHYSICS)
                                    .unwrap()
                            );
                            // The world is the call's until it returns.
                            let again = services.with_world(index, false, &mut |_, _| {});
                            assert_eq!(again, Err(Refused::Reentrant));
                        })
                        .unwrap();
                    services
                        .with_world(index, false, &mut |w, _| {
                            read = Some(BlocksRead::get(w, w.handle(), pos).unwrap());
                        })
                        .unwrap();
                });
        });
    }
    drop(owned);
    assert_eq!(read, Some(stone));
    let w = worlds[arena.index()].as_mut().expect("the arena is loaded");
    let world = PluginWorld(w, &*frame);
    assert_eq!(BlocksRead::get(&world, world.handle(), pos).unwrap(), stone);
    server.step_once();
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
