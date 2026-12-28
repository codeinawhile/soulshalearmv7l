//! What `save-all flush` promises: one moment of the worlds, also when they change while it saves.

use super::travel::on;
use super::unload_transfers::copy_all;
use super::*;
use soulshale_base::{BlockPos, ChunkPos};
use soulshale_block::StateExt;
use soulshale_data::block::ids::{BELL, GLASS};
use soulshale_nbt::{Tag, snbt};

/// Changed chunks in rows of 32: more than one tick of a save round takes.
const ROWS: i32 = 20;
/// The first, one in the middle and the last chunk of the round, in two regions.
const PROBES: [ChunkPos; 3] = [
    ChunkPos::new(0, 0),
    ChunkPos::new(31, 9),
    ChunkPos::new(32, 19),
];

fn lobby(server: &Server) -> WorldId {
    let dimensions = &server.global.world.dimensions;
    dimensions.world("minecraft:lobby").unwrap()
}

/// Loads `chunks` with their entities and keeps them loaded.
fn hold(server: &mut Server, chunks: &[ChunkPos]) {
    let lobby = lobby(server);
    on(server, lobby, |w| {
        for &chunk in chunks {
            w.level_mut().set_chunk_forced(chunk, true);
        }
    });
    let deadline = Instant::now() + WAIT;
    while !on(server, lobby, |w| {
        chunks.iter().all(|&c| w.level().entities_loaded(c))
    }) {
        assert!(Instant::now() < deadline, "the chunks load");
        server.step_once();
    }
}

fn bell(chunk: ChunkPos, step: i32) -> BlockPos {
    BlockPos::new(chunk.x * 16 + 8, 64 + step, chunk.z * 16 + 8)
}

fn stand(probe: usize, step: i32) -> u128 {
    (0x2495 + probe as u128) << 64 | u128::from(step.unsigned_abs())
}

/// Takes every probe from `step - 1` to `step`: one more bell (a block, a block entity and a
/// POI), and another armor stand in place of the one before.
fn change(server: &mut Server, step: i32) {
    let lobby = lobby(server);
    on(server, lobby, |w| {
        let level = w.level_mut();
        for (probe, &chunk) in PROBES.iter().enumerate() {
            let at = bell(chunk, step);
            level.set_block_and_update(at, BELL.default_state());
            if let Some(old) = level.entities.store.by_uuid(stand(probe, step - 1)) {
                level.entities.despawn_unspawned(old);
            }
            let nbt = format!(
                "{{id:\"minecraft:armor_stand\",NoGravity:1b,Pos:[{}d,200d,{}d]}}",
                at.x, at.z
            );
            let nbt = snbt::parse_compound(&nbt).unwrap();
            assert!(level.load_entity(nbt.with("UUID", Tag::uuid(stand(probe, step)))));
        }
    });
}

/// The step that everything in every probe is at after a start from `dir`.
fn step_in(dir: &Path, toml: &str, last: i32) -> i32 {
    let mut server = start_in(dir, toml);
    server.set_pause_when_empty(0);
    hold(&mut server, &PROBES);
    let lobby = lobby(&server);
    let found = on(&mut server, lobby, |w| {
        let level = w.level();
        let mut found = Vec::new();
        for (probe, &chunk) in PROBES.iter().enumerate() {
            let steps = |has: &dyn Fn(i32) -> bool| (0..=last).filter(|&s| has(s)).collect();
            let upto = |steps: Vec<i32>| {
                assert_eq!(
                    steps,
                    (0..i32::try_from(steps.len()).unwrap()).collect::<Vec<_>>()
                );
                steps.last().copied()
            };
            let stands: Vec<i32> =
                steps(&|s| level.entities.store.by_uuid(stand(probe, s)).is_some());
            assert_eq!(stands.len(), 1, "{chunk:?}: one stand, none lost or twice");
            found.push([
                upto(steps(&|s| level.block(bell(chunk, s)).is(BELL))),
                upto(steps(&|s| level.block_entity_nbt(bell(chunk, s)).is_some())),
                upto(steps(&|s| {
                    level.entities.poi.exists(bell(chunk, s), |_| true)
                })),
                stands.first().copied(),
            ]);
        }
        found
    });
    server.shutdown();
    let step = found[0][0].expect("the first bell");
    assert_eq!(
        found,
        [[Some(step); 4]; 3],
        "blocks, block entities, POI, entities"
    );
    step
}

/// Blocks, block entities, POI and entities change in every tick between the command and
/// "Saved the game". A kill right after the answer finds all of them as they were in one of
/// these ticks, not as each chunk was when the round took it; a stop finds the last state.
#[test]
fn a_flush_saves_one_moment_of_changing_chunks() {
    for format in ["anvil", "soulshale"] {
        let toml = format!(
            "[storage]\nworld-format = \"{format}\"\n\n[extra-worlds.lobby]\ngenerator = \"void\"\n"
        );
        let (dir, mut server) = start(&format!("save-moment-{format}"), &toml);
        server.set_pause_when_empty(0);
        server.ticks_until_autosave = i64::MAX;
        let chunks: Vec<ChunkPos> = (0..ROWS)
            .flat_map(|z| (0..33).map(move |x| ChunkPos::new(x, z)))
            .collect();
        hold(&mut server, &chunks);
        let lobby = lobby(&server);
        on(&mut server, lobby, |w| {
            for chunk in &chunks {
                let at = BlockPos::new(chunk.x * 16 + 1, 100, chunk.z * 16 + 1);
                w.level_mut()
                    .set_block_and_update(at, GLASS.default_state());
            }
        });
        change(&mut server, 0);

        let (done, result) = std::sync::mpsc::channel();
        server.save_everything(
            true,
            true,
            Some(Box::new(move |ok| done.send(ok.is_ok()).unwrap())),
        );
        let deadline = Instant::now() + WAIT;
        let mut last = 0;
        let saved = loop {
            server.step_once();
            if let Ok(ok) = result.try_recv() {
                break ok;
            }
            assert!(Instant::now() < deadline, "the save ends");
            // The bells stay below the stands.
            if last < 100 {
                last += 1;
                change(&mut server, last);
            }
        };
        assert!(saved, "{format}");
        let killed = new_dir(&format!("save-moment-{format}-killed"));
        copy_all(&dir.join("world"), &killed.join("world"));
        server.shutdown();

        let step = step_in(&killed, &toml, last);
        assert!(
            step > 0,
            "{format}: also what changed after the round took the chunks"
        );
        assert_eq!(step_in(&dir, &toml, last), last, "{format}: after a stop");
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&killed);
    }
}
