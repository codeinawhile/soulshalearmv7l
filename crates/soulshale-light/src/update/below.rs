//! Sky light filled below the world in the queue (`SkyLightEngine.propagateFromEmptySections`).
//!
//! A step from the bottom row of a chunk that keeps no light below the world into a chunk that
//! does lights the whole column below the world there with the level it reaches. Those cells
//! hold more light than their neighbours give them, so clearing and lighting them cell by cell
//! would leave them too dark.

use soulshale_base::{ChunkPos, Direction};

use super::{ALL_DIRECTIONS, Queue, Update, step};

impl<'a> Update<'a> {
    /// Whether light that steps from one cell into the next fills the column below the world.
    pub(super) fn fills(&mut self, from: [i32; 3], to: [i32; 3]) -> bool {
        let chunk = |cell: [i32; 3]| ChunkPos::new(cell[0] >> 4, cell[2] >> 4);
        from[1] == 0
            && to[1] == 0
            && chunk(from) != chunk(to)
            && self.chunk(chunk(from)).is_some()
            && self.chunk(chunk(to)).is_some()
            && !self.store(chunk(from))[0]
            && self.store(chunk(to))[0]
    }

    /// Clears the cells below the world under `top` that light of level `from` beside it may
    /// have filled.
    pub(super) fn clear_filled(&mut self, queue: &mut Queue<'a>, top: [i32; 3], from: u8) {
        for y in -16..0 {
            let cell = [top[0], y, top[2]];
            let Some((slot, index)) = queue.at(self, cell) else {
                return;
            };
            let level = queue.level(slot, index);
            if level > 0 && level < from {
                queue.set(slot, index, 0);
                queue.decrease.push((cell, level, ALL_DIRECTIONS));
                self.fill_again(queue, cell);
            }
        }
    }

    /// Lets the light beside the column of a cleared cell below the world fill it again.
    pub(super) fn fill_again(&mut self, queue: &mut Queue<'a>, cell: [i32; 3]) {
        if cell[1] >= 0 {
            return;
        }
        let top = [cell[0], 0, cell[2]];
        for dir in Direction::ALL {
            let beside = step(top, dir);
            if !self.fills(beside, top) {
                continue;
            }
            if let Some((slot, index)) = queue.at(self, beside) {
                let level = queue.level(slot, index);
                let to_column = 1 << dir.opposite() as u8;
                queue.increase[usize::from(level)].push((beside, to_column, false));
            }
        }
    }

    /// Fills the column below the world under `top` with `level`.
    pub(super) fn fill(&mut self, queue: &mut Queue<'a>, top: [i32; 3], level: u8) {
        for y in -16..0 {
            let cell = [top[0], y, top[2]];
            let Some((slot, index)) = queue.at(self, cell) else {
                return;
            };
            if queue.level(slot, index) < level {
                queue.set(slot, index, level);
                queue.increase[usize::from(level)].push((cell, ALL_DIRECTIONS, false));
            }
        }
    }
}
