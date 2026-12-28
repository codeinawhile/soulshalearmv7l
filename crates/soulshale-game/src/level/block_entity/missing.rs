//! Block entities a chunk lacks for its blocks.

use soulshale_base::{BlockPos, ChunkPos, jcast};
use soulshale_data::block::BlockState;

use super::{Level, new_block_entity};

impl Level {
    /// Gives the blocks of a live chunk that have a block entity but none in the chunk a new
    /// one: world editors and generators may write only the state of a chest or a sign.
    ///
    /// Vanilla does this when something asks for the block entity (`LevelChunk.getBlockEntity`
    /// with `IMMEDIATE`: a player's click, a hopper, a command); here it is there from the start,
    /// so every reader finds it. The new ones are empty and none that exists is touched. Only
    /// the palettes are read for a section without such blocks.
    pub(super) fn create_missing_block_entities(&mut self, pos: ChunkPos) {
        let needs = |state: u16| BlockState(state).block().info().block_entity != u16::MAX;
        let Some(chunk) = self.chunks.chunk(pos) else {
            return;
        };
        let mut missing = Vec::new();
        for (section, y) in chunk.chunk.sections().iter().zip(0..) {
            if !section.blocks().may_contain(needs) {
                continue;
            }
            let mut states = [0; 4096];
            section.blocks().copy_to(&mut states);
            let min = BlockPos::new(pos.x << 4, chunk.chunk.min_y() + y * 16, pos.z << 4);
            let mut plain = None;
            for (i, &state) in states.iter().enumerate() {
                if plain == Some(state) {
                    continue;
                }
                if !needs(state) {
                    plain = Some(state);
                    continue;
                }
                let i = jcast::len(i);
                let at = min.offset(i & 15, i >> 8, (i >> 4) & 15);
                if self.block_entities.get(at).is_none() {
                    missing.push((at, BlockState(state)));
                }
            }
        }
        for (at, state) in missing {
            // None for a moving piston: only the piston that moves it knows its block.
            if let Some(entity) = new_block_entity(state) {
                self.block_entities.insert(at, entity);
            }
        }
    }
}
