//! The neighbour updates of blocks 1.19 (`Blocks::update_neighbors`, `Blocks::neighbor_changed`):
//! what Vanilla's `updateNeighborsAt` and `neighborChanged` run, without a block change.

use soulshale_abi::{BlockPos, BlockState, block_state};
use soulshale_game::level::Level;
use soulshale_plugin_host::api::{Error, Result};

use super::blocks::{face, not_loaded, state};

/// `updateNeighborsAtExceptFromFacing(pos, source, skip)`.
pub(super) fn update_neighbors(
    level: &mut Level,
    pos: BlockPos,
    source: BlockState,
    skip: u32,
) -> Result<()> {
    let source = state(source)?.block();
    let skip = (skip != u32::MAX).then(|| face(skip)).transpose()?;
    let pos = soulshale_base::BlockPos::new(pos.x, pos.y, pos.z);
    if !level.is_loaded(pos) {
        return Err(not_loaded());
    }
    level.update_neighbors_at_except(pos, source, skip);
    Ok(())
}

/// `neighborChanged` of the block at `pos`, as the state `given` unless that is
/// [`block_state::NONE`].
pub(super) fn neighbor_changed(
    level: &mut Level,
    pos: BlockPos,
    source: BlockState,
    given: BlockState,
    moved: bool,
) -> Result<()> {
    let source = state(source)?.block();
    let given = (given != block_state::NONE)
        .then(|| state(given))
        .transpose()?;
    if moved && given.is_none() {
        return Err(Error::invalid(
            "a moved source needs the state that is told",
        ));
    }
    let pos = soulshale_base::BlockPos::new(pos.x, pos.y, pos.z);
    if !level.is_loaded(pos) {
        return Err(not_loaded());
    }
    match given {
        Some(given) => level.neighbor_changed_moved(given, pos, source, moved),
        None => level.neighbor_changed(pos, source),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::blocks::set_flags;
    use super::*;
    use soulshale_abi::{face, status};
    use soulshale_plugin_host::SetMode;

    /// A lamp placed without updates beside a redstone block lights with the update of its
    /// neighbours or with its own, not where the update leaves its side out.
    #[test]
    fn neighbour_updates_reach_the_blocks_beside() {
        use soulshale_data::block::ids;
        let mut level = crate::test_level::flat_level();
        let at = |x| soulshale_base::BlockPos::new(x, -50, 8);
        let (centre, lamp) = (at(8), at(9));
        let abi = |p: soulshale_base::BlockPos| BlockPos {
            x: p.x,
            y: p.y,
            z: p.z,
        };
        let quiet = set_flags(SetMode::NoPhysics);
        let dark = ids::REDSTONE_LAMP.default_state();
        let power = u32::from(ids::REDSTONE_BLOCK.default_state().0);
        let reset = |level: &mut Level| {
            level.set_block(lamp, dark, quiet);
            level.set_block(centre, ids::REDSTONE_BLOCK.default_state(), quiet);
            assert_eq!(level.block(lamp), dark);
        };
        reset(&mut level);
        update_neighbors(&mut level, abi(centre), power, face::EAST).expect("a loaded block");
        assert_eq!(level.block(lamp), dark, "the east side is left out");
        update_neighbors(&mut level, abi(centre), power, u32::MAX).expect("a loaded block");
        assert_ne!(level.block(lamp), dark, "lit by the update around");
        for given in [block_state::NONE, u32::from(dark.0)] {
            reset(&mut level);
            neighbor_changed(&mut level, abi(lamp), power, given, false).expect("a loaded block");
            assert_ne!(level.block(lamp), dark, "lit by its own update");
        }
        let refused = |r: Result<()>| r.expect_err("refused").code;
        let far = abi(at(4000));
        let none = block_state::NONE;
        assert_eq!(
            refused(update_neighbors(&mut level, far, power, u32::MAX)),
            status::NOT_LOADED
        );
        assert_eq!(
            refused(update_neighbors(&mut level, abi(centre), power, 6)),
            status::INVALID_ARGUMENT
        );
        assert_eq!(
            refused(neighbor_changed(&mut level, abi(lamp), none, none, false)),
            status::INVALID_ARGUMENT
        );
        assert_eq!(
            refused(neighbor_changed(&mut level, abi(lamp), power, none, true)),
            status::INVALID_ARGUMENT
        );
    }
}
