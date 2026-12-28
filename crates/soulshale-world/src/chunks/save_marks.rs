//! Save marks ([`Chunks::save_mark`]): whether a chunk is on the disk as it was at one moment or
//! later. A chunk something changes in every tick is never on the disk as it is now
//! ([`Chunks::on_disk`]), but each of its saves has everything from before it.

use std::hash::{BuildHasher, RandomState};
use std::sync::atomic::{AtomicBool, Ordering};

use soulshale_base::ChunkPos;
use soulshale_base::hash::{FxHashMap, FxHashSet};
use soulshale_chunk::slots::{ChunkStore, Token};

use super::{Chunks, Saving};

/// The moments saves are measured by. The game keeps entities and block entities outside the
/// chunks and writes them back before a save; a chunk captured after the `n`th time has
/// everything from before it, that is its moment. A mark stands for the next one.
pub(super) struct SaveMarks {
    /// The upper half of this world's marks, another one after each load: marks from before it
    /// (which a plugin may have kept in a file) and of other worlds are unknown.
    world: u32,
    /// The last moment.
    now: u32,
    /// Somebody took a mark. Until then nothing is noted.
    taken: AtomicBool,
    /// The chunks whose entities were not all written back at the last moment.
    incomplete: FxHashSet<ChunkPos>,
    /// The saves of the loaded chunks since.
    saves: FxHashMap<ChunkPos, Saves>,
}

/// The saves of a chunk.
#[derive(Debug, Default)]
struct Saves {
    /// The disk has the chunk as of this moment or later.
    on_disk: u32,
    /// Saves handed to the store and not known to be on the disk, by batch: the oldest, and the
    /// newest. Those between them are not kept, so a store that writes nothing costs no memory.
    waiting: [Option<(Token, u32)>; 2],
}

impl Saves {
    /// The newest moment on the disk while the store still owes the chunk its batches from
    /// `unsaved` on ([`ChunkStore::unsaved_since`]).
    fn reached(&self, unsaved: Option<Token>) -> u32 {
        self.waiting
            .iter()
            .flatten()
            .filter(|(batch, _)| unsaved.is_none_or(|unsaved| *batch < unsaved))
            .fold(self.on_disk, |reached, &(_, moment)| reached.max(moment))
    }

    /// Notes a save, newer than all before.
    fn push(&mut self, save: (Token, u32), unsaved: impl FnOnce() -> Option<Token>) {
        if self.waiting[1].is_some() {
            let unsaved = unsaved();
            self.on_disk = self.reached(unsaved);
            let waits = |(batch, _): &(Token, u32)| unsaved.is_some_and(|since| *batch >= since);
            let [first, second] = self.waiting.map(|save| save.filter(waits));
            self.waiting = [first.or(second), None];
        }
        let free = usize::from(self.waiting[0].is_some());
        self.waiting[free] = Some(save);
    }
}

impl SaveMarks {
    pub(super) fn new() -> Self {
        let bytes = RandomState::new().hash_one(0_u8).to_le_bytes();
        SaveMarks {
            world: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            now: 0,
            taken: AtomicBool::new(false),
            incomplete: FxHashSet::default(),
            saves: FxHashMap::default(),
        }
    }

    /// The moment a chunk captured now stands for; 0 for none.
    pub(super) fn moment(&self, pos: ChunkPos) -> u32 {
        if self.taken.load(Ordering::Relaxed) && !self.incomplete.contains(&pos) {
            self.now
        } else {
            0
        }
    }

    /// The moment `mark` waits for; `None` for a mark this world did not give.
    fn wanted(&self, mark: u64) -> Option<u32> {
        let moment = u32::try_from(mark & u64::from(u32::MAX)).ok()?;
        let known = mark >> 32 == u64::from(self.world) && moment.checked_sub(1)? <= self.now;
        known.then_some(moment)
    }

    /// The chunk unloaded: its last save counts, which [`Chunks::on_disk`] follows.
    pub(super) fn forget(&mut self, pos: ChunkPos) {
        self.saves.remove(&pos);
    }

    /// Everything captured of a loaded chunk up to `moment` was submitted, in batches up to
    /// `batch`.
    pub(super) fn submitted(
        &mut self,
        pos: ChunkPos,
        batch: Token,
        moment: u32,
        store: &dyn ChunkStore,
    ) {
        self.saves
            .entry(pos)
            .or_default()
            .push((batch, moment), || store.unsaved_since(pos));
    }
}

impl Chunks {
    /// A mark of this moment for [`Chunks::on_disk_since`]. It ends when the world unloads.
    pub fn save_mark(&self) -> u64 {
        self.marks.taken.store(true, Ordering::Relaxed);
        u64::from(self.marks.world) << 32 | u64::from(self.marks.now.saturating_add(1))
    }

    /// Whether `mark` is one of this world's ([`Chunks::save_mark`]).
    pub fn knows_mark(&self, mark: u64) -> bool {
        self.marks.wanted(mark).is_some()
    }

    /// Whether a mark was ever taken: then [`Chunks::written_back`] wants to know what was left.
    pub fn marks_taken(&self) -> bool {
        self.marks.taken.load(Ordering::Relaxed)
    }

    /// The game wrote its entities, block entities and POI back into the full chunks, but not
    /// all of `incomplete`: a save of any other one captured from now on has everything from
    /// before.
    pub fn written_back(&mut self, incomplete: FxHashSet<ChunkPos>) {
        self.marks.now = self.marks.now.saturating_add(1);
        self.marks.incomplete = incomplete;
    }

    /// Whether a save of the loaded chunk is on the disk that was captured after `mark` with
    /// everything from before it. `false` also for an unknown mark, and for a chunk left out of
    /// the saves. Changes after the mark do not matter; for a chunk without any see
    /// [`Chunks::on_disk`]. Never waits.
    pub fn on_disk_since(&self, mark: u64, pos: ChunkPos) -> bool {
        let Some(wanted) = self.marks.wanted(mark) else {
            return false;
        };
        let saved = self
            .holders
            .get(&pos)
            .is_some_and(|h| h.saving != Saving::Never);
        saved
            && self.marks.saves.get(&pos).is_some_and(|saves| {
                saves.on_disk >= wanted
                    || saves.reached(self.slots.store.unsaved_since(pos)) >= wanted
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A store that is behind keeps the oldest and the newest save, never more.
    #[test]
    fn saves_wait_for_the_store_in_bounded_memory() {
        let mut saves = Saves::default();
        let stuck = Some(Token(3));
        for n in 3..10 {
            saves.push((Token(u64::from(n)), n), || stuck);
            assert_eq!(saves.reached(stuck), 0);
        }
        assert_eq!(saves.waiting, [Some((Token(3), 3)), Some((Token(9), 9))]);
        assert_eq!(saves.reached(Some(Token(4))), 3);
        saves.push((Token(10), 10), || Some(Token(10)));
        assert_eq!((saves.on_disk, saves.reached(Some(Token(10)))), (9, 9));
        assert_eq!(saves.reached(None), 10);
    }

    #[test]
    fn only_marks_of_the_world_are_known() {
        let marks = SaveMarks {
            now: 4,
            ..SaveMarks::new()
        };
        let mark = |world: u32, moment: u32| u64::from(world) << 32 | u64::from(moment);
        let known = |mark| marks.wanted(mark);
        assert_eq!(known(mark(marks.world, 5)), Some(5));
        assert_eq!(known(mark(marks.world, 6)), None);
        assert_eq!(known(mark(marks.world, 0)), None);
        assert_eq!(known(mark(marks.world ^ 1, 5)), None);
    }
}
