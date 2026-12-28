//! Shared by the dimension's file owner and decoder. Once a stream is
//! unreadable, even raw operations (including trim) must respect the lock.

use soulshale_base::{
    ChunkPos,
    hash::{FxHashMap, FxHashSet},
};
use std::{
    io,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Default, Debug)]
pub(crate) struct Blocked {
    any: AtomicBool,
    chunks: Mutex<FxHashMap<ChunkPos, String>>,
    regions: Mutex<FxHashMap<(i32, i32), String>>,
    /// Chunks with changes that were not written over their unreadable records.
    unsaved: Mutex<FxHashSet<ChunkPos>>,
}

impl Blocked {
    pub(crate) fn chunk(&self, pos: ChunkPos, error: &io::Error) {
        super::lock(&self.chunks)
            .entry(pos)
            .or_insert_with(|| error.to_string());
        self.any.store(true, Ordering::Release);
    }

    pub(super) fn region(&self, region: (i32, i32), error: &io::Error) {
        super::lock(&self.regions)
            .entry(region)
            .or_insert_with(|| error.to_string());
        self.any.store(true, Ordering::Release);
    }

    /// A change of the chunk is not stored, so that its unreadable record or file stays as it
    /// is. Returns how many chunks that concerns, if this one is new.
    pub(super) fn refuse(&self, pos: ChunkPos) -> Option<usize> {
        let mut unsaved = super::lock(&self.unsaved);
        unsaved.insert(pos).then_some(unsaved.len())
    }

    /// Whether a change of the chunk was not stored ([`Self::refuse`]).
    pub(super) fn refused(&self, pos: ChunkPos) -> bool {
        super::lock(&self.unsaved).contains(&pos)
    }

    pub(super) fn check(&self, pos: ChunkPos) -> io::Result<()> {
        if self.any.load(Ordering::Acquire) {
            if let Some(reason) = super::lock(&self.regions).get(&pos.region()) {
                return Err(io::Error::new(io::ErrorKind::InvalidData, reason.clone()));
            }
            if let Some(reason) = super::lock(&self.chunks).get(&pos) {
                return Err(io::Error::new(io::ErrorKind::InvalidData, reason.clone()));
            }
        }
        Ok(())
    }
}

pub(crate) fn retry<T>(mut read: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    for _ in 0..2 {
        match read() {
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::Interrupted
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::WouldBlock
                ) => {}
            result => return result,
        }
    }
    read()
}

pub(super) fn permanent(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::InvalidData | io::ErrorKind::Unsupported | io::ErrorKind::UnexpectedEof
    )
}

use super::{FileKey, OpenFile, StoreInner, WriteJob};
use crate::WorldFormat;
use crate::region::{RegionFile, gate, slot};
use soulshale_chunk::store::Stream;
use soulshale_platform::fs;

fn invalid(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

impl StoreInner {
    /// Fails if a terrain file has lost its header while the region still has entities: chunks
    /// generated into it would overwrite what is left of the others.
    pub(super) fn check_header(&self, fk: FileKey, file: &OpenFile) -> io::Result<()> {
        let OpenFile::Anvil(terrain) = file else {
            return Ok(());
        };
        if fk.0 != Stream::Chunk || !terrain.headless()? {
            return Ok(());
        }
        let _gate = gate(terrain.name());
        let entities = RegionFile::open_read_only(&self.path((Stream::Entities, fk.1, fk.2)))?;
        if entities.is_some_and(|file| file.holds_any()) {
            return Err(invalid(format!(
                "{}: no chunk in its header, but the region has stored entities. If the terrain \
                 is meant to be generated again, delete this file",
                terrain.name()
            )));
        }
        Ok(())
    }

    /// Whether terrain that read as missing is really absent ([`ChunkStore::confirm_missing`]).
    ///
    /// [`ChunkStore::confirm_missing`]: soulshale_chunk::store::ChunkStore::confirm_missing
    pub(super) fn confirm_missing(&self, pos: ChunkPos) -> io::Result<()> {
        self.check(pos)?;
        let result = retry(|| self.find_lost_terrain(pos));
        if let Err(e) = &result
            && permanent(e)
        {
            self.blocked.chunk(pos, e);
        }
        result
    }

    /// Fails if there is terrain of the chunk that can still be saved. An entry that was cleared
    /// is a deleted chunk, as in Vanilla. What the store deleted may still be on disk, so its
    /// queue and its open file are asked first. The own format needs no look into its file: its
    /// index is checksummed, so an entry without a record is none.
    fn find_lost_terrain(&self, pos: ChunkPos) -> io::Result<()> {
        let (x, z) = pos.region();
        let fk = (Stream::Chunk, x, z);
        // Of the open file: whether it has the chunk, and an external file it no longer needs.
        let open = {
            let shard = self.shard(fk);
            let mut state = super::lock(&shard.state);
            while state.files.get(&fk).is_some_and(|file| file.busy) {
                state = shard
                    .idle
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            let file = state.files.get(&fk);
            if let Some(write) = file.and_then(|file| file.writes.get(&slot(pos)))
                && write.record.is_none()
            {
                return Ok(());
            }
            match file.and_then(|file| file.region.as_ref()) {
                Some(OpenFile::Anvil(region)) => {
                    Some((region.contains(pos), region.external_is_stale(pos)))
                }
                _ => None,
            }
        };
        let path = self.path(fk);
        let folder = path.parent().unwrap_or(&path);
        for link in [folder, &path] {
            match fs::symlink_metadata(link) {
                Ok(meta) if meta.is_symlink() && !link.try_exists()? => {
                    return Err(invalid(format!("{} points to nothing", link.display())));
                }
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        let format = self.format_for(fk);
        let other = match format {
            WorldFormat::Anvil => WorldFormat::Soulshale,
            WorldFormat::Soulshale => WorldFormat::Anvil,
        };
        for (left, known) in [
            (path.with_extension(other.extension()), false),
            (
                folder.join(format!("c.{}.{}.mcc", pos.x, pos.z)),
                open.is_some_and(|(_, stale)| stale),
            ),
        ] {
            if !known && left.try_exists()? {
                return Err(invalid(format!(
                    "{} has terrain that the region file does not know",
                    left.display()
                )));
            }
        }
        if format == WorldFormat::Anvil {
            let stored = if let Some((stored, _)) = open {
                stored
            } else {
                // The header may be written right now.
                let _gate = path.file_name().and_then(|name| name.to_str()).map(gate);
                RegionFile::open_read_only(&path)?.is_some_and(|file| file.contains(pos))
            };
            if stored {
                return Err(invalid(format!(
                    "the terrain is stored in {}",
                    path.display()
                )));
            }
        }
        Ok(())
    }

    pub(super) fn write_batch(
        &self,
        region: &mut Option<OpenFile>,
        open_error: Option<&io::Error>,
        writes: Vec<WriteJob>,
        pos_of: impl Fn(usize) -> ChunkPos,
        error: impl Fn(&io::Error) -> io::Error,
    ) -> Vec<(usize, u64, io::Result<()>)> {
        let mut written: Vec<(usize, u64, io::Result<()>)> = Vec::with_capacity(writes.len());
        for (slot, seq, record) in writes {
            if let Err(e) = self.check(pos_of(slot)) {
                written.push((slot, seq, Err(e)));
                continue;
            }
            let result = match (&mut *region, &record, open_error) {
                (_, _, Some(e)) => Err(error(e)),
                (Some(region), Some((meta, record)), None) => {
                    region.write(pos_of(slot), *meta, record)
                }
                (Some(region), None, None) => region.delete(pos_of(slot)),
                (None, _, None) => Ok(()),
            };
            written.push((slot, seq, result));
        }
        written
    }
}
