//! The built-in `player-data` store: Vanilla's files in the world folder,
//! `players/data/<uuid>.dat` (gzip-compressed named NBT, the previous version kept as
//! `<uuid>.dat_old`), `players/stats/<uuid>.json` and `players/advancements/<uuid>.json`.

use soulshale_data::names;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use soulshale_base::hash::FxHashSet;
use soulshale_nbt::Compound;
use soulshale_nbt::write::stored_compound_len;

use super::{
    DamagedRecord, JsonFile, PlayTimes, PlayerData, PlayerDataStoreProvider, PlayerDataWorld,
    PlayerRecordStore, RecordId, uuid_string,
};
use crate::files;
use crate::set_aside::{self, MAX_VALUES, SetAside};

/// Fills the `player-data` slot with [`PlayerFiles`].
#[derive(Clone, Copy, Debug, Default)]
pub struct PlayerFilesProvider;

impl PlayerDataStoreProvider for PlayerFilesProvider {
    fn open(&self, world: &PlayerDataWorld<'_>) -> io::Result<Arc<dyn PlayerRecordStore>> {
        let files = PlayerFiles::new(world.level_dir);
        files.create_data_dir()?;
        Ok(Arc::new(files))
    }
}

/// The player files of one world.
#[derive(Clone, Debug)]
pub struct PlayerFiles {
    /// `<world>/players`.
    dir: PathBuf,
    journal: Option<Arc<crate::journal::Journal>>,
    /// Most a record holds; the largest items above it go to `aside`.
    limit: usize,
    aside: Arc<SetAside>,
    waiting: Arc<Mutex<WaitingFiles>>,
}

/// The players that have a [`waiting_path`] file.
#[derive(Debug, Default)]
struct WaitingFiles {
    /// Written by this process: the service holds the same state and more.
    own: FxHashSet<u128>,
    /// Of an earlier one, and not in the place of the player's file yet.
    left: FxHashSet<u128>,
    /// Whose `.dat_old` is read in place of the file, which the log says once.
    older: FxHashSet<u128>,
}

/// The state of a player whose file `path` cannot be read (`<uuid>.dat.waiting`). It is written
/// and deleted in the same save point as the worlds, so while it is there it is the newest one.
pub(crate) fn waiting_path(path: &Path) -> PathBuf {
    files::with_suffix(path, WAITING)
}

const WAITING: &str = ".waiting";

impl PlayerFiles {
    /// The files in `<level_dir>/players`.
    pub fn new(level_dir: &Path) -> PlayerFiles {
        let dir = level_dir.join("players");
        PlayerFiles {
            aside: Arc::new(SetAside::new(set_aside::folder(&dir))),
            dir,
            journal: None,
            limit: MAX_VALUES,
            waiting: Arc::default(),
        }
    }

    /// Read and stage through the server's joint journal.
    pub fn journaled(level: &Path, journal: Arc<crate::journal::Journal>) -> Self {
        Self {
            journal: Some(journal),
            ..Self::new(level)
        }
    }

    /// Lowers the size above which the largest items are set aside.
    #[cfg(test)]
    pub(crate) fn with_limit(mut self, limit: usize) -> Self {
        self.limit = limit;
        self
    }

    /// Creates `<world>/players/data` as Vanilla's `PlayerDataStorage` does when the server
    /// starts: plugins look for the player files there before anyone joined. States a killed
    /// server left there take the place of their files.
    pub fn create_data_dir(&self) -> io::Result<()> {
        soulshale_platform::fs::create_dir_all(self.data_dir())?;
        self.adopt_waiting()
    }

    fn waiting(&self) -> MutexGuard<'_, WaitingFiles> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Puts every state that waited for an unreadable file when the server was killed in the
    /// place of that file. One that cannot be moved stays, and its player cannot join until it
    /// can.
    pub(crate) fn adopt_waiting(&self) -> io::Result<()> {
        for uuid in self.listed(&[&format!(".dat{WAITING}")])? {
            if self.waiting().own.contains(&uuid) {
                continue;
            }
            if let Err(e) = adopt(&self.path(uuid)) {
                log::error!(
                    "The last state of player {} cannot take the place of its file, the player \
                     cannot join until it can: {e}",
                    uuid_string(uuid)
                );
                self.waiting().left.insert(uuid);
            }
        }
        Ok(())
    }

    /// The players with a file `<uuid><ending>` in the data folder; none without the folder.
    fn listed(&self, endings: &[&str]) -> io::Result<Vec<u128>> {
        let mut out = Vec::new();
        let entries = match soulshale_platform::fs::read_dir(self.data_dir()) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(out),
            Err(e) => return Err(e),
        };
        for entry in entries {
            let name = entry?.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            let Some(stem) = endings.iter().find_map(|ending| name.strip_suffix(ending)) else {
                continue;
            };
            if stem.len() == 36
                && let Ok(uuid) = u128::from_str_radix(&stem.replace('-', ""), 16)
                && uuid_string(uuid) == stem
            {
                out.push(uuid);
            }
        }
        Ok(out)
    }

    /// Deletes a record, and the folders around it once they are empty.
    pub(super) fn forget(&self, id: RecordId) {
        let path = match id.1 {
            None => self.path(id.0),
            Some(kind) => self.json_path(kind, id.0),
        };
        let _ = soulshale_platform::fs::remove_file(files::with_suffix(&path, "_old"));
        let _ = soulshale_platform::fs::remove_file(&path);
        for folder in path.ancestors().skip(1).take(3) {
            if soulshale_platform::fs::remove_dir(folder).is_err() {
                break;
            }
        }
    }

    pub(super) fn dir(&self) -> &Path {
        &self.dir
    }

    fn data_dir(&self) -> PathBuf {
        self.dir.join("data")
    }

    fn path(&self, uuid: u128) -> PathBuf {
        self.data_dir().join(format!("{}.dat", uuid_string(uuid)))
    }

    fn json_path(&self, kind: JsonFile, uuid: u128) -> PathBuf {
        let dir = match kind {
            JsonFile::Stats => "stats",
            JsonFile::Advancements => "advancements",
        };
        self.dir
            .join(dir)
            .join(format!("{}.json", uuid_string(uuid)))
    }
}

/// Reads one player file: `Ok(None)` if it does not exist; a file that cannot be decoded is a
/// [`DamagedRecord`] once a copy of it is kept, else a plain error.
fn read_file(path: &Path) -> io::Result<Option<Compound>> {
    let bytes = match files::read_limited(path, files::MAX_FILE) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    match files::decode_gzip_nbt(path, &bytes) {
        Ok(root) => Ok(Some(root)),
        Err(e) if files::keep_damaged(path, &bytes) => {
            Err(DamagedRecord(e.to_string()).into_error())
        }
        Err(e) => Err(e),
    }
}

/// Puts the waiting state of the player file `path` in its place, which is kept aside. A file that
/// was saved after that state (by a server that does not know it) stays instead. A kill between
/// two steps leaves the state where the next call finds it.
fn adopt(path: &Path) -> io::Result<()> {
    use soulshale_platform::fs;
    let from = waiting_path(path);
    let saved_at = |path: &Path| -> io::Result<i64> {
        let time = fs::metadata(path)?.modified()?;
        let time = time.duration_since(soulshale_platform::time::UNIX_EPOCH);
        Ok(time.map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX)))
    };
    match read_file(&from) {
        Ok(Some(_)) => {}
        Ok(None) => return Ok(()),
        // A copy is kept: the player's file is all there is.
        Err(e) if DamagedRecord::is(&e) => {
            log::error!("{} is damaged and not used: {e}", from.display());
            return fs::remove_file(&from);
        }
        Err(e) => return Err(e),
    }
    let aside = |why: &str| files::with_suffix(path, &format!(".{why}-{}", super::now_millis()));
    let kept = match read_file(path) {
        Ok(None) => None,
        Ok(Some(data)) => {
            let seen = match PlayTimes::saved(&PlayerData::from_nbt(data)).last_seen {
                0 => saved_at(path)?,
                seen => seen,
            };
            let aside = aside("replaced");
            if seen > saved_at(&from)? {
                fs::rename(&from, &aside)?;
                log::warn!(
                    "{} was saved after the state that waited for it, and stays; that state is \
                     kept as {}",
                    path.display(),
                    aside.display()
                );
                return files::sync_parent(path);
            }
            Some(aside)
        }
        Err(_) => Some(aside("unreadable")),
    };
    if let Some(kept) = &kept {
        match fs::rename(path, kept) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => files::sync_parent(path)?,
        }
    }
    fs::rename(&from, path)?;
    files::sync_parent(path)?;
    match kept {
        Some(kept) => log::warn!(
            "{} could not be read when the player was saved last: the player's last state is in \
             its place now, the file is kept as {}",
            path.display(),
            kept.display()
        ),
        None => log::warn!("{} is the player's last state again", path.display()),
    }
    Ok(())
}

impl PlayerFiles {
    /// The record in its compressed form; the largest items above the limit are set aside.
    fn encode(&self, uuid: u128, data: &Compound) -> io::Result<Vec<u8>> {
        let mut size = stored_compound_len(data);
        let mut split = None;
        if size > self.limit {
            let rest = split.insert(data.clone());
            if let Some(aside) = set_aside::split(rest, self.limit) {
                let mut nbt = Vec::new();
                soulshale_nbt::write::write_stored_compound(&aside, &mut nbt)
                    .map_err(io::Error::other)?;
                let name = uuid_string(uuid);
                let what = format!("A part of the items of player {name}");
                let hash = self.aside.write(&name, &what, &nbt)?;
                rest.insert(set_aside::MARK, set_aside::mark(hash));
            }
            size = stored_compound_len(rest);
        }
        let mut raw = Vec::with_capacity(size.saturating_add(16));
        soulshale_nbt::write::write_named("", split.as_ref().unwrap_or(data), &mut raw)
            .map_err(io::Error::other)?;
        crate::Compression::Gzip.compress(&raw)
    }

    /// Writes the waiting state straight into its file.
    fn put_waiting(&self, uuid: u128, bytes: &[u8]) -> io::Result<()> {
        let path = waiting_path(&self.path(uuid));
        files::write_atomic(&path, bytes, false)?;
        files::sync_parent(&path)
    }

    /// `<uuid>.dat`, or `<uuid>.dat_old` when that is missing or damaged, like Vanilla. A file
    /// that could not be read for another reason (the disk) is an error even when the other
    /// one is fine, so the next save never links an unread file over a good one.
    fn read_record(&self, uuid: u128) -> io::Result<Option<Compound>> {
        let path = self.path(uuid);
        if let Some(j) = &self.journal
            && let Some(bytes) = j.read_player(uuid)?
        {
            return files::decode_gzip_nbt(&path, &bytes).map(Some);
        }
        let current = match read_file(&path) {
            Ok(Some(root)) => {
                self.waiting().older.remove(&uuid);
                return Ok(Some(root));
            }
            Ok(None) => None,
            Err(e) if DamagedRecord::is(&e) => Some(e),
            Err(e) => return Err(e),
        };
        let old = files::with_suffix(&path, "_old");
        match (read_file(&old), current) {
            (Ok(Some(root)), current) => {
                if self.waiting().older.insert(uuid) {
                    log::warn!(
                        "{} is {}, using {}",
                        path.display(),
                        if current.is_some() {
                            "damaged"
                        } else {
                            "missing"
                        },
                        old.display()
                    );
                }
                Ok(Some(root))
            }
            (Ok(None), None) => Ok(None),
            (Ok(None), Some(damaged)) => Err(damaged),
            (Err(e), None) => Err(e),
            (Err(e), Some(damaged)) => Err(if DamagedRecord::is(&e) { damaged } else { e }),
        }
    }
}

fn dimension(data: &Compound) -> &str {
    data.get("Dimension")
        .and_then(soulshale_nbt::Tag::as_str)
        .unwrap_or(names::dimension::OVERWORLD)
}

impl PlayerRecordStore for PlayerFiles {
    /// The player's record with the items that were set aside when it was written.
    fn read_data(&self, uuid: u128) -> io::Result<Option<Compound>> {
        if self.waiting().left.contains(&uuid) {
            adopt(&self.path(uuid))?;
            self.waiting().left.remove(&uuid);
        }
        let Some(mut data) = self.read_record(uuid)? else {
            return Ok(None);
        };
        if let Some(mark) = data.remove(set_aside::MARK)
            && let Some((hash, _)) = set_aside::parse_mark(&mark)
            && let Some(nbt) = self.aside.read(&uuid_string(uuid), hash)?
        {
            let mut budget = soulshale_nbt::Budget::record(nbt.len());
            let taken = soulshale_nbt::read::read_network(&mut &nbt[..], &mut budget)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{e:?}")))?;
            if let Some(soulshale_nbt::Tag::Compound(taken)) = taken {
                set_aside::merge(&mut data, &taken);
            }
        }
        Ok(Some(data))
    }

    /// Like Vanilla: atomically, the previous file kept as `<uuid>.dat_old`. A state that waited
    /// for the file goes in the same save point.
    fn write_data(&self, uuid: u128, data: &Compound) -> io::Result<()> {
        let bytes = self.encode(uuid, data)?;
        let waited = self.waiting().own.contains(&uuid);
        let path = self.path(uuid);
        if let Some(j) = &self.journal {
            let dimension = dimension(data);
            j.stage_player(uuid, dimension, &bytes)?;
            if waited {
                j.stage_waiting(uuid, dimension, None)?;
            }
        } else {
            if waited {
                // It counts until it is deleted, so it is never older than the file.
                self.put_waiting(uuid, &bytes)?;
            }
            files::write_atomic(&path, &bytes, true)?;
            if waited {
                files::sync_parent(&path)?;
                soulshale_platform::fs::remove_file(waiting_path(&path))?;
            }
        }
        if waited {
            self.waiting().own.remove(&uuid);
            log::info!("{} can be read again", path.display());
        }
        Ok(())
    }

    fn older_data(&self, uuid: u128) -> Option<Compound> {
        let path = self.path(uuid);
        let older = if self.waiting().left.contains(&uuid) {
            waiting_path(&path)
        } else {
            files::with_suffix(&path, "_old")
        };
        let mut data = read_file(&older).ok()??;
        data.remove(set_aside::MARK);
        Some(data)
    }

    fn write_waiting(&self, uuid: u128, data: &Compound) -> io::Result<()> {
        let bytes = self.encode(uuid, data)?;
        match &self.journal {
            Some(j) => j.stage_waiting(uuid, dimension(data), Some(&bytes))?,
            None => self.put_waiting(uuid, &bytes)?,
        }
        if self.waiting().own.insert(uuid) {
            let path = self.path(uuid);
            log::warn!(
                "{} cannot be read: the player's newer state is kept in {} until it can",
                path.display(),
                waiting_path(&path).display()
            );
        }
        Ok(())
    }

    fn replace_unreadable(
        &self,
        uuid: u128,
        merge: &mut dyn FnMut(Option<Compound>) -> Compound,
    ) -> io::Result<()> {
        // The last records of the worlds are written: this one goes straight into its file.
        if !self.on_disk(uuid) {
            return Err(io::Error::other("a newer record waits for the file"));
        }
        let direct = PlayerFiles {
            journal: None,
            ..self.clone()
        };
        if let Ok(data) = direct.read_data(uuid) {
            return direct.write_data(uuid, &merge(data));
        }
        direct.write_waiting(uuid, &merge(self.older_data(uuid)))?;
        adopt(&self.path(uuid))?;
        let mut waiting = self.waiting();
        waiting.own.remove(&uuid);
        waiting.left.remove(&uuid);
        Ok(())
    }

    fn on_disk(&self, uuid: u128) -> bool {
        self.journal.as_ref().is_none_or(|j| !j.staged_player(uuid))
    }

    fn read_json(&self, kind: JsonFile, uuid: u128) -> io::Result<Option<String>> {
        let path = self.json_path(kind, uuid);
        let bytes = match files::read_limited(&path, files::MAX_FILE) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        // The game starts a damaged file anew and saves over it: keep a copy first.
        if serde_json::from_slice::<serde_json::Value>(&bytes).is_err()
            && !files::keep_damaged(&path, &bytes)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} is damaged and no copy could be kept", path.display()),
            ));
        }
        Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
    }

    fn write_json(&self, kind: JsonFile, uuid: u128, text: &str) -> io::Result<()> {
        files::write_atomic(&self.json_path(kind, uuid), text.as_bytes(), false)
    }

    /// The players with a data file (`<uuid>.dat`, or only `<uuid>.dat_old`), from the folder
    /// listing alone; none when the folder does not exist yet.
    fn known(&self) -> io::Result<Vec<u128>> {
        let mut out = self.journal.as_ref().map_or_else(Vec::new, |j| j.known());
        out.extend(self.listed(&[".dat", ".dat_old"])?);
        out.sort_unstable();
        out.dedup();
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A damaged `<uuid>.dat` is kept aside and the player loads from `<uuid>.dat_old`.
    #[test]
    fn damaged_player_file_reads_the_backup() {
        let level = soulshale_platform::env::temp_dir().join(format!(
            "soulshale-player-files-{}",
            soulshale_platform::process::id()
        ));
        let _ = std::fs::remove_dir_all(&level);
        let store = PlayerFiles::new(&level);
        let uuid = 0x4069_6b26_173b_34d8_a58e_0d8f_da78_8632;
        let first = Compound::new().with("n", 1);
        store.write_data(uuid, &first).unwrap();
        store
            .write_data(uuid, &Compound::new().with("n", 2))
            .unwrap();
        std::fs::write(store.path(uuid), b"garbage").unwrap();
        assert_eq!(store.read_data(uuid).unwrap(), Some(first));
        let kept = std::fs::read_dir(store.data_dir())
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .contains(".dat.corrupted-")
            })
            .count();
        assert_eq!(kept, 1);
        std::fs::remove_dir_all(&level).unwrap();
    }

    /// The player data folder exists once the store is opened, before any player is saved.
    #[test]
    fn opening_creates_the_player_data_folder() {
        let level = soulshale_platform::env::temp_dir().join(format!(
            "soulshale-player-folder-{}",
            soulshale_platform::process::id()
        ));
        let _ = std::fs::remove_dir_all(&level);
        let world = PlayerDataWorld {
            level_name: "world",
            level_dir: &level,
        };
        PlayerFilesProvider.open(&world).unwrap();
        assert!(level.join("players").join("data").is_dir());
        std::fs::remove_dir_all(&level).unwrap();
    }

    /// The largest items above the limit of a record go to a file of their own.
    #[test]
    fn the_largest_items_are_set_aside() {
        use soulshale_nbt::{List, Tag};
        let level = soulshale_platform::env::temp_dir().join(format!(
            "soulshale-player-aside-{}",
            soulshale_platform::process::id()
        ));
        let _ = std::fs::remove_dir_all(&level);
        let store = PlayerFiles::new(&level).with_limit(5000);
        let item = |slot: i8, size: usize| {
            Tag::Compound(
                Compound::new()
                    .with("Slot", slot)
                    .with("data", Tag::ByteArray(vec![1; size])),
            )
        };
        let items = |items: Vec<Tag>| Some(Tag::List(List(items)));
        let data = Compound::new()
            .with("Inventory", List(vec![item(0, 10), item(1, 9000)]))
            .with("XpLevel", 7);
        store.write_data(1, &data).unwrap();
        let read = store.read_record(1).unwrap().unwrap();
        assert_eq!(read.get("Inventory"), items(vec![item(0, 10)]).as_ref());
        assert_eq!(read.get("XpLevel"), Some(&Tag::Int(7)));
        // Another server run reads the whole inventory again, once.
        for _ in 0..2 {
            let read = PlayerFiles::new(&level).read_data(1).unwrap().unwrap();
            assert_eq!(read, data);
        }
        let kept = level
            .join("players/set-aside")
            .join(format!("{}.nbt", uuid_string(1)));
        let kept = files::read_gzip_nbt(&kept).unwrap().unwrap();
        assert_eq!(kept.get("Inventory"), items(vec![item(1, 9000)]).as_ref());
        // Once everything fits again, the file is not read any more.
        let less = Compound::new().with("Inventory", List(vec![item(0, 10)]));
        store.write_data(1, &less).unwrap();
        assert_eq!(store.read_data(1).unwrap(), Some(less));
        std::fs::remove_dir_all(&level).unwrap();
    }
}
