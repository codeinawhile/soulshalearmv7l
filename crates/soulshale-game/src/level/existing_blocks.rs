//! Updates of blocks that are already there (`chunks.update_blocks` of plugins): what
//! [`Level::set_block`] runs around a block it writes, without the write and without `onPlace`.

use soulshale_base::{BlockMask, SectionPos};

use super::neighbors::is_plain;
use super::{Level, UPDATE_LIMIT, update};
use crate::block::hook_events;
use crate::block::transform::update_from_neighbour_shapes;

/// How a block takes its new shape; the block is all that changes, so plugins may write in its
/// event.
const SHAPE_FLAGS: u32 = update::CLIENTS | update::LEND;

impl Level {
    /// `Block.updateFromNeighbourShapes` and `Block.updateOrDestroy` of the `marked` blocks of
    /// `section`, in the order of their index. How many of them changed or broke, without the
    /// blocks their change updated. The chunks of the blocks and of their neighbours are loaded.
    pub fn update_marked_shapes(&mut self, section: SectionPos, marked: &BlockMask) -> usize {
        let mut changed = 0;
        for pos in marked.positions(section) {
            let state = self.block(pos);
            if is_plain(state) {
                continue;
            }
            let shape = update_from_neighbour_shapes(self, state, pos);
            // A plugin asked on the way (a plant that has to go) may have written the block: what
            // it was is not written back over that and drops nothing.
            if self.block(pos) == state
                && hook_events::shape_follows(self, pos, (state, shape), (pos, state))
                && self.update_or_destroy(state, shape, pos, SHAPE_FLAGS, UPDATE_LIMIT)
            {
                changed += 1;
            }
        }
        changed
    }

    /// `neighborChanged` of the `marked` blocks of `section`, in the order of their index, each
    /// followed by the neighbour and comparator updates of `Level.setBlock` around it if its type
    /// is still there.
    pub fn update_marked_neighbors(&mut self, section: SectionPos, marked: &BlockMask) {
        for pos in marked.positions(section) {
            let block = self.block(pos).block();
            self.neighbor_changed(pos, block);
            let state = self.block(pos);
            if state.block() != block {
                continue;
            }
            self.update_neighbors_at(pos, block);
            if Self::has_analog_output(state) {
                self.update_neighbour_for_output_signal(pos, block);
            }
        }
    }
}
