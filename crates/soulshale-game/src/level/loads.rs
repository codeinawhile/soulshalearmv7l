//! The synchronous chunk loads of a level (`getChunk(x, z, FULL, true)`) and the events of
//! chunks that became live.

use std::sync::Arc;

use soulshale_base::{BlockPos, ChunkPos};
use soulshale_world::chunks::{Chunks, LoadWait};

use super::Level;
use crate::hooks::{Event, EventKind, GameHooks, LentLevel, LentWrites};

/// A level whose synchronous load waits for chunk jobs: the plugin code in them
/// ([`GameHooks::while_loading`]) sees the level as far as it is loaded.
struct Loading<'a> {
    level: &'a mut Level,
    hooks: Arc<dyn GameHooks + Send>,
}

impl LoadWait for Loading<'_> {
    fn chunks(&mut self) -> &mut Chunks {
        &mut self.level.chunks
    }

    fn lend(&mut self, run: &mut dyn FnMut()) {
        // A chunk that became live during the load is read with its block entities.
        self.level.prepare_promoted();
        self.hooks.while_loading(self.level, run);
    }
}

impl Level {
    /// [`Chunks::load_now`]; with plugins the level answers the plugin code in the chunk jobs
    /// it waits for.
    #[inline]
    pub(super) fn load_now(&mut self, chunk: ChunkPos) -> bool {
        !self.chunks.read_loaded(chunk) && self.load_waiting(chunk)
    }

    #[cold]
    fn load_waiting(&mut self, chunk: ChunkPos) -> bool {
        match self.hooks.clone() {
            Some(hooks) => {
                soulshale_world::chunks::load_now(&mut Loading { level: self, hooks }, chunk)
            }
            None => self.chunks.load_now(chunk),
        }
    }

    /// [`Level::load_now`] for a plugin, which gets the chunk live: a stored one whose level
    /// just rose waits for a free job otherwise, visible but without its entities.
    pub(super) fn load_live(&mut self, chunk: ChunkPos) -> bool {
        !(self.chunks.read_loaded(chunk) && self.chunks.is_promoted(chunk))
            && self.load_waiting(chunk)
    }

    /// Makes the chunks that became live readable; their `CHUNK_LOAD` comes with the next
    /// [`Level::finish_promotions`].
    pub(super) fn prepare_promoted(&mut self) {
        let mut prepared = std::mem::take(&mut self.prepared_chunks);
        self.activate_promoted(&mut prepared);
        self.prepared_chunks = prepared;
    }

    /// Fires `CHUNK_LOAD` for chunks that became live (`flags` 1: generated now) or are needed
    /// again after their unload was told ([`Chunks::take_reloaded`]), each with its
    /// entities in the world ([`Level::load_promoted_entities`]) and followed by its
    /// `ENTITIES_LOAD`, as on Paper; without a listener the entities wait for the entity
    /// manager. The handlers' writes within `writes` apply at once, as on Paper. The chunk
    /// runtime's tick, the promotions between ticks and the loads plugins ask for run no action
    /// that depends on the world and lend [`LentWrites::World`]; a synchronous load inside a
    /// running game action ([`Level::load_chunk`]) lends the chunks' plugin data only.
    pub(super) fn finish_promotions(&mut self, chunks: &mut Vec<ChunkPos>, writes: LentWrites) {
        if !self.prepared_chunks.is_empty() {
            std::mem::swap(chunks, &mut self.prepared_chunks);
        }
        self.activate_promoted(chunks);
        let mut reloaded = Vec::new();
        self.chunks.take_reloaded(&mut reloaded);
        if self.hooks_for(EventKind::ChunkLoad).is_none() {
            return;
        }
        let first = self.load_events.len();
        let loaded = chunks.iter().chain(&reloaded);
        self.load_events.extend(loaded.copied().map(Some));
        for i in first..self.load_events.len() {
            // `None`: a handler before it loaded the chunk ([`Level::load_chunk_for_plugin`]).
            if let Some(chunk) = self.load_events[i].take() {
                self.chunk_load_event(chunk, writes);
            }
        }
        self.load_events.truncate(first);
    }

    /// `CHUNK_LOAD` of a chunk that became live, with its entities, and their `ENTITIES_LOAD`.
    pub(super) fn chunk_load_event(&mut self, chunk: ChunkPos, writes: LentWrites) {
        let Some(hooks) = self.hooks_for(EventKind::ChunkLoad) else {
            return;
        };
        let entities = self.load_promoted_entities(chunk);
        let mut ev = Event {
            pos: BlockPos::new(chunk.x, 0, chunk.z),
            flags: u32::from(self.chunks.generated_now(chunk)),
            ..Event::new(EventKind::ChunkLoad)
        };
        let mut lent = LentLevel {
            writes,
            ..LentLevel::of(self)
        };
        hooks.event_level(&mut lent, &mut ev);
        if entities {
            self.entities_load_event(chunk);
        }
    }
}
