//! The world heights the stored chunks of a dimension need.
//!
//! An Anvil chunk loads with any height, but its sections outside of it are dropped, as in
//! Vanilla; a chunk of the own format loads only with the height it was stored with. Before a
//! dimension gets another height, [`HeightCheck`] tells whether its chunks survive that.

use soulshale_platform::fs;
use soulshale_platform::time::UNIX_EPOCH;
use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use soulshale_data::names::block;
use soulshale_nbt::{Compound, Tag};

use crate::compression::{Compression, record_budget, zstd_decompress};
use crate::format::{WorldFormat, region_files};
use crate::region::RegionFile;
use crate::service::OpenFile;

/// The build limits of a dimension type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Bounds {
    pub min_y: i32,
    pub height: u32,
}

impl Bounds {
    /// Its sections, the last one exclusive.
    fn sections(self) -> (i64, i64) {
        let min = i64::from(self.min_y).div_euclid(16);
        (min, min.saturating_add(i64::from(self.height / 16)))
    }
}

/// What the stored chunks of a dimension need.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoredHeights {
    /// The lowest and highest section of Anvil chunks with a block other than air.
    blocks: Option<(i64, i64)>,
    /// The first section and the number of sections of own-format chunks.
    own: BTreeSet<(i32, u16)>,
}

impl StoredHeights {
    /// Reads every chunk of the dimension folder `dir` (nothing is written). Damaged chunks are
    /// left out: they do not load with any height. A file that cannot be read now is an error,
    /// it may load later.
    pub fn read(dir: &Path) -> io::Result<StoredHeights> {
        let folder = dir.join("region");
        let mut files = Vec::new();
        for format in [WorldFormat::Anvil, WorldFormat::Soulshale] {
            let found = region_files(&folder, format)?;
            files.extend(found.into_iter().map(|(path, at)| (format, path, at)));
        }
        let threads = soulshale_platform::thread::cores()
            .map_or(1, usize::from)
            .min(files.len());
        let next = AtomicUsize::new(0);
        let all = Mutex::new(Ok(StoredHeights::default()));
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    let mut heights = Ok(StoredHeights::default());
                    while let Ok(read) = &mut heights
                        && let Some((format, path, at)) =
                            files.get(next.fetch_add(1, Ordering::Relaxed))
                    {
                        match read.add_file(*format, path, *at) {
                            Err(e) if is_damage(&e) => log::warn!("{}: {e}", path.display()),
                            Err(e) => {
                                let e = format!("{}: {e}", path.display());
                                heights = Err(io::Error::other(e));
                            }
                            Ok(()) => {}
                        }
                    }
                    let mut all = all.lock().unwrap_or_else(PoisonError::into_inner);
                    match (&mut *all, heights) {
                        (Ok(all), Ok(heights)) => all.merge(heights),
                        (Ok(_), Err(e)) => *all = Err(e),
                        (Err(_), _) => {}
                    }
                });
            }
        });
        all.into_inner().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether every chunk loads whole with these build limits.
    pub fn fit(&self, bounds: Bounds) -> bool {
        let (min, end) = bounds.sections();
        self.blocks
            .is_none_or(|(low, high)| low >= min && high < end)
            && self.own.iter().all(|&(first, count)| {
                i64::from(first) == min && u32::from(count) == bounds.height / 16
            })
    }

    fn merge(&mut self, other: StoredHeights) {
        for y in other.blocks.into_iter().flat_map(|(a, b)| [a, b]) {
            self.add_section(y);
        }
        self.own.extend(other.own);
    }

    fn add_section(&mut self, y: i64) {
        let (low, high) = self.blocks.unwrap_or((y, y));
        self.blocks = Some((low.min(y), high.max(y)));
    }

    fn add_file(&mut self, format: WorldFormat, path: &Path, at: (i32, i32)) -> io::Result<()> {
        let file = match format {
            WorldFormat::Anvil => {
                RegionFile::open_read_only(path)?.map(|f| OpenFile::Anvil(Box::new(f)))
            }
            WorldFormat::Soulshale => OpenFile::open(format, path, false)?,
        };
        let Some(file) = file else {
            return Ok(());
        };
        let slots: Vec<usize> = (0..1024).collect();
        let mut records = Vec::new();
        // A row at a time: the records of a whole region can take tens of megabytes.
        for row in slots.chunks(32) {
            records.clear();
            file.read_many(at, row, &[], &mut records);
            for record in records.drain(..) {
                let record = match record.record {
                    Ok(Some(record)) => record,
                    Ok(None) => continue,
                    // The file of an oversized chunk is missing.
                    Err(e) if is_damage(&e) || e.kind() == io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(e),
                };
                match format {
                    WorldFormat::Anvil => {
                        if let Some(chunk) = anvil_chunk(&record) {
                            self.add_anvil(&chunk);
                        }
                    }
                    WorldFormat::Soulshale => self.own.extend(
                        zstd_decompress(&record)
                            .ok()
                            .and_then(|raw| crate::own_codec::stored_sections(&raw)),
                    ),
                }
            }
        }
        Ok(())
    }

    fn add_anvil(&mut self, chunk: &Compound) {
        // Before 1.18 a chunk is in `Level`.
        let sections = chunk.get("sections").or_else(|| {
            let level = chunk.get("Level")?.as_compound()?;
            level.get("Sections")
        });
        let Some(Tag::List(sections)) = sections else {
            return;
        };
        for section in sections.0.iter().filter_map(Tag::as_compound) {
            if let Some(y) = section.get("Y").and_then(Tag::as_i64)
                && has_blocks(section)
            {
                self.add_section(y);
            }
        }
    }
}

fn anvil_chunk(record: &[u8]) -> Option<Compound> {
    let (&id, data) = record.split_first()?;
    let nbt = Compression::from_id(id)?.decompress(data).ok()?;
    let mut budget = record_budget(&nbt).ok()?;
    soulshale_nbt::read::read_named(&mut nbt.as_slice(), &mut budget).ok()
}

/// Whether an error comes from the contents of a file, not from reading it.
fn is_damage(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof | io::ErrorKind::Unsupported
    )
}

/// Whether a section has a block other than air.
fn has_blocks(section: &Compound) -> bool {
    let palette = section
        .get("block_states")
        .and_then(Tag::as_compound)
        .and_then(|states| states.get("palette"))
        .or_else(|| section.get("Palette"));
    let Some(Tag::List(palette)) = palette else {
        // The block ids of versions before 1.13.
        return section.get("Blocks").is_some();
    };
    palette.0.iter().any(|state| {
        let name = match state {
            // As the codec reads them: the name alone in a mixed list, `Name` before 26.2.
            Tag::Compound(state) => ["id", "", "Name"]
                .into_iter()
                .find_map(|key| state.get(key)?.as_str()),
            other => other.as_str(),
        };
        !matches!(name, Some(block::AIR | block::CAVE_AIR | block::VOID_AIR))
    })
}

/// The file in a dimension folder with the result of its last [`HeightCheck`].
fn note_path(dir: &Path) -> PathBuf {
    dir.join("data").join("soulshale-checked-height.txt")
}

/// The names, sizes and modification times of a dimension's chunk files, as one number; `None`
/// without any. Another server, a crash, a copy and a restored file all change it.
fn files_state(dir: &Path) -> io::Result<Option<u64>> {
    let entries = match fs::read_dir(dir.join("region")) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry?;
        let metadata = fs::metadata(entry.path())?;
        let modified = metadata
            .modified()?
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        files.push((entry.file_name(), metadata.len(), modified));
    }
    if files.is_empty() {
        return Ok(None);
    }
    files.sort();
    let mut bytes = Vec::new();
    for (name, len, modified) in files {
        let name = name.as_encoded_bytes();
        bytes.extend_from_slice(&(name.len() as u64).to_le_bytes());
        bytes.extend_from_slice(name);
        bytes.extend_from_slice(&len.to_le_bytes());
        bytes.extend_from_slice(&modified.to_le_bytes());
    }
    Ok(Some(twox_hash::XxHash3_64::oneshot(&bytes)))
}

/// Which build limits the stored chunks of a dimension fit.
///
/// A note in the dimension folder keeps the result, so that the next start need not read every
/// chunk. It holds only for the chunk files as they were then: a clean stop, after which every
/// chunk was written with the limits in use, renews it ([`HeightCheck::renew`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeightCheck {
    candidates: Vec<Bounds>,
    used: Bounds,
}

impl HeightCheck {
    /// The first of `candidates` with which every chunk in `dir` loads whole; `None` if some
    /// chunks lose blocks with each of them.
    pub fn run(dir: &Path, candidates: &[Bounds]) -> io::Result<Option<HeightCheck>> {
        let state = files_state(dir)?;
        let result = |used: Bounds| HeightCheck {
            candidates: candidates.to_vec(),
            used,
        };
        let Some(state) = state else {
            return Ok(candidates.first().map(|&used| result(used)));
        };
        if let Ok(note) = fs::read_to_string(note_path(dir))
            && let Some(known) = candidates
                .iter()
                .map(|&used| result(used))
                .find(|check| check.note(state) == note)
        {
            return Ok(Some(known));
        }
        log::info!("Checking the height of the chunks in {}", dir.display());
        let stored = StoredHeights::read(dir)?;
        let Some(&used) = candidates.iter().find(|&&bounds| stored.fit(bounds)) else {
            return Ok(None);
        };
        let check = result(used);
        check.write(dir, state);
        Ok(Some(check))
    }

    /// The build limits to use.
    pub fn used(&self) -> Bounds {
        self.used
    }

    /// Renews the note after the last save of a dimension that ran with [`HeightCheck::used`].
    pub fn renew(&self, dir: &Path) {
        match files_state(dir) {
            Ok(Some(state)) => self.write(dir, state),
            Ok(None) => {}
            Err(e) => log::warn!("{}: {e}", dir.display()),
        }
    }

    fn note(&self, state: u64) -> String {
        let bounds: Vec<String> = std::iter::once(&self.used)
            .chain(&self.candidates)
            .map(|bounds| format!("{} {}", bounds.min_y, bounds.height))
            .collect();
        format!("{} / {state:016x}\n", bounds.join(" / "))
    }

    /// Without the note the next start only reads the chunks again.
    fn write(&self, dir: &Path, state: u64) {
        let path = note_path(dir);
        if let Err(e) = crate::files::write_atomic(&path, self.note(state).as_bytes(), false) {
            log::warn!("{}: {e}", path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk_nbt::tests::{codec, golden};
    use soulshale_chunk::slots::ChunkCodec;

    #[test]
    fn own_format_chunks_fit_only_their_own_height() {
        let dir = std::env::temp_dir().join(format!("soulshale-heights-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("region")).unwrap();
        let chunks = golden();
        let anvil = codec(&chunks);
        let (pos, _, root) = &chunks[0];
        let chunk = anvil.read(*pos, root).unwrap();
        let info = anvil.info();
        let (meta, record) = crate::OwnCodec::new(info, 3).encode(&chunk).unwrap();
        let (x, z) = pos.region();
        let path = dir.join(format!("region/r.{x}.{z}.swr"));
        let mut file = OpenFile::open(WorldFormat::Soulshale, &path, true)
            .unwrap()
            .unwrap();
        file.write(*pos, meta, &record).unwrap();
        let OpenFile::Own(mut file) = file else {
            unreachable!("an own-format file")
        };
        file.flush(true).unwrap();
        let stored = StoredHeights::read(&dir).unwrap();
        let (min_y, height) = (info.min_y, info.height);
        assert!(stored.fit(Bounds { min_y, height }));
        let taller = height + 16;
        assert!(!stored.fit(Bounds {
            min_y,
            height: taller
        }));
        // The same with the old name, which a world has until it opens.
        fs::rename(&path, path.with_extension("vwr")).unwrap();
        assert_eq!(StoredHeights::read(&dir).unwrap(), stored);
        fs::remove_dir_all(dir).unwrap();
    }
}
