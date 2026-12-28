//! The chunk a hook between the parts of the terrain step works on.

use soulshale_base::{BlockPos, ChunkPos, jcast};
use soulshale_chunk::slots::TerrainChunk;
use soulshale_data::block::BlockState;

use crate::ProtoChunk;

/// A chunk of the terrain step as the slot's hook sees it.
pub(super) struct HookChunk<'a>(pub(super) &'a mut ProtoChunk);

impl TerrainChunk for HookChunk<'_> {
    fn pos(&self) -> ChunkPos {
        self.0.pos()
    }

    fn read_blocks(&self, out: &mut [u32]) {
        // The terrain stage's column blocks: copied layer by layer, no lookup per block.
        if let Some((states, height)) = self.0.terrain_columns() {
            let air = u32::from(BlockState::AIR.0);
            for (y, layer) in out.chunks_mut(256).enumerate() {
                for (column, slot) in layer.iter_mut().enumerate() {
                    *slot = if y < height {
                        u32::from(states[column * height + y])
                    } else {
                        air
                    };
                }
            }
            return;
        }
        let (min_y, base) = (self.0.min_y(), self.0.pos());
        let (bx, bz) = (base.x << 4, base.z << 4);
        for (i, slot) in out.iter_mut().enumerate() {
            let (x, z, y) = (
                jcast::len(i % 16),
                jcast::len((i / 16) % 16),
                jcast::len(i / 256),
            );
            *slot = u32::from(self.0.block(bx + x, min_y + y, bz + z).0);
        }
    }

    fn write_blocks(&mut self, blocks: &[u32]) {
        // The terrain stage's column blocks: only the entries that differ are set (a hook
        // changes few of them).
        let Some((states, height)) = self.0.terrain_columns() else {
            for (i, &state) in blocks.iter().enumerate() {
                self.write_block(i, state);
            }
            return;
        };
        let mut changed = Vec::new();
        for (y, layer) in blocks.as_chunks::<256>().0.iter().take(height).enumerate() {
            let columns = states.chunks_exact(height);
            for (column, (&state, old)) in layer.iter().zip(columns).enumerate() {
                if state != u32::from(old[y]) {
                    changed.push((y << 8) | column);
                }
            }
        }
        for i in changed {
            self.write_block(i, blocks[i]);
        }
    }

    fn read_biomes(&self, out: &mut [u32]) {
        let (qmin, base) = (self.0.min_y() >> 2, self.0.pos());
        let (qx0, qz0) = (base.x << 2, base.z << 2);
        for (i, slot) in out.iter_mut().enumerate() {
            let (x, z, y) = (
                jcast::len(i % 4),
                jcast::len((i / 4) % 4),
                jcast::len(i / 16),
            );
            *slot = u32::from(self.0.noise_biome(qx0 + x, qmin + y, qz0 + z));
        }
    }

    fn mark_post_processing(&mut self, pos: BlockPos) {
        self.0.mark_post_processing(pos.x, pos.y, pos.z);
    }
}

impl HookChunk<'_> {
    /// Sets entry `i` of a hook's blocks (`TerrainChunk::write_blocks`) to `state` unless it is
    /// no valid state or already there.
    fn write_block(&mut self, i: usize, state: u32) {
        let Ok(id) = u16::try_from(state) else {
            return;
        };
        let state = BlockState(id);
        if !state.is_valid() {
            return;
        }
        let (min_y, base) = (self.0.min_y(), self.0.pos());
        let (x, z, y) = (
            jcast::len(i % 16),
            jcast::len((i / 16) % 16),
            jcast::len(i / 256),
        );
        let (x, y, z) = ((base.x << 4) + x, min_y + y, (base.z << 4) + z);
        if self.0.block(x, y, z) != state {
            self.0.set_block(x, y, z, state);
        }
    }
}
