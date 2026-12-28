//! The wait of a plugin's own thread for a chunk, outside the world's owner.

use super::*;

/// A plugin's own thread loads a chunk that was never generated: it waits for the chunk request
/// without the world, which ticks on and is never lent meanwhile, until the world reports the
/// chunk loaded.
#[test]
fn a_plugin_thread_waits_for_its_chunk_while_the_world_ticks_on() {
    let (host, plugin, server) = host();
    let ticks = AtomicU64::new(0);
    let loaded = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            let mut asked_at = None;
            while !loaded.load(Ordering::Acquire) {
                let tick = ticks.fetch_add(1, Ordering::Relaxed);
                let token = server
                    .chunk_requests
                    .lock()
                    .expect("requests")
                    .first()
                    .copied();
                if let Some(token) = token {
                    // The chunk generates over a few ticks, then the world reports it.
                    if tick >= *asked_at.get_or_insert(tick) + 5 {
                        loaded.store(true, Ordering::Release);
                        let done = [crate::ChunkRequestDone { token, held: false }];
                        host.chunk_requests_done(&mut Lent { whole: true }, &done);
                    }
                }
                soulshale_platform::thread::sleep(Duration::from_millis(1));
            }
        });
        let before = ticks.load(Ordering::Relaxed);
        crate::api::chunks::await_off_owner(crate::context::thread_ctx(&plugin), WORLD, 5, 7);
        assert!(
            loaded.load(Ordering::Acquire),
            "the wait ended before the chunk loaded"
        );
        assert!(
            ticks.load(Ordering::Relaxed) >= before + 5,
            "the world stood"
        );
    });
    assert_eq!(server.chunk_requests.lock().expect("requests").len(), 1);
    assert!(
        server.asked.lock().expect("asked").is_empty(),
        "the world was lent"
    );
}

/// The world unloads while a plugin's thread waits for its chunk: the wait ends, and the
/// request's late end finds no waiter.
#[test]
fn a_chunk_wait_ends_when_its_world_unloads() {
    let (host, plugin, server) = host();
    std::thread::scope(|s| {
        s.spawn(|| {
            while server.chunk_requests.lock().expect("requests").is_empty() {
                soulshale_platform::thread::sleep(Duration::from_millis(1));
            }
            server.unloaded.store(true, Ordering::Relaxed);
        });
        crate::api::chunks::await_off_owner(crate::context::thread_ctx(&plugin), WORLD, 5, 7);
    });
    let token = server.chunk_requests.lock().expect("requests")[0];
    host.chunk_requests_done(
        &mut Lent { whole: true },
        &[crate::ChunkRequestDone { token, held: false }],
    );
    assert!(server.asked.lock().expect("asked").is_empty());
}
