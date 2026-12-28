//! Structures laid out for a plugin and placed on copies of chunks ([`LaidStructure`]), as
//! `/place structure` does both; no world is touched.

use soulshale_base::random::{DecorationRandom, LegacyRandom};
use soulshale_base::{BlockPos, ChunkPos};
use soulshale_chunk::slots::{self, LayoutError, StructureLayout, WorldInfo};

use super::plan::{Around, FeaturePlan, PlanError};
use super::{InFlight, SharedTerrain, take};
use crate::feature::region::ChunkRect;
use crate::structure::{LevelHeight, StructureStart};
use crate::{ProtoChunk, place};

/// How many chunks around the structure's box its features may write into, where they are there: as
/// `/place` copies them.
const MARGIN: i32 = 2;

/// A structure start that belongs to no chunk, with the tables it was laid out with
/// ([`StructureLayout::start`]). Its pieces remember what they did while they were placed, so it
/// is placed once.
#[derive(Debug)]
pub struct LaidStructure {
    terrain: SharedTerrain,
    start: StructureStart,
}

/// [`ChunkGenerator::lay_out`](slots::ChunkGenerator::lay_out) with the tables of `terrain`.
pub(super) fn lay_out(
    terrain: &SharedTerrain,
    world: &WorldInfo,
    structure: &str,
    chunk: ChunkPos,
) -> Result<StructureLayout, LayoutError> {
    soulshale_base::fpenv::ensure_default();
    let generator = terrain.get();
    let id = generator.structures().structure_id(structure);
    let height = LevelHeight {
        min_y: world.min_y,
        height: world.height.cast_signed(),
    };
    let start = place::structure_start(&generator, id.ok_or(LayoutError::Unknown)?, chunk, height)
        .ok_or(LayoutError::NoStart)?;
    let (pieces, settles) = {
        let pieces = start.pieces();
        (pieces.len(), pieces.iter().any(|p| !p.height_settled()))
    };
    let bounds = bounds(&start);
    let terrain = terrain.clone();
    Ok(StructureLayout {
        pieces,
        settles,
        bounds,
        start: Box::new(LaidStructure { terrain, start }),
        keeps: None,
    })
}

fn bounds(start: &StructureStart) -> (BlockPos, BlockPos) {
    let bb = start.bounding_box();
    (
        BlockPos::new(bb.min_x(), bb.min_y(), bb.min_z()),
        BlockPos::new(bb.max_x(), bb.max_y(), bb.max_z()),
    )
}

impl LaidStructure {
    /// Places it, moved up by `offset_y`, with the random of `seed` on copies: `chunk` gives the
    /// finished chunks of a rectangle, at least those of its box. It reads any of them; what it
    /// would write beyond them is dropped. The chunks given stay as they are; the plan has the
    /// next version of those that changed.
    pub fn place<'c>(
        mut self,
        seed: i64,
        offset_y: i32,
        chunk: &dyn Fn(ChunkPos) -> Option<&'c slots::ProtoChunk>,
    ) -> Result<FeaturePlan, PlanError> {
        soulshale_base::fpenv::ensure_default();
        if offset_y != 0 {
            self.start.move_vertically(offset_y);
        }
        let (low, high) = bounds(&self.start);
        let (min, max) = (low.chunk(), high.chunk());
        let held = with_margin(min, max, |pos| chunk(pos).is_some());
        let before: Option<Vec<&slots::ProtoChunk>> = held.iter().map(chunk).collect();
        let before = before.ok_or(PlanError::OutOfReach)?;
        let flight = InFlight::default();
        let job = flight.start();
        let on_blocks = |chunk: &&slots::ProtoChunk| {
            let mut proto = take(chunk, &job);
            // `/place` works on loaded chunks: the ground is what stands there now.
            proto.prime_wg_heightmaps();
            proto
        };
        let mut protos: Vec<ProtoChunk> = before.iter().map(on_blocks).collect();

        let generator = self.terrain.get();
        let mobs = self.terrain.0.structure_mobs.get().map(|mobs| &**mobs);
        let around = Around(chunk);
        // `/place` has the region's random at the middle of the box.
        let center = ChunkPos::new(min.x + (max.x - min.x) / 2, min.z + (max.z - min.z) / 2);
        let mut region = generator.wide_region(protos.iter_mut().collect(), held, center);
        region.set_far_blocks(Some(&around));
        region.set_structure_mobs(mobs, generator.structures());
        region.allow_missing_chunks();
        let mut random = DecorationRandom::legacy(LegacyRandom::new(seed));
        let (start, chunks) = (&self.start, (min, max));
        place::place_structure(&generator, start, &mut region, &mut random, chunks);
        if region.missed_chunk() {
            return Err(PlanError::OutOfReach);
        }
        drop(region);
        let mut plan = FeaturePlan::default();
        for (before, proto) in before.into_iter().zip(protos) {
            if !untouched(before, &proto) {
                plan.finish(before, proto);
            }
        }
        Ok(plan)
    }
}

/// The chunks from `min` to `max` and up to [`MARGIN`] more on each side, as far as `there` has
/// them.
fn with_margin(min: ChunkPos, max: ChunkPos, there: impl Fn(ChunkPos) -> bool) -> ChunkRect {
    let more = |from: ChunkPos, dx: i32, dz: i32| {
        let next = |n: &i32| there(ChunkPos::new(from.x + n * dx, from.z + n * dz));
        (1..=MARGIN)
            .take_while(next)
            .last()
            .unwrap_or(0)
            .unsigned_abs()
    };
    let (west, north) = (more(min, -1, 0), more(min, 0, -1));
    let (east, south) = (more(max, 1, 0), more(max, 0, 1));
    ChunkRect {
        min: ChunkPos::new(
            min.x.wrapping_sub_unsigned(west),
            min.z.wrapping_sub_unsigned(north),
        ),
        width: max.x.abs_diff(min.x) + 1 + west + east,
        depth: max.z.abs_diff(min.z) + 1 + north + south,
    }
}

/// Whether nothing was placed in a chunk: its sections are still shared.
fn untouched(before: &slots::ProtoChunk, proto: &ProtoChunk) -> bool {
    let sections = before.chunk.sections().iter().zip(proto.sections());
    proto.entities().is_empty()
        && proto.block_entities().is_empty()
        && proto.block_ticks().ticks().len() == before.block_ticks.len()
        && proto.fluid_ticks().ticks().len() == before.fluid_ticks.len()
        && sections
            .into_iter()
            .all(|(a, b)| std::sync::Arc::ptr_eq(a, b))
}
