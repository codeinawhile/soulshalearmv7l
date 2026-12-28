//! Reading chunks out of a backup while the server runs, without restoring it.
//!
//! An [`OpenBackup`] knows where the backup keeps its region files. The first chunk read from a
//! region unpacks that file next to the backups, checked against the backup; a few stay unpacked
//! for the next chunks. An unpacked file has no name any more once it is open, so it is gone with
//! the opening, or with the process at the latest.
//!
//! The rotation leaves a backup alone while it is open ([`Readers`]). Its manifest stays, and with
//! it the objects it needs.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use sha2::{Digest, Sha256};
use soulshale_base::ChunkPos;
use soulshale_chunk::ProtoChunk;
use soulshale_chunk::slots::{ChunkCodec, RecordMeta, TooOldRecord, WorldInfo};
use soulshale_data::version::DATA_VERSION;
use soulshale_platform::fs::{self, File};
use zip::ZipArchive;
use zip::read::ZipFile;

use super::{Format, format_of, restore, store};
use crate::compression::{Compression, large_fits};
use crate::region::RegionFile;
use crate::service::OpenFile;
use crate::swr::{OLD_EXTENSION, SwrFile};
use crate::upgrade::Upgrades;
use crate::{AnvilCodec, OldChunks, OwnCodec, WorldFormat, chunk_nbt};

/// The largest region file that is unpacked. One with 1024 chunks of a megabyte each fits.
const MAX_REGION: u64 = 2 << 30;

/// The largest manifest that is read: millions of files.
const MAX_MANIFEST: u64 = 512 << 20;

/// The largest of the small files that describe an own-format world (its marker, its id tables).
const MAX_WORLD_FILE: u64 = 64 << 20;

/// Region files an opening keeps unpacked at most: the terrain and the entities of four regions
/// that meet in a corner.
const MAX_UNPACKED: usize = 8;

/// What the unpacked files of an opening take on the disk together, unless one alone is larger.
const MAX_UNPACKED_BYTES: u64 = 1 << 30;

/// Disk space that stays free: the server saves its worlds on the same disk as a rule.
const KEEP_FREE: u64 = 512 << 20;

/// What the folders of files being unpacked start and end with.
const SCRATCH: (&str, &str) = ("reading.", ".tmp");

fn invalid(what: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.into())
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Why a backup's world or chunk cannot be read.
#[derive(Debug)]
pub enum ReadError {
    /// The chunk is from before 1.20, and the world was asked for without upgrades of such chunks
    /// ([`OldChunks`]).
    OldChunksOff(io::Error),
    /// Too little free disk space to unpack a file of the backup.
    NoSpace(io::Error),
    /// Anything else: a damaged or missing file, a record that cannot be read or upgraded.
    Failed(io::Error),
}

impl From<io::Error> for ReadError {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => ReadError::NoSpace(e),
            _ => ReadError::Failed(e),
        }
    }
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (ReadError::OldChunksOff(e) | ReadError::NoSpace(e) | ReadError::Failed(e)) = self;
        e.fmt(f)
    }
}

impl std::error::Error for ReadError {}

/// The backups that are open, by file name and how often. The rotation deletes none of them.
#[derive(Debug, Default)]
pub struct Readers(Mutex<HashMap<String, usize>>);

impl Readers {
    fn hold(self: &Arc<Self>, backup: &Path) -> io::Result<Hold> {
        let name = file_name(backup)?;
        let count = &mut *lock(&self.0);
        let open = count.entry(name.clone()).or_default();
        *open = open.saturating_add(1);
        Ok(Hold {
            readers: Arc::clone(self),
            name,
        })
    }

    /// Deletes `backup` unless it is open; whether it is gone. Nobody can open it meanwhile.
    pub(super) fn delete_unread(&self, backup: &Path) -> io::Result<bool> {
        let name = file_name(backup)?;
        let open = lock(&self.0);
        if open.contains_key(&name) {
            return Ok(false);
        }
        fs::remove_file(backup).map(|()| true)
    }
}

fn file_name(path: &Path) -> io::Result<String> {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| invalid(format!("{}: no file name", path.display())))
}

/// Keeps a backup from the rotation until it is dropped.
#[derive(Debug)]
struct Hold {
    readers: Arc<Readers>,
    name: String,
}

impl Drop for Hold {
    fn drop(&mut self) {
        let mut open = lock(&self.readers.0);
        if let Some(count) = open.get_mut(&self.name) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                open.remove(&self.name);
            }
        }
    }
}

/// Where a file of the backup is.
#[derive(Clone, Debug)]
enum Packed {
    /// An object of the backup folder with this hash and size.
    Object(String, u64),
    /// An entry of the zip archive.
    Entry(usize),
}

/// The records of a chunk that can be read.
#[derive(Clone, Copy)]
enum Records {
    Terrain,
    Entities,
}

impl Records {
    fn folder(self) -> &'static str {
        match self {
            Records::Terrain => "region",
            Records::Entities => "entities",
        }
    }
}

/// A world of a backup: where its files are and how they are read.
pub struct StoredWorld {
    /// Its folder with `region/`, relative to the server folder.
    folder: String,
    /// Chunks from before 1.20 are upgraded.
    upgrades_old: bool,
    anvil: AnvilCodec,
    own: OwnCodec,
}

impl fmt::Debug for StoredWorld {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("StoredWorld").field(&self.folder).finish()
    }
}

/// An open backup. Several threads may use it, one after another.
pub struct OpenBackup {
    /// The backup folder.
    dir: PathBuf,
    /// The region files and what describes own-format worlds, by path below the server folder.
    files: HashMap<String, Packed>,
    state: Mutex<State>,
    /// Disk space unpacking leaves free ([`KEEP_FREE`]).
    pub(super) keep_free: u64,
    hold: Hold,
}

impl fmt::Debug for OpenBackup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("OpenBackup").field(&self.hold.name).finish()
    }
}

struct State {
    archive: Option<ZipArchive<File>>,
    /// The unpacked region files by path, the one used last at the end.
    unpacked: Vec<Unpacked>,
}

struct Unpacked {
    path: String,
    bytes: u64,
    file: OpenFile,
}

/// Whether reading chunks needs the file `path`.
fn needed(path: &str) -> bool {
    let Some((folder, name)) = path.rsplit_once('/') else {
        return false;
    };
    match folder.rsplit('/').next().unwrap_or(folder) {
        "region" | "entities" => super::is_region(name) || super::has_ext(name, "mcc"),
        "soulshale" | "vanillite" => name == "format" || name.starts_with("ids-"),
        _ => false,
    }
}

/// A relative path as the index has it, `/`-separated.
fn key(path: &Path) -> String {
    let parts: Vec<_> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect();
    parts.join("/")
}

impl OpenBackup {
    /// Opens the file `backup` of the backup folder. The rotation leaves it alone until the
    /// opening is dropped.
    pub fn open(backup: &Path, readers: &Arc<Readers>) -> io::Result<OpenBackup> {
        // Before the first look at the file: the rotation cannot take it in between.
        let hold = readers.hold(backup)?;
        let targets = restore::targets(backup, Path::new(""))?;
        let mut files = HashMap::new();
        let mut add = |path: &str, packed: Packed| {
            // A path that leads out of the server folder is refused here, as for a restore.
            let path = key(&restore::target(&targets, path)?);
            if needed(&path) {
                files.insert(path, packed);
            }
            io::Result::Ok(())
        };
        let archive = match format_of(&backup.to_string_lossy()) {
            Format::Incremental => {
                if fs::metadata(backup)?.len() > MAX_MANIFEST {
                    return Err(invalid("the list of files in the backup is too long"));
                }
                for file in store::read(backup)?.files {
                    add(&file.path, Packed::Object(file.hash, file.size))?;
                }
                None
            }
            Format::Zip => {
                let archive = ZipArchive::new(File::open(backup)?).map_err(io::Error::other)?;
                for (index, name) in archive.file_names().enumerate() {
                    let name = name.map_err(io::Error::other)?;
                    if !name.ends_with('/') {
                        add(&name, Packed::Entry(index))?;
                    }
                }
                Some(archive)
            }
        };
        Ok(OpenBackup {
            dir: backup.parent().unwrap_or(Path::new(".")).to_path_buf(),
            files,
            state: Mutex::new(State {
                archive,
                unpacked: Vec::new(),
            }),
            keep_free: KEEP_FREE,
            hold,
        })
    }

    /// The first of `folders` (relative to the server folder) with region files in the backup.
    fn world_folder(&self, folders: &[PathBuf]) -> Option<String> {
        let regions: HashSet<&str> = self
            .files
            .keys()
            .filter_map(|path| path.rsplit_once('/'))
            .filter_map(|(folder, _)| folder.rsplit_once('/'))
            .filter(|(_, kind)| matches!(*kind, "region" | "entities"))
            .map(|(world, _)| world)
            .collect();
        folders
            .iter()
            .map(|f| key(f))
            .find(|f| regions.contains(f.as_str()))
    }

    /// Whether [`Self::world`] finds a world in `folders`. Unpacks nothing.
    pub fn has_world(&self, folders: &[PathBuf]) -> bool {
        self.world_folder(folders).is_some()
    }

    /// The world `info` in the backup: the first of `folders` (relative to the server folder)
    /// with region files in it, `None` without one. `level` is the folder of the default world.
    /// The chunks are read for the height and the biomes of `info`.
    pub fn world(
        &self,
        info: &WorldInfo,
        folders: &[PathBuf],
        level: &Path,
        old_chunks: OldChunks,
    ) -> Result<Option<StoredWorld>, ReadError> {
        let Some(folder) = self.world_folder(folders) else {
            return Ok(None);
        };
        let upgrades = self.upgrades(&folder, &key(level))?;
        Ok(Some(StoredWorld {
            folder,
            upgrades_old: old_chunks.on(),
            anvil: AnvilCodec::new(info, Compression::None).with_old_chunks(old_chunks),
            own: OwnCodec::new(info, crate::own_codec::DEFAULT_LEVEL).with_upgrades(upgrades),
        }))
    }

    /// The id tables of older versions the records in `folder` may need. Those of a world of its
    /// own lie in its folder, those of the default world's dimensions in `level`.
    fn upgrades(&self, folder: &str, level: &str) -> io::Result<Arc<Upgrades>> {
        let mut worlds = vec![folder];
        while let Some((parent, _)) = worlds.last().and_then(|f| f.rsplit_once('/')) {
            worlds.push(parent);
        }
        worlds.push(level);
        // `vanillite/` is the name of the folder in the first versions.
        let marker = worlds
            .iter()
            .flat_map(|w| [format!("{w}/soulshale/"), format!("{w}/vanillite/")])
            .find(|dir| self.files.contains_key(&format!("{dir}format")));
        let Some(marker) = marker else {
            return Ok(Upgrades::none());
        };
        let scratch = Scratch::new(&self.dir)?;
        let own = scratch.0.join("soulshale");
        fs::create_dir_all(&own)?;
        let mut state = lock(&self.state);
        for (path, packed) in &self.files {
            if let Some(name) = path.strip_prefix(&marker) {
                self.unpack(&mut state, packed, MAX_WORLD_FILE, &own.join(name))?;
            }
        }
        drop(state);
        let newest = crate::format::older_data_versions(&scratch.0)?.pop();
        if let Some(newer) = newest.filter(|&v| v > DATA_VERSION) {
            return Err(invalid(format!(
                "the backup was made by a newer Minecraft version (data version {newer}, this \
                 server is {DATA_VERSION})"
            )));
        }
        Upgrades::load(&scratch.0)
    }

    /// The chunk at `pos` as the export to Anvil writes it: uncompressed named NBT of this
    /// version, whatever the backup holds. `None` for a chunk that is not in the backup; a
    /// damaged one is an error.
    pub fn chunk_nbt(
        &self,
        world: &StoredWorld,
        pos: ChunkPos,
    ) -> Result<Option<Vec<u8>>, ReadError> {
        let Some((format, meta, record)) = self.record(world, Records::Terrain, pos)? else {
            return Ok(None);
        };
        let chunk: ProtoChunk = match format {
            WorldFormat::Anvil => match world.anvil.decode(pos, &meta, &record) {
                // Without upgrades this is the only reason for which an old chunk is refused.
                Err(e) if !world.upgrades_old && TooOldRecord::of(&e).is_some() => {
                    return Err(ReadError::OldChunksOff(e));
                }
                read => read,
            },
            WorldFormat::Soulshale => world.own.decode(pos, &meta, &record),
        }?
        .value;
        Ok(Some(named(&world.anvil.nbt().write(&chunk)?)?))
    }

    /// The entities of the chunk at `pos`, like [`Self::chunk_nbt`]. `None` where none were saved.
    /// Old entities have no switch, so they are never [`ReadError::OldChunksOff`].
    pub fn entities_nbt(
        &self,
        world: &StoredWorld,
        pos: ChunkPos,
    ) -> Result<Option<Vec<u8>>, ReadError> {
        let Some((format, meta, record)) = self.record(world, Records::Entities, pos)? else {
            return Ok(None);
        };
        let entities = match format {
            WorldFormat::Anvil => world.anvil.decode_entities(pos, &meta, &record),
            WorldFormat::Soulshale => world.own.decode_entities(pos, &meta, &record),
        }?
        .value;
        Ok(Some(named(&chunk_nbt::write_entities(pos, &entities)?)?))
    }

    /// A record as its region file holds it.
    fn record(
        &self,
        world: &StoredWorld,
        records: Records,
        pos: ChunkPos,
    ) -> io::Result<Option<(WorldFormat, RecordMeta, Vec<u8>)>> {
        let folder = format!("{}/{}", world.folder, records.folder());
        let (x, z) = pos.region();
        let mut found = [
            (WorldFormat::Soulshale, "swr"),
            (WorldFormat::Soulshale, OLD_EXTENSION),
            (WorldFormat::Anvil, "mca"),
        ]
        .into_iter()
        .map(|(format, ext)| (format, format!("{folder}/r.{x}.{z}.{ext}")))
        .filter(|(_, path)| self.files.contains_key(path));
        let Some((format, path)) = found.next() else {
            return Ok(None);
        };
        if let Some((_, other)) = found.next() {
            // The server opens such a region neither: only its owner knows which one counts.
            return Err(invalid(format!(
                "the backup has this region twice, {path} and {other}"
            )));
        }
        let mut state = lock(&self.state);
        let at = |e: io::Error| io::Error::new(e.kind(), format!("{path}: {e}"));
        let external = match self.region(&mut state, format, &path).map_err(at)? {
            OpenFile::Own(file) => {
                let read = file.read_record(pos).map_err(at)?;
                return Ok(read.map(|(meta, record)| (format, meta, record)));
            }
            OpenFile::Anvil(file) => {
                let Some(compression) = file.external_compression(pos).map_err(at)? else {
                    let read = file.read_record(pos).map_err(at)?;
                    return Ok(read.map(|record| (format, RecordMeta::default(), record)));
                };
                compression
            }
        };
        // A chunk too large for its region file has one of its own.
        let path = format!("{folder}/c.{}.{}.mcc", pos.x, pos.z);
        let packed = self
            .files
            .get(&path)
            .ok_or_else(|| invalid(format!("{path} is missing in the backup")))?;
        let mut record = vec![external];
        large_fits(usize::try_from(state.size(packed)?).unwrap_or(usize::MAX))
            .and_then(|()| self.copy_out(&mut state, packed, crate::files::MAX_FILE, &mut record))
            .map_err(|e| io::Error::new(e.kind(), format!("{path}: {e}")))?;
        Ok(Some((format, RecordMeta::default(), record)))
    }

    /// The region file `path`, unpacked if it is not yet.
    fn region<'s>(
        &self,
        state: &'s mut State,
        format: WorldFormat,
        path: &str,
    ) -> io::Result<&'s OpenFile> {
        if let Some(index) = state.unpacked.iter().position(|u| u.path == path) {
            let used = state.unpacked.remove(index);
            state.unpacked.push(used);
        } else {
            let packed = self
                .files
                .get(path)
                .ok_or_else(|| invalid("not in the backup"))?;
            let scratch = Scratch::new(&self.dir)?;
            let file = scratch.0.join(path.rsplit('/').next().unwrap_or(path));
            let bytes = self.unpack(state, packed, MAX_REGION, &file)?;
            let open = match format {
                WorldFormat::Anvil => {
                    RegionFile::open_read_only(&file)?.map(|f| OpenFile::Anvil(Box::new(f)))
                }
                WorldFormat::Soulshale => SwrFile::open(&file, false)?.map(OpenFile::Own),
            };
            let mut open = open.ok_or_else(|| invalid("the unpacked file is gone"))?;
            open.keep_no_damaged();
            state.make_room(bytes);
            state.unpacked.push(Unpacked {
                path: path.to_owned(),
                bytes,
                file: open,
            });
        }
        let last = state.unpacked.last().map(|u| &u.file);
        last.ok_or_else(|| invalid("no unpacked file"))
    }

    /// Writes a file of the backup of at most `limit` bytes to `to`; its size.
    fn unpack(&self, state: &mut State, packed: &Packed, limit: u64, to: &Path) -> io::Result<u64> {
        let mut out = File::create(to)?;
        self.copy_out(state, packed, limit, &mut out)
    }

    /// Copies a file of the backup of at most `limit` bytes to `out` and checks it: an object
    /// against its hash, an entry against the archive's checksum. Its size.
    fn copy_out(
        &self,
        state: &mut State,
        packed: &Packed,
        limit: u64,
        out: &mut dyn Write,
    ) -> io::Result<u64> {
        let size = state.size(packed)?;
        self.fits(size, limit)?;
        match packed {
            Packed::Object(hash, _) => {
                let mut from = store::open_object(&self.dir, hash)?;
                if copy_exactly(&mut *from, out, size)? != *hash {
                    return Err(invalid("the file in the backup is damaged"));
                }
            }
            Packed::Entry(index) => {
                copy_exactly(&mut state.entry(*index)?, out, size)?;
            }
        }
        Ok(size)
    }

    /// Whether a file of `size` bytes may be unpacked.
    fn fits(&self, size: u64, limit: u64) -> io::Result<()> {
        if size > limit {
            return Err(invalid(format!("{size} bytes, more than {limit}")));
        }
        if fs::free_space(&self.dir).is_some_and(|free| free < size.saturating_add(self.keep_free))
        {
            return Err(io::Error::new(
                io::ErrorKind::StorageFull,
                "too little free disk space to read the backup",
            ));
        }
        Ok(())
    }
}

impl State {
    fn entry(&mut self, index: usize) -> io::Result<ZipFile<'_, File>> {
        let archive = self.archive.as_mut().ok_or_else(|| invalid("no archive"))?;
        archive.by_index(index).map_err(io::Error::other)
    }

    /// The unpacked size of a file of the backup, as the backup states it.
    fn size(&mut self, packed: &Packed) -> io::Result<u64> {
        match packed {
            Packed::Object(_, size) => Ok(*size),
            Packed::Entry(index) => Ok(self.entry(*index)?.size()),
        }
    }

    /// Closes the files not used for the longest time until one of `bytes` fits.
    fn make_room(&mut self, bytes: u64) {
        let held = |files: &[Unpacked]| {
            files
                .iter()
                .fold(bytes, |sum, u| sum.saturating_add(u.bytes))
        };
        while !self.unpacked.is_empty()
            && (self.unpacked.len() >= MAX_UNPACKED || held(&self.unpacked) > MAX_UNPACKED_BYTES)
        {
            self.unpacked.remove(0);
        }
    }
}

/// Copies `from`, which must have exactly `size` bytes; the SHA-256 (hex) of them.
fn copy_exactly(from: &mut dyn Read, out: &mut dyn Write, size: u64) -> io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 128 * 1024];
    let mut left = size;
    loop {
        // Read to the end also when nothing should be left: only then a checksum is compared.
        let n = match from.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        left = left
            .checked_sub(n as u64)
            .ok_or_else(|| invalid("larger than the backup states"))?;
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n])?;
    }
    if left > 0 {
        return Err(invalid("shorter than the backup states"));
    }
    Ok(store::hex(&hasher.finalize()))
}

fn named(root: &soulshale_nbt::Compound) -> io::Result<Vec<u8>> {
    let mut nbt = Vec::with_capacity(16 * 1024);
    soulshale_nbt::write::write_named("", root, &mut nbt)
        .map_err(|e| invalid(format!("NBT: {e:?}")))?;
    Ok(nbt)
}

/// A folder in the backup folder for files being unpacked, deleted when it is dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(dir: &Path) -> io::Result<Scratch> {
        static LAST: AtomicU64 = AtomicU64::new(0);
        let number = LAST.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!(
            "{}{}-{number}{}",
            SCRATCH.0,
            soulshale_platform::process::id(),
            SCRATCH.1
        ));
        fs::create_dir_all(&path)?;
        Ok(Scratch(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_dir_all(&self.0) {
            log::warn!("Cannot delete {}: {e}", self.0.display());
        }
    }
}

/// Deletes what a server that was killed while it read a backup left in the backup folder `dir`.
pub fn clear_unpacked(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(SCRATCH.0) && name.ends_with(SCRATCH.1) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}
