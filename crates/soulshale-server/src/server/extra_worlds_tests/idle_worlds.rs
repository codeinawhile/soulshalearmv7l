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

/// A read from another thread into a world whose thread waits between ticks is served at
/// once: the slot wakes the owner with a world task (H), it does not wait for the next tick.
#[test]
fn a_read_of_a_world_waiting_between_ticks_is_served_within_a_millisecond() {
    use soulshale_plugin_host::Handover;

    let (dir, mut server) = start(
        "idle-thread",
        "[performance.tick]\nparallel-dimensions = true\n",
    );
    server.step_once();
    let services = server.services();
    let global = server.global.clone();
    let Worlds::Parallel(threads) = &server.worlds else {
        unreachable!("parallel test server")
    };
    // The worlds' plugin slots and their owners' wake-ups, which only exist with plugins.
    let mut hooks = Vec::new();
    for (index, thread) in threads.iter().enumerate() {
        let Some(thread) = thread else {
            continue;
        };
        let id = WorldId(u16::try_from(index).expect("a world index"));
        hooks.push(crate::plugins::world_hooks(&global, id));
        let tasks = thread.sender.clone();
        crate::plugins::wake_owner_with(&global, id, move |t| {
            drop(tasks.send(WorldMsg::Task(t)));
        });
    }
    let mut waits: Vec<Duration> = (0..21)
        .map(|_| {
            let at = Instant::now();
            services
                .with_world(1, false, &mut |w, _| {
                    assert_eq!(w.handle().index, 1);
                })
                .expect("the Nether is lent");
            let waited = at.elapsed();
            // Each read asks the owner anew.
            soulshale_handover::end_leases();
            waited
        })
        .collect();
    waits.sort();
    assert!(
        waits[waits.len() / 2] < Duration::from_millis(1),
        "{waits:?}"
    );
    drop(hooks);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// A console command's events (`ServerCommandEvent`, `UnknownCommandEvent`) run before the
/// command takes the other worlds' levels: a plugin call from them reaches another world at
/// once, in both modes, and the command still gets every level afterwards.
#[test]
fn a_console_command_event_reaches_the_other_worlds_before_the_command_takes_them() {
    use soulshale_plugin_host::Handover;
    use std::sync::{Arc, Mutex};

    for parallel in [false, true] {
        let name = if parallel {
            "console-event-parallel"
        } else {
            "console-event-sequential"
        };
        let (dir, mut server) = start(
            name,
            &format!("[performance.tick]\nparallel-dimensions = {parallel}\n"),
        );
        server.step_once();
        let global = server.global.clone();
        // The worlds' plugin slots, which only exist with plugins: their hooks own them.
        let _hooks: Vec<_> = (0..3)
            .map(|i| crate::plugins::world_hooks(&global, WorldId(i)))
            .collect();
        let services = server.services();
        let seen = Arc::new(Mutex::new(None));
        let into = Arc::clone(&seen);
        server.run_on_overworld(move |_overworld, others| {
            // As a listener of the command's event: a call into the Nether.
            let event = services.with_world(1, true, &mut |w, whole| {
                assert!(whole && w.handle().index == 1);
            });
            let mut levels = 0;
            others.with_levels(&mut |l| levels = l.iter().flatten().count());
            *into.lock().expect("seen") = Some((event, levels));
        });
        let seen = seen.lock().expect("seen").take();
        assert_eq!(seen, Some((Ok(()), 2)), "parallel dimensions: {parallel}");
        server.step_once();
        server.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}
