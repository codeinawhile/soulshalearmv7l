//! What a chunk on which features are planned needs besides ([`crate::slot::FeaturePlanner`]).

use rustc_hash::FxHashMap;

use super::ProtoChunk;

impl ProtoChunk {
    /// Forgets the block entities and entities, for a chunk whose next features report only their
    /// own; the ticks and marks stay. A world generation heightmap is worked out from the blocks
    /// again at its next use.
    pub(crate) fn forget_additions(&mut self) {
        self.block_entities = FxHashMap::default();
        self.entities = Vec::new();
        self.defer_wg_heightmaps();
    }
}
