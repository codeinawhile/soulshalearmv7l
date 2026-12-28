//! Saving: the world's side of it, capturing snapshots of its full chunks for the
//! [`SavePipeline`](super::save_pipeline::SavePipeline).

use std::sync::Arc;

use soulshale_base::ChunkPos;
use soulshale_chunk::ProtoChunk;
use soulshale_chunk::slots::ChunkStatus;

use super::{Chunks, Saving, Snapshot, system};

impl Chunks {
    /// What is not on disk yet: chunks changed since the last save round started, chunks of
    /// the running round still to capture (`None`: no round runs), and bytes of saves waiting
    /// for the disk.
    pub fn save_state(&self) -> (usize, Option<usize>, usize) {
        let saved = |pos: &&ChunkPos| self.holders.get(pos).is_none_or(|h| !h.skipped());
        (
            self.changed.iter().filter(saved).count(),
            self.save
                .round_chunks()
                .map(|pending| pending.iter().filter(saved).count()),
            self.slots.store.backlog(),
        )
    }

    /// Whether the chunk as last written back (its blocks, stored entities and POI) is on the
    /// disk, loaded or not ([`soulshale_chunk::slots::ChunkStore::on_disk`]). Never waits.
    pub fn on_disk(&self, pos: ChunkPos) -> bool {
        // In the order a change moves on. Inside a step of the chunk system its chunks are not
        // seen: such a chunk counts as unsaved. So do a refused one and one left out of the saves
        // ([`Chunks::set_persistent`]), which are never saved.
        let unsaved = match self.holders.get(&pos) {
            Some(holder) => holder.saving == Saving::Never || holder.unsaved(),
            None => self.system.as_ref().is_none_or(|system| {
                system
                    .protos
                    .get(&pos)
                    .is_some_and(|holder| holder.refused || holder.unsaved())
            }),
        };
        !unsaved && !self.save.is_encoding(pos) && self.slots.store.on_disk(pos)
    }

    /// Reports the chunks handed to storage with changed blocks (`on`): those since the last
    /// call; `None` on the first call and while it is off. Off it costs nothing.
    pub fn track_saved(&mut self, on: bool) -> Option<Vec<ChunkPos>> {
        self.save.track_saved(on)
    }

    /// Whether saves take the full chunk at `pos` (`true`, as every chunk starts) or leave it out:
    /// save rounds, joint save points and its unload then skip it, and nothing waits for
    /// it. It ends when the chunk unloads. `Some(false)`, and no change: the store has the
    /// chunk as a full one or entities of it, or may get them from a save under way. Left out of
    /// the saves then, what a player took from it would be there again after the next load.
    /// `None`: no full chunk is loaded there.
    pub fn set_persistent(&mut self, pos: ChunkPos, persistent: bool) -> Option<bool> {
        self.set_saving(
            pos,
            if persistent {
                Saving::Always
            } else {
                Saving::Never
            },
        )
    }

    /// Leaves the full chunk at `pos` out of the saves until something in it changes, for
    /// terrain that is made again. From then on it is saved as always, with everything in it. What
    /// counts as a change is everything but its light and the marks its post-processing uses up.
    /// `Some(false)`, and no change: as with [`Chunks::set_persistent`], where something changed
    /// since the chunk was generated, also in the same tick, or mobs of the generation joined
    /// ([`Chunks::note_generated_mobs`]), and for a chunk not [`Chunks::generated_now`]. `None`: no
    /// full chunk is loaded there.
    ///
    /// Live entities, block entities and POI the game did not write back yet are not seen here:
    /// they count once they are.
    pub fn save_from_first_change(&mut self, pos: ChunkPos) -> Option<bool> {
        self.set_saving(pos, Saving::FromFirstChange)
    }

    /// Mobs of its generation joined the world in the full chunk at `pos`. Its stored entities do
    /// not have them, so nothing would tell that they left it or died before a save; made again,
    /// the chunk would have new ones beside them. They count as its first change, also for a later
    /// [`Chunks::save_from_first_change`].
    pub fn note_generated_mobs(&mut self, pos: ChunkPos) {
        if let Some(holder) = self.holders.map_mut().get_mut(&pos) {
            holder.as_generated = false;
            if holder.saving == Saving::FromFirstChange {
                holder.touch_entities(pos, &mut self.changed);
            }
        }
    }

    fn set_saving(&mut self, pos: ChunkPos, saving: Saving) -> Option<bool> {
        let refused = self.save.left_out().contains_key(&pos)
            || (self.save.encoding(pos))
                .is_some_and(|c| c.highest_generated() == ChunkStatus::Full);
        let new = self.generated_now(pos);
        let holder = self.holders.map_mut().get_mut(&pos)?;
        if holder.saving == saving {
            return Some(true);
        }
        let stored = refused || holder.full_stored || holder.entities_stored;
        let possible = match saving {
            Saving::Always => true,
            Saving::Never => !stored,
            Saving::FromFirstChange => {
                !stored && holder.as_generated && (new || holder.saving == Saving::Never)
            }
        };
        if !possible {
            return Some(false);
        }
        holder.saving = saving;
        let marked = saving != Saving::FromFirstChange;
        holder.dirty = marked;
        holder.entities_dirty = marked;
        holder.poi_dirty = marked;
        if saving == Saving::Always {
            // Its changes queued it for no save round.
            self.changed.push(pos);
        }
        Some(true)
    }

    /// Takes the chunks out of an encode job's errors that are not to be saved any more: the job
    /// had them from before they were full.
    pub(super) fn drop_unsaveable(
        &self,
        errors: &mut Vec<(ChunkPos, std::io::Error)>,
        failed: &mut Vec<Snapshot>,
    ) {
        if errors.is_empty() {
            return;
        }
        let saved = |pos: &ChunkPos| self.holders.get(pos).is_none_or(|h| !h.skipped());
        errors.retain(|(pos, _)| saved(pos));
        failed.retain(|snapshot| saved(&snapshot.chunk.pos));
    }

    /// Keeps what an encode job could not turn into records: the stored record stays the last
    /// good one, so the change must not be forgotten. A loaded chunk is marked unsaved again; the
    /// snapshot of an unloaded one stays the version loads take and is saved again with the
    /// next save round.
    pub(super) fn keep_failed(&mut self, failed: Vec<Snapshot>, system: &mut system::ChunkSystem) {
        for snapshot in failed {
            let pos = snapshot.chunk.pos;
            if let Some(holder) = self.holders.map_mut().get_mut(&pos) {
                if snapshot.blocks {
                    holder.touch(pos, &mut self.changed);
                }
                if snapshot.entities {
                    holder.touch_entities(pos, &mut self.changed);
                }
                if snapshot.poi {
                    holder.touch_poi(pos, &mut self.changed);
                }
                continue;
            }
            if system.keep_failed(&snapshot, self) {
                continue;
            }
            self.save.keep_unloaded(snapshot);
        }
    }

    /// Takes the snapshot of a changed chunk for saving; `None` if it is unchanged or a job
    /// works on it (it is then saved in the next round).
    pub(super) fn capture(
        &mut self,
        pos: ChunkPos,
        system: &mut system::ChunkSystem,
    ) -> Option<Snapshot> {
        self.light_left &= !self.relight.is_empty() || !system.relighting.is_empty();
        let mut snapshot = self.capture_as_it_is(pos, system)?;
        if self.light_left && snapshot.blocks && system.relight_reaches(pos, &self.relight) {
            // Its sections are shared: the copy is small.
            let mut unlit = ProtoChunk::clone(&snapshot.chunk);
            unlit.light_on = false;
            snapshot.chunk = Arc::new(unlit);
            // Saved again with its light, if the world goes on.
            system.note_unsaved(pos, self);
        }
        Some(snapshot)
    }

    fn capture_as_it_is(
        &mut self,
        pos: ChunkPos,
        system: &mut system::ChunkSystem,
    ) -> Option<Snapshot> {
        let Some(holder) = self.holders.map_mut().get_mut(&pos) else {
            let mut requeue = false;
            let snapshot = system.capture(pos, &mut requeue);
            if requeue {
                self.changed.push(pos);
            }
            return snapshot;
        };
        if !holder.unsaved() {
            return None;
        }
        let chunk = holder.chunk.as_mut()?;
        // A dense chunk is packed by its encode job ([`super::save_pipeline::packed`]), not
        // on the tick.
        let blocks = std::mem::take(&mut holder.dirty);
        let entities = std::mem::take(&mut holder.entities_dirty)
            && (holder.entities_stored || !chunk.entities.is_empty());
        if entities {
            holder.entities_stored = !chunk.entities.is_empty();
        }
        let poi = std::mem::take(&mut holder.poi_dirty);
        holder.full_stored |= blocks;
        if blocks {
            let chunk = Arc::make_mut(chunk);
            chunk.inhabited_time = chunk
                .inhabited_time
                .saturating_add(std::mem::take(&mut holder.inhabited));
            // Until promotion the chunk itself still owns the stored ticks.
            if !holder.unpromoted {
                chunk.block_ticks = self.block_ticks.pack(pos, self.game_time);
                chunk.fluid_ticks = self.fluid_ticks.pack(pos, self.game_time);
            }
            chunk.last_update = self.game_time;
        }
        Some(Snapshot {
            chunk: Arc::clone(chunk),
            blocks,
            entities,
            poi,
            moment: self.marks.moment(pos),
        })
    }
}

/// A loaded chunk lit again is saved with its stored status
/// ([`system::ProtoHolder::relit_from`]) until it reaches it again, like Vanilla, which keeps the
/// status and only lights it again. Until its light step ran, that is with its stored light
/// ([`system::ProtoHolder::stored_light`]).
pub(super) fn keep_stored(chunk: &mut Arc<ProtoChunk>, holder: &system::ProtoHolder) {
    if let Some(stored) = holder.relit_from
        && stored > chunk.status
    {
        let chunk = Arc::make_mut(chunk);
        chunk.status = stored;
        if let Some(light) = &holder.stored_light {
            chunk.chunk.light_mut().clone_from(light);
        }
    }
}
