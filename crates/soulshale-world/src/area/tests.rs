//! Tests of the order of an area's steps, on a generator that only checks what it is given.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use soulshale_base::ChunkPos;
use soulshale_chunk::slots::{ChunkGenerator, ChunkStatus, Neighbours, ProtoChunk, WorldInfo};

use super::{ChunkArea, GeneratorFailed};

/// Checks that every step gets what it requires; its features write into the chunks around.
struct Strict {
    world: WorldInfo,
    /// Fails in this step (counted from 1); 0: never.
    fails_at: usize,
    steps: AtomicUsize,
}

impl ChunkGenerator for Strict {
    fn new_chunk(&self, pos: ChunkPos) -> ProtoChunk {
        ProtoChunk::empty(pos, &self.world)
    }

    fn generate(
        &self,
        status: ChunkStatus,
        targets: &mut [ProtoChunk],
        neighbours: &mut Neighbours<'_>,
    ) {
        self.steps.fetch_add(1, Ordering::Relaxed);
        let [target] = targets else {
            panic!("one chunk per step");
        };
        assert_eq!(target.status, status.parent(), "{status:?}");
        let reach = status.requirement_radius().cast_signed();
        for dx in -reach..=reach {
            for dz in -reach..=reach {
                let pos = ChunkPos::new(target.pos.x + dx, target.pos.z + dz);
                if pos == target.pos {
                    assert!(neighbours.get(pos).is_none());
                    continue;
                }
                let needed = status.direct_requirement_at(dx.unsigned_abs().max(dz.unsigned_abs()));
                let found = neighbours.get(pos).map(|chunk| chunk.status);
                assert!(found >= needed, "{status:?} at {pos:?}: {found:?}");
                if status == ChunkStatus::Features && dx.abs().max(dz.abs()) == 1 {
                    let y = (dx + 1) * 3 + dz + 1;
                    let chunk = neighbours.get_mut(pos).expect("next to the target");
                    chunk.chunk.set_block(0, y, 0, 1);
                }
            }
        }
    }

    fn failed(&self) -> bool {
        self.fails_at != 0 && self.steps.load(Ordering::Relaxed) >= self.fails_at
    }
}

fn strict(fails_at: usize) -> Arc<Strict> {
    soulshale_chunk::facts::install_vanilla(&[], &[], 1);
    Arc::new(Strict {
        world: WorldInfo {
            dimension: "minecraft:overworld".to_owned(),
            dir: std::env::temp_dir(),
            min_y: 0,
            height: 16,
            seed: 0,
            has_sky_light: true,
            biomes: Arc::from(["minecraft:plains".to_owned()]),
            default_biome: 0,
            air: 0,
        },
        fails_at,
        steps: AtomicUsize::new(0),
    })
}

#[test]
fn every_step_gets_its_neighbours_and_every_chunk_its_decorations() {
    for size in [(1, 1), (2, 1), (3, 20), (20, 3)] {
        let generator = strict(0);
        let min = ChunkPos::new(-2, 5);
        let mut area = ChunkArea::new(generator.clone(), min, size);
        let (_, total) = area.progress();
        let mut most = 0;
        while !area.finished() {
            assert!(area.chunk(min).is_none());
            area.advance().expect("the generator does not fail");
            most = most.max(area.chunks.iter().flatten().count());
        }
        assert_eq!(generator.steps.load(Ordering::Relaxed), total as usize);
        assert_eq!(Arc::strong_count(&generator), 1, "dropped at the end");
        let columns = (size.0 + 22).min(19);
        assert!(
            most <= ((columns + size.0) * (size.1 + 22)) as usize,
            "{size:?} held {most}"
        );
        assert_eq!(
            area.chunks.iter().flatten().count(),
            (size.0 * size.1) as usize
        );
        for x in 0..size.0.cast_signed() {
            for z in 0..size.1.cast_signed() {
                let chunk = area.chunk(ChunkPos::new(min.x + x, min.z + z));
                let chunk = chunk.expect("inside a finished area");
                assert_eq!(chunk.status, ChunkStatus::Features);
                // One block from each of the 8 chunks around.
                let set = (0..9).filter(|&y| chunk.chunk.block(0, y, 0) == Some(1));
                assert_eq!(set.count(), 8, "{x}, {z} of {size:?}");
            }
        }
        assert!(area.chunk(ChunkPos::new(min.x - 1, min.z)).is_none());
    }
}

#[test]
fn a_failed_generator_ends_the_area() {
    let mut area = ChunkArea::new(strict(600), ChunkPos::new(0, 0), (2, 2));
    let steps = (0..1000).take_while(|_| area.advance().is_ok()).count();
    assert_eq!(steps, 599);
    assert_eq!(area.advance(), Err(GeneratorFailed));
    assert_eq!(area.heap_bytes(), 0);
    assert!(!area.finished());
}
