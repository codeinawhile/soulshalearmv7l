//! The backups plugins have open to read chunks out of them (`soulshale.backups`,
//! [`BackupPorts`]). Reading is [`soulshale_storage::backup::OpenBackup`]'s; here is whose they
//! are and when they end: with the plugin, or after a while without a call. The tick only asks
//! whether one is due; files are closed on a thread of their own.

use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use soulshale_abi::backups::{backup_format, backup_limits};
use soulshale_abi::status;
use soulshale_base::ChunkPos;
use soulshale_base::hash::FxHashMap;
use soulshale_data::names::worldgen::chunk_generator;
use soulshale_platform::time::{Duration, Instant};
use soulshale_plugin_bridge::{BackupPorts, ChunkPart, StoredBackup};
use soulshale_plugin_host::api::{Error, Result, may_use_handle};
use soulshale_storage::backup::{self, Format, OpenBackup, ReadError, Readers, StoredWorld};
use soulshale_storage::{OldChunks, WorldLayout, dimension_dir};

use super::lock;
use crate::frame::Frame;
use crate::server::VANILLA_DIMENSIONS;
use crate::world::WorldId;

/// The open backups of all plugins.
#[derive(Default)]
pub(crate) struct OpenBackups {
    /// What the rotation leaves alone.
    pub(crate) readers: Arc<Readers>,
    /// `storage.upgrade-old-worlds`: chunks from before 1.20 are brought to the current version.
    upgrade_old: AtomicBool,
    open: Mutex<Open>,
    /// How many are open, for the tick.
    count: AtomicUsize,
}

#[derive(Default)]
struct Open {
    last: u64,
    backups: FxHashMap<u64, Entry>,
}

struct Entry {
    owner: Option<u32>,
    used: Instant,
    /// A running call holds it too.
    opening: Arc<Opening>,
}

struct Opening {
    backup: OpenBackup,
    /// The worlds read so far, by dimension.
    worlds: Mutex<FxHashMap<String, CachedWorld>>,
}

struct CachedWorld {
    /// The folder as the loaded world recorded it: another one, even of the same path, is a world
    /// that was loaded later and can have another height or generator.
    dir: Arc<PathBuf>,
    stored: Arc<StoredWorld>,
}

/// A loaded world a backup is asked for.
struct LoadedWorld {
    id: WorldId,
    dir: Arc<PathBuf>,
    /// The folder of the default world.
    level: String,
    /// Where a backup can have it.
    folders: Vec<PathBuf>,
}

fn not_open() -> Error {
    Error::not_found("the backup is not open (any more)")
}

fn io_error(e: &io::Error) -> Error {
    match e.kind() {
        io::ErrorKind::NotFound => Error::not_found(e.to_string()),
        _ => Error::new(status::ERROR, e.to_string()),
    }
}

/// The status of a failed read. A file the backup lists and does not have is damage, so no
/// [`io::ErrorKind`] becomes `NOT_FOUND` here.
pub(crate) fn read_error(e: &ReadError) -> Error {
    let code = match e {
        ReadError::OldChunksOff(_) => status::UNSUPPORTED,
        ReadError::NoSpace(_) => status::LIMIT,
        ReadError::Failed(_) => status::ERROR,
    };
    Error::new(code, e.to_string())
}

/// Closes files the last holder let go of, which can take a while for large ones.
fn close(openings: Vec<Arc<Opening>>) {
    let work = move || drop(openings);
    if let Err(e) = soulshale_platform::thread::named("Backup close".to_owned()).spawn(work) {
        log::warn!("Closed a backup on the calling thread: {e}");
    }
}

impl Open {
    fn of(&self, plugin: Option<u32>) -> usize {
        self.backups.values().filter(|e| e.owner == plugin).count()
    }
}

impl OpenBackups {
    /// Takes over `storage.upgrade-old-worlds`.
    pub(crate) fn set_upgrade_old(&self, upgrade: bool) {
        self.upgrade_old.store(upgrade, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn open_count(&self) -> usize {
        self.count.load(Ordering::Relaxed)
    }

    /// Closes those that `ended` names.
    fn close_where(&self, ended: impl Fn(u64, &Entry) -> bool) {
        if self.count.load(Ordering::Relaxed) == 0 {
            return;
        }
        let mut closed = Vec::new();
        let mut open = lock(&self.open);
        open.backups.retain(|&handle, entry| {
            let ends = ended(handle, entry);
            if ends {
                closed.push(Arc::clone(&entry.opening));
            }
            !ends
        });
        self.count.store(open.backups.len(), Ordering::Relaxed);
        drop(open);
        if !closed.is_empty() {
            close(closed);
        }
    }

    /// Closes those without a call for [`backup_limits::IDLE_SECONDS`] at `now`: a forgotten one
    /// would keep its data on the disk for ever.
    pub(crate) fn close_idle(&self, now: Instant) {
        const IDLE: Duration = Duration::from_secs(backup_limits::IDLE_SECONDS as u64);
        self.close_where(|_, entry| {
            // A second holder is a call that still reads.
            Arc::strong_count(&entry.opening) == 1
                && now.saturating_duration_since(entry.used) >= IDLE
        });
    }

    fn has_room(open: &Open, plugin: Option<u32>) -> Result<()> {
        if open.of(plugin) < backup_limits::OPEN as usize {
            return Ok(());
        }
        Err(Error::new(
            status::LIMIT,
            format!("{} backups are open already", backup_limits::OPEN),
        ))
    }

    fn insert(&self, owner: Option<u32>, backup: OpenBackup) -> Result<u64> {
        let mut open = lock(&self.open);
        // Again: other threads of the plugin may have opened some meanwhile.
        Self::has_room(&open, owner)?;
        open.last += 1;
        let handle = open.last;
        let entry = Entry {
            owner,
            used: soulshale_platform::time::now(),
            opening: Arc::new(Opening {
                backup,
                worlds: Mutex::default(),
            }),
        };
        open.backups.insert(handle, entry);
        self.count.store(open.backups.len(), Ordering::Relaxed);
        Ok(handle)
    }

    /// The opening `handle` for a call of `plugin`.
    fn used(&self, plugin: Option<u32>, handle: u64) -> Result<Arc<Opening>> {
        let mut open = lock(&self.open);
        let entry = open.backups.get_mut(&handle).ok_or_else(not_open)?;
        if !may_use_handle(plugin, entry.owner) {
            return Err(not_open());
        }
        entry.used = soulshale_platform::time::now();
        Ok(Arc::clone(&entry.opening))
    }
}

impl Frame {
    /// The world `dimension`, which has to be loaded now.
    fn loaded_world(&self, dimension: &str) -> Result<LoadedWorld> {
        let dims = &self.global.world.dimensions;
        let loaded = dims.world(dimension).and_then(|w| Some((w, dims.dir(w)?)));
        let Some((id, dir)) = loaded else {
            return Err(Error::new(
                status::NOT_LOADED,
                format!("the world {dimension} is not loaded"),
            ));
        };
        let location = self.operator.backups.location();
        let (_, level) = location.ok_or_else(Error::wrong_phase)?;
        let folders = self.backup_folders(id, dimension, &level);
        Ok(LoadedWorld {
            id,
            dir,
            level,
            folders,
        })
    }

    /// The world `dimension` in an open backup, as the server has it loaded now.
    fn stored_world(&self, opening: &Opening, dimension: &str) -> Result<Arc<StoredWorld>> {
        let loaded = self.loaded_world(dimension)?;
        if let Some(cached) = lock(&opening.worlds).get(dimension)
            && Arc::ptr_eq(&cached.dir, &loaded.dir)
        {
            return Ok(Arc::clone(&cached.stored));
        }
        let (world, dir) = (loaded.id, loaded.dir);
        let dims = &self.global.world.dimensions;
        let kind = dims.kind(world).ok_or_else(Error::wrong_phase)?;
        let backups = &self.operator.backups;
        let packs = self.global.systems.packs.loaded();
        let info = crate::world_setup::world_info(
            packs.map(|packs| &**packs),
            dir.to_path_buf(),
            dimension,
            kind,
            dims.seed(world).unwrap_or(0),
        )
        .map_err(|e| Error::new(status::ERROR, e.to_string()))?;
        let old_chunks = if backups.open.upgrade_old.load(Ordering::Relaxed) {
            let generator = if dims.is_flat(world) {
                chunk_generator::FLAT
            } else {
                chunk_generator::NOISE
            };
            let generator = soulshale_data::registry::qualify(generator).into_owned();
            OldChunks::upgraded([(dimension.to_owned(), generator)])
        } else {
            OldChunks::default()
        };
        let stored = opening
            .backup
            .world(&info, &loaded.folders, loaded.level.as_ref(), old_chunks)
            .map_err(|e| read_error(&e))?
            .ok_or_else(|| Error::invalid(format!("the backup does not have {dimension}")))?;
        let stored = Arc::new(stored);
        let cached = CachedWorld {
            dir,
            stored: Arc::clone(&stored),
        };
        lock(&opening.worlds).insert(dimension.to_owned(), cached);
        Ok(stored)
    }

    /// Where a backup can have a world's chunks, below the server folder: where they are now, and
    /// where another `storage.layout` or an older server had them.
    fn backup_folders(&self, world: WorldId, dimension: &str, level: &str) -> Vec<PathBuf> {
        let dims = &self.global.world.dimensions;
        let here = self.operator.dir();
        let now = dims
            .dir(world)
            .and_then(|dir| Some(dir.strip_prefix(here).ok()?.to_path_buf()));
        let mut folders: Vec<PathBuf> = now.into_iter().collect();
        for layout in [WorldLayout::Vanilla, WorldLayout::Spigot] {
            folders.push(layout.dimension_dir("".as_ref(), level, dimension));
        }
        if VANILLA_DIMENSIONS.contains(&dimension) {
            return folders;
        }
        // An extra world in a folder of its own.
        let name = dims.folder(world).or(dimension.strip_prefix("minecraft:"));
        if let Some(own) = name.map(PathBuf::from).filter(|own| own.is_relative()) {
            folders.push(dimension_dir(&own, dimension));
            folders.extend(VANILLA_DIMENSIONS.iter().map(|d| dimension_dir(&own, d)));
            folders.push(own);
        }
        folders
    }
}

impl BackupPorts for Frame {
    fn list(&self) -> Result<Vec<StoredBackup>> {
        let Some((dir, level)) = self.operator.backups.location() else {
            return Ok(Vec::new());
        };
        Ok(backup::list(&dir, &level)
            .into_iter()
            .map(|b| StoredBackup {
                id: b.file_name(),
                created: b.made_at(),
                label: b.label.unwrap_or_default(),
                format: match b.format {
                    Format::Incremental => backup_format::INCREMENTAL,
                    Format::Zip => backup_format::ZIP,
                },
                bytes: b.size,
                added_bytes: b.added,
            })
            .collect())
    }

    fn open(&self, plugin: Option<u32>, id: &str) -> Result<u64> {
        let backups = &self.operator.backups;
        OpenBackups::has_room(&lock(&backups.open.open), plugin)?;
        // Only a name the list has: an id never becomes a path.
        let found = backups
            .location()
            .and_then(|(dir, level)| backup::find(&dir, &level, id))
            .ok_or_else(|| Error::not_found(format!("there is no backup {id}")))?;
        let backup = OpenBackup::open(&found, &backups.open.readers).map_err(|e| io_error(&e))?;
        backups.open.insert(plugin, backup)
    }

    fn close(&self, plugin: Option<u32>, backup: u64) -> Result<()> {
        let open = &self.operator.backups.open;
        // Another plugin's is refused.
        drop(open.used(plugin, backup)?);
        open.close_where(|handle, _| handle == backup);
        Ok(())
    }

    fn read(
        &self,
        plugin: Option<u32>,
        backup: u64,
        part: ChunkPart,
        dimension: &str,
        (x, z): (i32, i32),
    ) -> Result<Option<Vec<u8>>> {
        let open = &self.operator.backups.open;
        let opening = open.used(plugin, backup)?;
        let world = self.stored_world(&opening, dimension)?;
        let pos = ChunkPos::new(x, z);
        let read = match part {
            ChunkPart::Terrain => opening.backup.chunk_nbt(&world, pos),
            ChunkPart::Entities => opening.backup.entities_nbt(&world, pos),
        };
        // The time without a call counts from the end of this one.
        let _ = open.used(plugin, backup);
        read.map_err(|e| read_error(&e))
    }

    fn has_world(&self, plugin: Option<u32>, backup: u64, dimension: &str) -> Result<bool> {
        let opening = self.operator.backups.open.used(plugin, backup)?;
        let world = self.loaded_world(dimension)?;
        Ok(opening.backup.has_world(&world.folders))
    }

    fn plugin_disabled(&self, plugin: u32) {
        let open = &self.operator.backups.open;
        open.close_where(|_, entry| entry.owner == Some(plugin));
    }
}
