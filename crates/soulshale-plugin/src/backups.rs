//! Reading chunks out of the server's backups while it runs, for example to bring an area back.
//!
//! ```no_run
//! use soulshale_plugin::{backups, nbt::Compound, scheduler};
//!
//! # fn run() -> soulshale_plugin::Result<()> {
//! scheduler::run_concurrent(|| {
//!     let read = || -> soulshale_plugin::Result<()> {
//!         let Some(newest) = backups::list()?.into_iter().next() else {
//!             return Ok(());
//!         };
//!         let backup = newest.open()?;
//!         if !backup.has_world("minecraft:overworld")? {
//!             return Ok(());
//!         }
//!         if let Some(nbt) = backup.chunk_nbt("minecraft:overworld", 4, -2)? {
//!             let chunk = Compound::from_bytes(&nbt)?;
//!             soulshale_plugin::info!("The status was {:?}", chunk.get("Status"));
//!         }
//!         Ok(())
//!     };
//!     if let Err(e) = read() {
//!         soulshale_plugin::warn!("Cannot read the backup: {e}");
//!     }
//! })?;
//! # Ok(())
//! # }
//! ```
//!
//! Everything here reads the disk: it works only in
//! [`scheduler::run_concurrent`](crate::scheduler::run_concurrent) and on threads of the plugin's
//! own, and answers [`ErrorCode::WrongOwner`](crate::ErrorCode::WrongOwner) elsewhere. It needs
//! `soulshale.backups` 1.0, and [`OpenBackup::has_world`] 1.1; an older server answers
//! [`ErrorCode::Unsupported`](crate::ErrorCode::Unsupported).

use soulshale_abi::backups::{BackupInfo, backup_format};

use crate::error::Result;
use crate::raw;
use crate::text::str;

/// A backup of the server ([`list`]).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Backup {
    /// What [`open`] takes. Its form is no promise.
    pub id: String,
    /// The name it was given. The server deletes one without a name when there are enough newer
    /// ones (`backup.keep`).
    pub label: Option<String>,
    /// How it is stored.
    pub format: BackupFormat,
    /// When it was made, in seconds since 1970.
    pub created: u64,
    /// Bytes of the worlds in it; of the archive for [`BackupFormat::Zip`].
    pub bytes: u64,
    /// Bytes it added to the backup folder.
    pub added_bytes: u64,
}

/// How a backup is stored. All are read alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BackupFormat {
    /// Files that did not change are stored once for all backups.
    Incremental,
    /// A zip archive with every file.
    Zip,
    /// A format this version of the SDK does not know.
    Unknown,
}

/// The backups of the server's worlds, newest first, as `/soulshale backup list` shows them.
///
/// # Errors
/// `Denied` when `commands.blocked` has that command.
pub fn list() -> Result<Vec<Backup>> {
    let mut out = Vec::new();
    raw::backups::list(&mut |b: &BackupInfo| {
        // SAFETY: the host's strings are valid during the push.
        let text = |s| unsafe { str(s) }.to_owned();
        out.push(Backup {
            id: text(b.id),
            label: Some(text(b.label)).filter(|label| !label.is_empty()),
            format: match b.format {
                backup_format::INCREMENTAL => BackupFormat::Incremental,
                backup_format::ZIP => BackupFormat::Zip,
                _ => BackupFormat::Unknown,
            },
            created: b.created,
            bytes: b.bytes,
            added_bytes: b.added_bytes,
        });
    })?;
    Ok(out)
}

/// Opens the backup with this [`Backup::id`].
///
/// # Errors
/// `NotFound` for one that is gone, `Limit` with 4 open, `Denied` as for [`list`], `Other` for a
/// damaged one.
pub fn open(id: &str) -> Result<OpenBackup> {
    raw::backups::open(id).map(OpenBackup)
}

impl Backup {
    /// [`open`] with its id.
    pub fn open(&self) -> Result<OpenBackup> {
        open(&self.id)
    }
}

/// A backup chunks are read from. The server does not delete it until this is dropped, the plugin
/// stops, or no chunk was read for 10 minutes; then every call answers `NotFound`, and it can be
/// opened again.
///
/// Read the chunks of one region (32 by 32 chunks) after each other: the first of a region takes
/// longest. Calls on the same backup wait for each other.
#[derive(Debug)]
pub struct OpenBackup(u64);

impl OpenBackup {
    /// The chunk at `x`, `z` of the world `dimension` (its key, `minecraft:overworld`): Vanilla's
    /// chunk NBT, uncompressed and of the server's version, as
    /// [`Compound::from_bytes`](crate::nbt::Compound::from_bytes) reads it. `None` for a chunk that
    /// was not generated then.
    ///
    /// # Errors
    /// - `NotFound`: the backup is not open any more. Open it again.
    /// - `NotLoaded`: the world is not loaded.
    /// - `InvalidArgument`: the backup does not have the world ([`Self::has_world`]).
    /// - `Unsupported`: the chunk is from before 1.20, and `storage.upgrade-old-worlds` is off.
    /// - `Limit`: too little free disk space on the server.
    /// - `Other`: anything else, for example a damaged chunk.
    pub fn chunk_nbt(&self, dimension: &str, x: i32, z: i32) -> Result<Option<Vec<u8>>> {
        raw::backups::chunk_nbt(self.0, dimension, x, z).map(stored)
    }

    /// The entities of a chunk, like [`Self::chunk_nbt`]: NBT with `DataVersion`, `Position` and
    /// the list `Entities`. `None` where none were saved.
    ///
    /// They have the UUIDs they had: remove one that is still in the world before its copy comes,
    /// or it and what it carries is there twice.
    ///
    /// # Errors
    /// As for [`Self::chunk_nbt`], but never `Unsupported`: old entities are always upgraded.
    pub fn entities_nbt(&self, dimension: &str, x: i32, z: i32) -> Result<Option<Vec<u8>>> {
        raw::backups::entities_nbt(self.0, dimension, x, z).map(stored)
    }

    /// Whether the backup has the world `dimension`. Quick: it reads no chunk.
    ///
    /// # Errors
    /// `NotLoaded` when the world is not loaded, `NotFound` when the backup is not open any more.
    pub fn has_world(&self, dimension: &str) -> Result<bool> {
        raw::backups::has_world(self.0, dimension)
    }
}

impl Drop for OpenBackup {
    fn drop(&mut self) {
        let _ = raw::backups::close(self.0);
    }
}

fn stored(nbt: Vec<u8>) -> Option<Vec<u8>> {
    (!nbt.is_empty()).then_some(nbt)
}
