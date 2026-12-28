//! Many worlds created in a row.

use super::*;

/// Few new worlds prepare at the same time and the others wait for their turn (hundreds of
/// waiting threads took the cores from the chunk workers, #2466); those created after many
/// others unload the chunks of their spawn search at once, also while the empty server is paused.
#[test]
fn worlds_created_in_a_row_prepare_a_few_at_a_time() {
    for (parallel, paused) in [(false, true), (true, false)] {
        let toml = format!(
            "[performance.tick]\nparallel-dimensions = {parallel}\n\n\
             [performance.chunks]\nunload-delay = 6000\n"
        );
        let (dir, mut server) = start(&format!("many-worlds-{parallel}"), &toml);
        server.set_pause_when_empty(i32::from(paused));
        for _ in 0..25 {
            server.step_once();
        }
        let is_paused = &server.global.plugin.paused;
        assert_eq!(is_paused.load(std::sync::atomic::Ordering::Relaxed), paused);
        let ids: Vec<WorldId> = (0..8)
            .map(|i| {
                let spec = crate::worlds::WorldSpec {
                    name: format!("arena{i}"),
                    environment: Environment::Normal,
                    generator: "void".to_owned(),
                    generator_settings: String::new(),
                    seed: Some(7),
                    generate_structures: false,
                    bonus_chest: false,
                    dimension_type: None,
                    spawn: None,
                    base: String::new(),
                    replaces: None,
                    only_new: false,
                    held: None,
                };
                server.open_world_in_background(&spec, true).unwrap()
            })
            .collect();
        let (running, waiting) = server.preparations.counts();
        assert!(running <= 4 && running + waiting == 8);
        // At the speed of a running server: which worlds are created in a row counts in ticks.
        let end = Instant::now() + WAIT;
        while server.preparations.counts() != (0, 0) && Instant::now() < end {
            server.step_once();
            std::thread::sleep(Duration::from_millis(50));
        }
        let dims = &server.global.world.dimensions;
        assert!(ids.iter().all(|&id| dims.is_loaded(id)));
        assert_eq!(server.preparations.counts(), (0, 0));
        // The first ones keep their chunks for the unload delay; the unload waits for the disk.
        let end = Instant::now() + Duration::from_secs(20);
        let mut loaded = with_chunks(&mut server, &ids);
        while loaded.len() > 4 && Instant::now() < end {
            server.step_once();
            std::thread::sleep(Duration::from_millis(5));
            loaded = with_chunks(&mut server, &ids);
        }
        assert_eq!(loaded.len(), 4, "{loaded:?}");
        server.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}

/// Which of the worlds `ids` have chunks in memory, and how many.
fn with_chunks(server: &mut Server, ids: &[WorldId]) -> Vec<(WorldId, usize)> {
    let (tx, rx) = std::sync::mpsc::channel();
    for &id in ids {
        let tx = tx.clone();
        server.run_in_world(
            id,
            Box::new(move |w: &mut crate::world::ServerWorld| {
                let _ = tx.send((id, w.level().chunks.loaded()));
            }),
        );
    }
    drop(tx);
    rx.iter().filter(|&(_, chunks)| chunks > 0).collect()
}
