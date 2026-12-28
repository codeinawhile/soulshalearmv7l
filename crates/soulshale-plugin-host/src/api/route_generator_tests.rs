//! Calls of generator code: on a world whose owner waits for its chunk, and in a chunk load of a
//! plugin's own callback.

use super::*;

/// A plugin's call from a generation job (a structure event) reads a world whose owner waits
/// for that job's chunk with the world in use: the owner declines it instead of both waiting
/// for each other, and the read is answered from what the world published (its spawn), without
/// a warning; a read that cannot be answered there is refused and reported.
#[test]
fn a_generator_read_of_a_world_waiting_for_its_chunk_is_answered_from_what_it_published() {
    let mut server = Server::default();
    server.slots.push((OTHER.index, Slot::new("other")));
    let (_host, plugin, server) = host_with(server);
    let loaded = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let (owned, owns) = std::sync::mpsc::channel();
        let (server, loaded) = (&server, &loaded);
        scope.spawn(move || {
            let _owned = server.slots[0].1.own();
            owned.send(()).expect("send");
            owner_wait_for(Wait::ChunkLoad, None, || {
                loaded.load(Ordering::Acquire).then_some(())
            });
        });
        owns.recv().expect("owned");
        let (read, block, player) = soulshale_handover::as_generator(|| {
            let mut ctx = CallCtx::thread(&plugin);
            let read = read_on_owner(&mut ctx, &Subject::World(OTHER), |_| Ok(()));
            let reported = plugin.gate.generator.load(Ordering::Relaxed);
            let block = Subject::Block(OTHER, BlockPos { x: 1, y: 2, z: 3 });
            let block = read_on_owner(&mut ctx, &block, |_| Ok(())).map_err(|e| e.code);
            let player = read_on_owner(&mut ctx, &player_in(OTHER.index), |_| Ok(()));
            (read.map(|()| reported), block, player)
        });
        loaded.store(true, Ordering::Release);
        assert_eq!(
            read.map_err(|e| e.code),
            Ok(0),
            "answered without a warning"
        );
        assert_eq!(block, Err(status::WRONG_OWNER));
        assert!(player.is_ok(), "as its world published it: {player:?}");
    });
    assert_eq!(plugin.gate.generator.load(Ordering::Relaxed), 1);
}

/// A world that waits for a chunk lends generator code a view of its step: blocks are read and
/// written there (the write waits for the next apply point), and a player whose packet loads
/// the chunk, so it is out of the world, is read as its world published it last.
#[test]
fn a_generator_reaches_a_world_that_lends_itself_while_it_loads() {
    let mut server = Server::default();
    server.slots.push((OTHER.index, Slot::new("other")));
    let (_host, plugin, server) = host_with(server);
    let behind = WriteBehind::new(Arc::new(AtomicBool::new(false)));
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let (server, done, behind) = (&server, &done, &behind);
        scope.spawn(move || {
            let slot = server.slot(OTHER);
            let _owned = slot.own();
            let mut step = Step {
                handle: OTHER,
                behind,
            };
            let mut load = soulshale_handover::PollingWait::new(Wait::ChunkLoad);
            while !done.load(Ordering::Acquire) {
                slot.hold_for_generators(&mut step, false, || load.serve());
                std::thread::yield_now();
            }
        });
        soulshale_handover::as_generator(|| {
            let mut ctx = CallCtx::thread(&plugin);
            let block = Subject::Block(OTHER, BlockPos { x: 1, y: 2, z: 3 });
            let read = read_on_owner(&mut ctx, &block, |_| Ok(()));
            assert!(read.is_ok(), "{read:?}");
            let write = on_owner_or_queue(&mut ctx, &block, port_write, queue_nothing);
            assert!(write.is_ok(), "{write:?}");
            let player = read_on_owner(&mut ctx, &player_in(OTHER.index), |_| Ok(()));
            assert!(player.is_ok(), "{player:?}");
        });
        soulshale_handover::end_leases();
        done.store(true, Ordering::Release);
    });
    assert!(behind.is_pending());
    assert_eq!(plugin.gate.generator.load(Ordering::Relaxed), 0);
}

/// Generator code that a chunk load of a plugin's callback runs on its own thread calls with the
/// context of that callback, which the load holds: it reads as from a thread of its own. Any other
/// code gets no context that is in use.
#[test]
fn a_generator_in_a_chunk_load_calls_with_the_context_of_the_loading_callback() {
    let (_host, plugin, _server) = host();
    let block = Subject::Block(WORLD, BlockPos { x: 1, y: 2, z: 3 });
    let behind = WriteBehind::new(Arc::new(AtomicBool::new(false)));
    let mut step = Step {
        handle: OTHER,
        behind: &behind,
    };
    let mut callback = CallCtx::new(Some(&mut step), &plugin);
    let raw = callback.as_raw();
    let read = || api::read(raw, block, |_| Ok(())).map_err(|e| e.code);
    let load = api::with_context(raw, |_| {
        assert_eq!(read(), Err(status::WRONG_PHASE));
        assert_eq!(soulshale_handover::as_generator(read), Ok(()));
        Ok(())
    });
    assert!(load.is_ok());
    assert_eq!(read(), Ok(()));
}
