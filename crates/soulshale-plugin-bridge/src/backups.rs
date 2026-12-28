//! `soulshale.backups` for plugins: the server's backups, only to read ([`BackupPorts`],
//! implemented by the server).

use soulshale_abi::Str;
use soulshale_abi::backups::BackupInfo;
use soulshale_abi::status;
use soulshale_plugin_host::api::{BackupsGlobal, Caller, Error, Result};

use super::Services;

/// The command that shows the backups: where it is blocked, plugins do not get them either.
const LIST_COMMAND: &str = "soulshale backup list";

/// A backup as plugins see it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredBackup {
    /// What opens it.
    pub id: String,
    /// Its name, empty without one.
    pub label: String,
    /// A `backup_format`.
    pub format: u32,
    /// When it was made, Unix seconds.
    pub created: u64,
    /// Bytes of the worlds in it (incremental) or of the archive.
    pub bytes: u64,
    /// Bytes it added to the backup folder.
    pub added_bytes: u64,
}

/// What of a chunk is read ([`BackupPorts::read`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChunkPart {
    /// The chunk itself.
    Terrain,
    /// Its entities.
    Entities,
}

/// The server's backups. Everything but `close` and `plugin_disabled` reads the disk.
pub trait BackupPorts {
    /// The backups, newest first.
    fn list(&self) -> Result<Vec<StoredBackup>>;
    /// Opens a backup for `plugin` (`None`: the server); its handle.
    fn open(&self, plugin: Option<u32>, id: &str) -> Result<u64>;
    /// Closes a backup of `plugin`.
    fn close(&self, plugin: Option<u32>, backup: u64) -> Result<()>;
    /// The NBT of a chunk in a backup `plugin` has open; `None` when it is not in it.
    fn read(
        &self,
        plugin: Option<u32>,
        backup: u64,
        part: ChunkPart,
        dimension: &str,
        chunk: (i32, i32),
    ) -> Result<Option<Vec<u8>>>;
    /// Whether a backup `plugin` has open holds the loaded world `dimension`.
    fn has_world(&self, plugin: Option<u32>, backup: u64, dimension: &str) -> Result<bool>;
    /// Closes the backups of a disabled plugin.
    fn plugin_disabled(&self, plugin: u32);
}

fn may_read_disk(caller: Caller<'_>) -> Result<()> {
    if caller.may_wait() {
        return Ok(());
    }
    Err(Error::new(
        status::WRONG_OWNER,
        "a backup is not read inside a callback: use a background task",
    ))
}

impl Services {
    fn read_backup(
        &self,
        caller: Caller<'_>,
        backup: u64,
        part: ChunkPart,
        dimension: &str,
        chunk: (i32, i32),
    ) -> Result<Vec<u8>> {
        may_read_disk(caller)?;
        let frame = self.live()?;
        let backups = frame.backups();
        let nbt = backups.read(caller.plugin_number(), backup, part, dimension, chunk)?;
        Ok(nbt.unwrap_or_default())
    }
}

impl BackupsGlobal for Services {
    fn list(&self, caller: &Caller<'_>, out: &mut dyn FnMut(&BackupInfo)) -> Result<()> {
        may_read_disk(*caller)?;
        self.not_blocked(*caller, LIST_COMMAND)?;
        for backup in self.live()?.backups().list()? {
            out(&BackupInfo {
                size: soulshale_abi::size_of::<BackupInfo>(),
                format: backup.format,
                created: backup.created,
                bytes: backup.bytes,
                added_bytes: backup.added_bytes,
                id: Str::new(&backup.id),
                label: Str::new(&backup.label),
            });
        }
        Ok(())
    }

    fn open(&self, caller: &Caller<'_>, id: &str) -> Result<u64> {
        may_read_disk(*caller)?;
        self.not_blocked(*caller, LIST_COMMAND)?;
        self.live()?.backups().open(caller.plugin_number(), id)
    }

    fn close(&self, caller: &Caller<'_>, backup: u64) -> Result<()> {
        self.live()?.backups().close(caller.plugin_number(), backup)
    }

    fn chunk_nbt(
        &self,
        caller: &Caller<'_>,
        backup: u64,
        dimension: &str,
        x: i32,
        z: i32,
    ) -> Result<Vec<u8>> {
        self.read_backup(*caller, backup, ChunkPart::Terrain, dimension, (x, z))
    }

    fn entities_nbt(
        &self,
        caller: &Caller<'_>,
        backup: u64,
        dimension: &str,
        x: i32,
        z: i32,
    ) -> Result<Vec<u8>> {
        self.read_backup(*caller, backup, ChunkPart::Entities, dimension, (x, z))
    }

    fn has_world(&self, caller: &Caller<'_>, backup: u64, dimension: &str) -> Result<bool> {
        may_read_disk(*caller)?;
        let frame = self.live()?;
        let backups = frame.backups();
        backups.has_world(caller.plugin_number(), backup, dimension)
    }
}
