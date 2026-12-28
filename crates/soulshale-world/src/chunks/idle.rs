//! What the chunks do while no job is in flight: free the job buffers (#291), pack the blocks of
//! chunks left below full (#591) and move the data of the loaded chunks into fresh memory once
//! many chunks unloaded (#508); and unloading a chunk early on a plugin's request.

use std::sync::Arc;

use soulshale_base::ChunkPos;

use super::cold::Slot;
use super::{Chunks, FULL_LEVEL, MAX_LEVEL, Saving, TicketShape};

/// Ticks without a chunk job after which the slots' job buffers are freed (30 s), and again
/// every such interval while no job runs.
const IDLE_TRIM_TICKS: u64 = 30 * 20;

/// Chunks compacted per tick: about 50 KiB each, so a round costs the tick well under a
/// millisecond however many chunks are loaded.
const COMPACT_PER_TICK: usize = 32;

/// Chunks below full whose dense blocks are packed per tick: packing a chunk builds the
/// palettes of all its sections, so a few per tick keep the round well under a millisecond.
const PACK_PER_TICK: usize = 4;

/// The idle state of a world's chunks.
#[derive(Debug, Default)]
pub(super) struct Idle {
    /// The last tick a job was in flight.
    last_busy: u64,
    /// The job buffers were freed since the last job.
    trimmed: bool,
    /// Chunks unloaded since the last compaction round started.
    pub(super) unloaded: usize,
    /// Chunks the running compaction round has still to copy.
    queue: Vec<ChunkPos>,
    /// Chunks below full whose dense blocks the running round has still to pack.
    pack: Vec<ChunkPos>,
}

impl Chunks {
    /// Whether a tick changes nothing here but the tick count: no chunk is in memory, no ticket
    /// asks for one, and no job, save round or change waits for a tick.
    pub fn at_rest(&self) -> bool {
        self.loaded() == 0
            && self.tickets.is_empty()
            && self.generation_tickets.is_empty()
            && self.simulation_tickets.is_empty()
            && self.unknown.is_empty()
            && self.level_changes.is_empty()
            && self.visibility.is_empty()
            && self.visibility_check.is_empty()
            && self.promoted.is_empty()
            && self.generated.is_empty()
            && self.light_changes.is_empty()
            && self.pregen_hold.is_none()
            && !self.requests_open
            && !self.save_round_running()
            && self.is_idle()
    }

    /// The tick of a world [`Self::at_rest`].
    pub fn rest_tick(&mut self) {
        self.tick += 1;
        self.trim_when_idle();
    }

    /// A plugin's `World.unloadChunk`: a chunk no ticket keeps (its level above [`MAX_LEVEL`]:
    /// no player near, not forced, no plugin ticket) unloads in two ticks instead of after the
    /// unload delay, so the game writes back what it holds in the tick before
    /// ([`Chunks::unloading_next_tick`]); without `save` its block changes since the last save
    /// are not saved. `false` while a ticket keeps it; `true` for a chunk that is not loaded.
    pub fn request_unload(&mut self, pos: ChunkPos, save: bool) -> bool {
        let at = self.tick + 2;
        let Some(holder) = self.holders.map_mut().get_mut(&pos) else {
            return self
                .system
                .as_mut()
                .and_then(|system| system.request_unload(pos, save, at))
                .unwrap_or(true);
        };
        if holder.level <= MAX_LEVEL {
            return false;
        }
        if !save && holder.saving != Saving::Never {
            holder.dirty = false;
        }
        holder.unload_at = Some(holder.unload_at.map_or(at, |due| due.min(at)));
        holder.unload_held = 0;
        self.unload_candidates.insert(pos);
        true
    }

    /// Keeps a full chunk in memory for at least `ticks` from now, also when nothing needs it any
    /// more ([`Chunks::request_unload`] ends that). The game is told of its unload as if it were
    /// not held; one that is accessible again before it left memory is in
    /// [`Chunks::take_reloaded`].
    pub fn hold_unload(&mut self, pos: ChunkPos, ticks: u64) {
        let until = self.tick + ticks;
        if let Some(holder) = self.holders.map_mut().get_mut(&pos) {
            holder.unload_held = holder.unload_held.max(until);
        }
    }

    /// The accessible chunks that no ticket keeps full any more since a player left them, before the
    /// ticket changes count ([`Chunks::tick`]): a ticket added now keeps them so.
    pub fn left_by_players(&self) -> Vec<ChunkPos> {
        let mut left = self.player_left.clone();
        left.retain(|&pos| self.level(pos) > FULL_LEVEL && self.is_accessible(pos));
        left.sort_unstable_by_key(|c| (c.x, c.z));
        left.dedup();
        left
    }

    /// The ticks the chunk runtime ran ([`Chunks::tick`]).
    pub fn ticks(&self) -> u64 {
        self.tick
    }

    /// Whether any of `ready` stays in memory although its unload is due; the unload of those
    /// counts as told from now on.
    pub(super) fn any_held(&mut self, ready: &[ChunkPos]) -> bool {
        let mut any = false;
        for pos in ready {
            if let Some(holder) = self.holders.map_mut().get_mut(pos)
                && holder.unload_held > self.tick
            {
                holder.unload_told = true;
                any = true;
            }
        }
        any
    }

    /// Whether a ticket keeps a chunk within `radius` of `pos` full (a view shaped like a circle
    /// counts as its square).
    pub fn is_near_loaded(&self, pos: ChunkPos, radius: i32) -> bool {
        self.tickets.values().any(|(at, level, shape, _)| {
            let full = match shape {
                TicketShape::Square if *level > FULL_LEVEL => return false,
                TicketShape::Square => i32::from(FULL_LEVEL - level),
                TicketShape::Area(area) => area.full_radius(),
            };
            at.x.abs_diff(pos.x).max(at.z.abs_diff(pos.z)) <= (full + radius).unsigned_abs()
        })
    }

    /// Moves the chunks to `out` that are accessible again although their unload was told: they
    /// never left memory, and the game tells their load.
    pub fn take_reloaded(&mut self, out: &mut Vec<ChunkPos>) {
        out.append(&mut self.reloaded);
    }

    /// Whether the store has the last state of a chunk: it is not in memory in any form and no
    /// save of it is still to be handed to the store.
    pub fn is_only_stored(&self, pos: ChunkPos) -> bool {
        self.holder_level(pos).is_none() && self.save.encoding(pos).is_none()
    }

    /// Frees the job buffers of the generator and the light engine once no job has been in
    /// flight for [`IDLE_TRIM_TICKS`], and again every such interval while none is: chunks
    /// unloaded meanwhile hand their dense section arrays back to the generator's pool.
    ///
    /// Then, if at least as many chunks unloaded since the last round as are loaded now (a
    /// player flew through new terrain and stopped), the loaded chunks are compacted
    /// ([`soulshale_chunk::chunk::Chunk::compact`]), a few per tick: their arrays were spread
    /// over allocator pages that the unloaded chunks shared, which stayed resident for them
    /// (after a fast flight about as much memory as the loaded chunks hold); the copies fill
    /// pages together and the old pages go back to the system.
    pub(super) fn trim_when_idle(&mut self) {
        if self.system.as_ref().is_some_and(|s| s.in_flight > 0) {
            self.idle.last_busy = self.tick;
            self.idle.trimmed = false;
            return;
        }
        let idle = self.tick - self.idle.last_busy;
        if idle < IDLE_TRIM_TICKS {
            return;
        }
        if !self.idle.trimmed || idle.is_multiple_of(IDLE_TRIM_TICKS) {
            if !self.idle.trimmed {
                self.idle.pack.extend(
                    self.holders
                        .iter()
                        .filter(|(_, holder)| {
                            matches!(&holder.chunk, Slot::Live(chunk) if chunk.chunk.is_dense())
                        })
                        .map(|(pos, _)| *pos),
                );
                if let Some(system) = &self.system {
                    system.dense(&mut self.idle.pack);
                }
            }
            self.idle.trimmed = true;
            self.slots.generator.trim_idle();
            self.slots.light.release_memory();
            if self.idle.queue.is_empty() && self.idle.unloaded >= self.loaded().max(1) {
                self.idle.unloaded = 0;
                self.idle.queue.extend(self.holders.keys().copied());
                if let Some(system) = &self.system {
                    self.idle.queue.extend(system.positions());
                }
            }
        }
        self.pack_some();
        self.compact_some();
    }

    /// Packs the dense blocks of the next [`PACK_PER_TICK`] chunks of the running round:
    /// chunks waiting below full for their neighbours (the edge of the generated area) keep
    /// a dense array per section (8 KiB) until generation goes on, which may be never. Packed,
    /// the next generation step runs on their paletted sections, as for chunks from storage.
    /// When the round ends, the arrays the chunks handed back to the generator's pool are freed.
    fn pack_some(&mut self) {
        if self.idle.pack.is_empty() {
            return;
        }
        let at = self.idle.pack.len().saturating_sub(PACK_PER_TICK);
        let batch: Vec<ChunkPos> = self.idle.pack.drain(at..).collect();
        for pos in batch {
            self.with_unshared(pos, |chunk| {
                chunk.chunk.pack_blocks();
            });
        }
        if self.idle.pack.is_empty() {
            self.slots.generator.trim_idle();
        }
    }

    /// Compacts the next [`COMPACT_PER_TICK`] chunks of the running round. Chunks a job or a
    /// snapshot holds are skipped; cold chunks keep their packed form.
    fn compact_some(&mut self) {
        if self.idle.queue.is_empty() {
            return;
        }
        let at = self.idle.queue.len().saturating_sub(COMPACT_PER_TICK);
        let batch: Vec<ChunkPos> = self.idle.queue.drain(at..).collect();
        for pos in batch {
            self.with_unshared(pos, |chunk| chunk.chunk.compact());
        }
    }

    /// Runs `f` on the chunk at `pos` if it is unpacked and nothing else holds it (no job,
    /// no snapshot).
    fn with_unshared(&mut self, pos: ChunkPos, f: impl FnOnce(&mut soulshale_chunk::ProtoChunk)) {
        if let Some(holder) = self.holders.map_mut().get_mut(&pos) {
            if let Slot::Live(chunk) = &mut holder.chunk
                && let Some(chunk) = Arc::get_mut(chunk)
            {
                f(chunk);
            }
        } else if let Some(system) = &mut self.system {
            system.with_unshared(pos, f);
        }
    }
}
