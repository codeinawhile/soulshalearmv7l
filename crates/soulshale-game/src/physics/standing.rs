//! The usual answer of `findSupportingBlock` from two block reads.

use soulshale_base::math::{floor, frac};
use soulshale_base::{Aabb, BlockPos, Vec3};
use soulshale_data::block::{flags, ids};

use super::Blocks;

/// How far `at` must be from the sides of its column: closer, the centre of the next column is
/// as near within rounding.
const SIDE: f64 = 1.0e-3;

/// The block below the middle of an entity at `at` when it alone decides what
/// [`super::supporting_block_in_context`] finds in the thin `area` below the feet: a full cube
/// whose top is at the feet. Its centre is nearer than that of any other column, and blocks
/// further down are further away. Only a shape that reaches out of the block at the feet could
/// tie with it. `None` = search.
pub(super) fn block_below(blocks: &dyn Blocks, area: &Aabb, at: Vec3) -> Option<BlockPos> {
    let inside = |v: f64| (SIDE..=1.0 - SIDE).contains(&frac(v));
    let on_top = frac(at.y) == 0.0
        && area.max_y == at.y
        && area.min_y < at.y
        && area.min_y > at.y - 0.25
        && inside(at.x)
        && inside(at.z)
        && area.min_x < at.x
        && at.x < area.max_x
        && area.min_z < at.z
        && at.z < area.max_z;
    if !on_top {
        return None;
    }
    let feet = BlockPos::new(floor(at.x), floor(at.y), floor(at.z));
    let below = BlockPos::new(feet.x, feet.y - 1, feet.z);
    let state = blocks.state(below);
    let cube = state.has(flags::COLLISION_FULL_BLOCK)
        && !state.has(flags::LARGE_COLLISION_SHAPE)
        && state.block() != ids::SCAFFOLDING
        && !state.block().info().dynamic_shape;
    (cube && !blocks.state(feet).has(flags::LARGE_COLLISION_SHAPE)).then_some(below)
}
