//! `chunks.update_blocks`: Vanilla's updates for blocks that are already there.

use soulshale_abi::chunks::block_update_flag;
use soulshale_abi::status;
use soulshale_base::{BlockMask, ChunkPos, SectionPos};
use soulshale_game::level::Level;

use super::{Result, chunk};

/// The columns (bit `x + z * 16`, as [`BlockMask::layer`] gives them) at the west, east, north and
/// south side of a chunk, each with the chunk beside it.
const SIDES: [([u64; 4], (i32, i32)); 4] = [
    ([0x0001_0001_0001_0001; 4], (-1, 0)),
    ([0x8000_8000_8000_8000; 4], (1, 0)),
    ([0xffff, 0, 0, 0], (0, -1)),
    ([0, 0, 0, 0xffff << 48], (0, 1)),
];

/// Runs the updates `flags` names for the `marked` blocks (by section Y) of a chunk; how many of
/// them changed their own shape or broke.
pub(in crate::chunk_batch) fn update_blocks(
    level: &mut Level,
    (x, z): (i32, i32),
    marked: &[(i32, BlockMask)],
    flags: u32,
) -> Result<u64> {
    let pos = chunk(level, x, z, false)?;
    let blocks = &level.chunks.chunk(pos).ok_or(status::NOT_LOADED)?.chunk;
    let (min, count) = (blocks.min_section(), blocks.section_count());
    let mut columns = [0u64; 4];
    for (y, mask) in marked {
        if usize::try_from(i64::from(*y) - i64::from(min)).map_or(true, |i| i >= count) {
            return Err(status::INVALID_ARGUMENT);
        }
        for layer in 0..16 {
            for (all, here) in columns.iter_mut().zip(mask.layer(layer)) {
                *all |= here;
            }
        }
    }
    for (side, (dx, dz)) in SIDES {
        let touched = columns.iter().zip(side).any(|(all, side)| all & side != 0);
        let beside = ChunkPos::new(pos.x + dx, pos.z + dz);
        if touched && level.chunks.chunk(beside).is_none() {
            return Err(status::NOT_LOADED);
        }
    }
    let mut changed = 0;
    if flags & block_update_flag::SHAPES != 0 {
        for (y, mask) in marked {
            changed += level.update_marked_shapes(SectionPos::new(pos.x, *y, pos.z), mask);
        }
    }
    if flags & block_update_flag::NEIGHBORS != 0 {
        for (y, mask) in marked {
            level.update_marked_neighbors(SectionPos::new(pos.x, *y, pos.z), mask);
        }
    }
    Ok(changed as u64)
}
