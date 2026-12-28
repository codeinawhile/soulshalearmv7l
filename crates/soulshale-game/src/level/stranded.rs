//! Entities in a chunk that cannot store them: its records are unreadable (and are never written
//! over), the chunks it needs are, or its stored entities take too long to join the world. A save that leaves them out
//! loses them, as the chunk they came from is saved without them. So they are stored with a chunk
//! that can be saved and leave the world, like those of a hidden chunk: each is in one place
//! only. Their data has their own position, so they are back there once that chunk loads.

use soulshale_base::ChunkPos;
use soulshale_world::chunks::Visibility;

use super::Level;

/// How far from a chunk that cannot be read another one is loaded when no chunk is: farther than
/// the generation of a chunk reaches.
const FAR: i32 = 16;

impl Level {
    /// Stores the entities of the hidden `chunk`, which cannot load, with the nearest chunk that
    /// can be saved. If there is none, they stay in the world for the next save.
    pub(super) fn store_stranded(&mut self, chunk: ChunkPos) {
        let mut carrier = self.chunks.nearest_saved(chunk);
        for (dx, dz) in [(FAR, 0), (-FAR, 0), (0, FAR), (0, -FAR)] {
            if carrier.is_some() {
                break;
            }
            self.load_chunk(ChunkPos::new(chunk.x + dx, chunk.z + dz));
            carrier = self.chunks.nearest_saved(chunk);
        }
        // The events of a load can have changed what is there.
        if self.unloading_roots(chunk).next().is_none() {
            return;
        }
        let Some(carrier) = carrier else {
            log::error!(
                "Cannot save the entities in chunk {}, {} of {}: neither it nor a chunk around it \
                 can be loaded",
                chunk.x,
                chunk.z,
                self.chunks.info().dimension
            );
            return;
        };
        log::warn!(
            "Chunk {}, {} of {} cannot be loaded: the entities that moved into it are saved with \
             chunk {}, {}",
            chunk.x,
            chunk.z,
            self.chunks.info().dimension,
            carrier.x,
            carrier.z
        );
        self.store_with(chunk, carrier);
    }

    /// Stores the entities in visible chunks whose stored ones are still to join the world with
    /// those, which bring them back: for a save that cannot wait for these chunks.
    pub fn store_waiting_entities(&mut self) {
        let sections = self.entities.store.sections();
        let mut waiting: Vec<ChunkPos> = sections
            .chunks()
            .map(|(x, z)| ChunkPos::new(x, z))
            .filter(|&c| {
                self.chunks.visibility(c) != Visibility::Hidden
                    && self.chunks.is_loaded_full(c)
                    && !self.chunks.entities_loaded(c)
            })
            .collect();
        waiting.sort_unstable_by_key(|c| (c.x, c.z));
        for chunk in waiting {
            if self.unloading_roots(chunk).next().is_some() {
                self.store_with(chunk, chunk);
            }
        }
    }

    /// Moves the entities of `chunk` out of the world into the stored ones of `carrier`.
    fn store_with(&mut self, chunk: ChunkPos, carrier: ChunkPos) {
        let roots: Vec<_> = self.unloading_roots(chunk).collect();
        let (records, _) = self.entity_records(&roots);
        if self.chunks.entities_loaded(carrier) {
            // Every write of the chunk has them, until it unloads.
            let parked = self.parked_entities.entry(carrier).or_default();
            parked.extend(records);
            self.write_entities(carrier);
        } else {
            let mut stored = self.chunks.stored_entities(carrier).to_vec();
            stored.extend(records);
            self.put_entities(carrier, stored);
        }
        self.remove_entities(chunk);
        if chunk == carrier {
            self.entity_chunks.insert(chunk);
        }
    }
}
