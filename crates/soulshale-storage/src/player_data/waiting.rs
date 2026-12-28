//! The changes of players' data on their way into a record. A change is applied to the record
//! read right before it is written, so a record that cannot be read holds its changes back:
//! they wait here, in order, and all of them go into the record together once it is readable.
//! Meanwhile the whole state they make of an older version is kept on the disk
//! ([`PlayerRecordStore::write_waiting`], or [`Aside`] for a plugin's store), for a kill.

use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use std::path::Path;

use soulshale_base::hash::{FxHashMap, FxHashSet};

use super::{
    DamagedRecord, PlayerData, PlayerFiles, PlayerRecordStore, RecordId, ReloadPoint, ReloadPoints,
    Unsaved, UnsavedRecord, read_previous, save_record, uuid_string, write_record,
};
use crate::writer::FileWriter;

/// What a change covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Covers {
    /// All the server keeps of a live player; `all`: with what only the server's thread knows
    /// (the locator bar icon).
    Live { all: bool },
    /// A complete record from elsewhere.
    Record,
    /// Single entries, on top of a record or of an earlier change.
    Part,
}

/// One change of a player's data.
pub(super) struct Change {
    pub covers: Covers,
    /// A save for recovery only: the player's reload point stays.
    pub recovery: bool,
    pub apply: Box<dyn Apply>,
}

/// Changes a player's data. It can be copied, as the changes that wait are applied to an older
/// version for the disk before they go into the record.
pub(super) trait Apply: Send {
    fn apply(self: Box<Self>, data: &mut PlayerData);
    fn copy(&self) -> Box<dyn Apply>;
}

impl<F: FnOnce(&mut PlayerData) + Clone + Send + 'static> Apply for F {
    fn apply(self: Box<Self>, data: &mut PlayerData) {
        self(data);
    }
    fn copy(&self) -> Box<dyn Apply> {
        Box::new(self.clone())
    }
}

/// The changes of one player that wait for its record.
#[derive(Default)]
struct Waiting {
    changes: Vec<Change>,
    /// What the state on the disk starts from, once it was read: always the same version, as
    /// every change is applied to it again.
    older: Option<PlayerData>,
    /// The state with all changes is on the disk, or the writer has it.
    sheltered: bool,
}

/// The files of the records a plugin's store did not confirm. The server never reads them.
pub(super) struct Aside {
    pub files: PlayerFiles,
    kept: Mutex<FxHashSet<RecordId>>,
}

impl Aside {
    pub(super) fn new(folder: &Path) -> Aside {
        Aside {
            files: PlayerFiles::new(folder),
            kept: Mutex::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, FxHashSet<RecordId>> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Writes a record at once: the server may be killed before the store takes it.
    pub(super) fn keep(&self, id: RecordId, record: &UnsavedRecord) {
        let player = uuid_string(id.0);
        let folder = self.files.dir().display();
        match write_record(&self.files, id, record) {
            Ok(()) => {
                if self.lock().insert(id) {
                    log::warn!(
                        "The player data store did not confirm a record of player {player}: it is \
                         kept in {folder} until it does. The server never reads it from there"
                    );
                }
            }
            Err(e) => log::error!("A record of player {player} cannot be kept in {folder}: {e}"),
        }
    }

    /// The store has this record or a newer one.
    pub(super) fn confirmed(&self, id: RecordId) {
        if self.lock().remove(&id) {
            self.files.forget(id);
        }
    }
}

impl Change {
    /// Whether nothing of the earlier change `old` is left after this one. A save keeps the
    /// earlier ones a reload may still ask for.
    fn replaces(&self, old: &Change) -> bool {
        match (self.covers, old.covers) {
            (Covers::Live { all }, Covers::Live { all: old_all }) => {
                (all || !old_all) && (!self.recovery || old.recovery)
            }
            _ => false,
        }
    }
}

/// Merges the changes of players into their records, on the writer's thread (without a writer
/// on the caller's).
#[derive(Clone)]
pub(super) struct Merger {
    pub records: Arc<dyn PlayerRecordStore>,
    pub writer: Option<FileWriter>,
    pub unsaved: Unsaved,
    pub reload: Arc<Mutex<ReloadPoints>>,
    /// The changes per player. An entry stays until its changes are in a record that is
    /// written or kept.
    waiting: Arc<Mutex<FxHashMap<u128, Waiting>>>,
    /// Where the records go that a plugin's store does not take.
    pub aside: Option<Arc<Aside>>,
}

impl Merger {
    pub(super) fn new(records: Arc<dyn PlayerRecordStore>) -> Merger {
        Merger {
            records,
            writer: None,
            unsaved: Arc::default(),
            reload: Arc::default(),
            waiting: Arc::default(),
            aside: None,
        }
    }

    fn lock(&self) -> MutexGuard<'_, FxHashMap<u128, Waiting>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether changes of `uuid` are in no record yet.
    pub(super) fn waits(&self, uuid: u128) -> bool {
        self.lock().contains_key(&uuid)
    }

    pub(super) fn any_waits(&self) -> bool {
        !self.lock().is_empty()
    }

    /// Merges `change` after those that wait already; while the record cannot be read, all of
    /// them wait for the writer's retries.
    pub(super) fn save(&self, uuid: u128, change: Change) {
        {
            let mut waiting = self.lock();
            let entry = waiting.entry(uuid).or_default();
            entry.changes.retain(|old| !change.replaces(old));
            entry.changes.push(change);
            entry.sheltered = false;
        }
        let result = match &self.writer {
            Some(writer) => {
                let merger = self.clone();
                writer.write_or_keep(
                    format!("player data {} (file not readable)", uuid_string(uuid)),
                    move || merger.merge(uuid),
                )
            }
            None => self.merge(uuid).inspect_err(|_| {
                self.lock().remove(&uuid);
            }),
        };
        if let Err(e) = result {
            log::error!(
                "The data of player {} cannot be read, the change is not saved{}: {e}",
                uuid_string(uuid),
                if self.writer.is_some() { " yet" } else { "" }
            );
        }
    }

    /// Writes the record with the waiting changes; an error while it cannot be read.
    fn merge(&self, uuid: u128) -> io::Result<()> {
        if !self.waits(uuid) {
            return Ok(());
        }
        let (saved, damaged) = match read_previous(self.records.as_ref(), &self.unsaved, uuid) {
            Ok(saved) => (saved, None),
            Err(e) if DamagedRecord::is(&e) => (None, Some(e)),
            Err(e) => {
                self.shelter(uuid);
                return Err(e);
            }
        };
        let kept = (self.lock().get(&uuid)).is_some_and(|entry| entry.older.is_some());
        let changes = self.take(uuid);
        match damaged {
            // The player starts anew: a record of single entries would be taken for all of it.
            Some(e) if changes.iter().all(|c| c.covers == Covers::Part) => log::error!(
                "The data of player {} is damaged (a copy is kept), {} changes of it are not \
                 saved: {e}",
                uuid_string(uuid),
                changes.len()
            ),
            _ if changes.is_empty() => {}
            _ => {
                let before = changes.iter().all(|c| c.recovery).then(|| saved.clone());
                let data = self.apply(uuid, saved, changes);
                // Its newest record holds the same. A state kept on the disk goes with a write.
                if kept || before.flatten().as_ref() != Some(&data) {
                    self.write(uuid, &data);
                }
            }
        }
        self.lock().remove(&uuid);
        Ok(())
    }

    /// The record of `uuid` cannot be read: keeps the whole state of the player on the disk, with
    /// the group of the worlds that is open now. Single entries alone make no whole state.
    fn shelter(&self, uuid: u128) {
        let Some(writer) = &self.writer else {
            return;
        };
        let (changes, older) = match self.lock().get(&uuid) {
            Some(entry)
                if !entry.sheltered && entry.changes.iter().any(|c| c.covers != Covers::Part) =>
            {
                let copies: Vec<_> = entry.changes.iter().map(|c| c.apply.copy()).collect();
                (copies, entry.older.clone())
            }
            _ => return,
        };
        let older = older.unwrap_or_else(|| {
            let older = self.records.older_data(uuid);
            older.map(PlayerData::from_nbt).unwrap_or_default()
        });
        let mut data = older.clone();
        for change in changes {
            change.apply(&mut data);
        }
        if let Some(entry) = self.lock().get_mut(&uuid) {
            entry.older = Some(older);
            entry.sheltered = true;
        }
        let data = data.to_nbt();
        if let Some(aside) = &self.aside {
            aside.keep((uuid, None), &UnsavedRecord::Data(Arc::new(data)));
            return;
        }
        let merger = self.clone();
        let name = uuid_string(uuid);
        let key = format!("player data {name} (waiting for its file)");
        let written = writer.stage_or_keep(key, move || {
            // Its record was written meanwhile.
            if !merger.waits(uuid) {
                return Ok(());
            }
            match merger.records.write_waiting(uuid, &data) {
                Err(e) if e.kind() == io::ErrorKind::Unsupported => {
                    log::warn!("The newer state of player {name} is in memory only");
                    Ok(())
                }
                result => result,
            }
        });
        if let Err(e) = written {
            log::error!(
                "The newer state of player {} is in memory only: {e}",
                uuid_string(uuid)
            );
        }
    }

    fn write(&self, uuid: u128, data: &PlayerData) {
        let written = save_record(
            self,
            (uuid, None),
            UnsavedRecord::Data(Arc::new(data.to_nbt())),
        );
        if let Err(e) = written {
            log::error!(
                "Failed to save the data of player {}: {e}",
                uuid_string(uuid)
            );
        }
    }

    /// The waiting changes; the entry stays.
    fn take(&self, uuid: u128) -> Vec<Change> {
        self.lock()
            .get_mut(&uuid)
            .map(|entry| std::mem::take(&mut entry.changes))
            .unwrap_or_default()
    }

    fn apply(&self, uuid: u128, mut saved: Option<PlayerData>, changes: Vec<Change>) -> PlayerData {
        for change in changes {
            {
                let mut points = self.reload.lock().unwrap_or_else(PoisonError::into_inner);
                if change.recovery {
                    points
                        .entry(uuid)
                        .or_insert_with(|| ReloadPoint {
                            data: saved.clone().map(Arc::new),
                            waits: false,
                        })
                        .waits = false;
                } else {
                    points.remove(&uuid);
                }
            }
            change.apply.apply(saved.get_or_insert_default());
        }
        saved.unwrap_or_default()
    }

    /// Writes the records the store did not take, and the complete states that still wait for one
    /// it did not read, into `files`; the players.
    pub(super) fn keep_aside(&self, files: &PlayerFiles) -> Vec<String> {
        let mut kept = std::collections::BTreeSet::new();
        let mut keep = |uuid: u128, written: io::Result<()>| match written {
            Ok(()) => {
                kept.insert(uuid_string(uuid));
            }
            Err(e) => log::error!(
                "The last state of player {} cannot be kept in a file: {e}",
                uuid_string(uuid)
            ),
        };
        let unsaved = (self.unsaved.lock())
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        for (id, record) in unsaved {
            keep(id.0, write_record(files, id, &record));
        }
        let waiting: Vec<u128> = self.lock().keys().copied().collect();
        for uuid in waiting {
            let changes = self.take(uuid);
            if changes.iter().any(|c| c.covers != Covers::Part) {
                let data = self.apply(uuid, None, changes);
                keep(uuid, files.write_data(uuid, &data.to_nbt()));
            }
        }
        kept.into_iter().collect()
    }

    /// The last try of a stop: a complete state that still waits is written in place of the
    /// record that cannot be read, which the store keeps aside.
    pub(super) fn replace_unreadable(&self) {
        let players: Vec<u128> = self.lock().keys().copied().collect();
        for uuid in players {
            let changes = self.take(uuid);
            if changes.iter().all(|c| c.covers == Covers::Part) {
                self.put_back(uuid, changes);
                continue;
            }
            let mut changes = Some(changes);
            let mut merged = None;
            let result = self.records.replace_unreadable(uuid, &mut |base| {
                if let Some(changes) = changes.take() {
                    let base = base.map(PlayerData::from_nbt);
                    merged = Some(self.apply(uuid, base, changes));
                }
                merged.as_ref().map(PlayerData::to_nbt).unwrap_or_default()
            });
            let left = match (result, merged) {
                (Ok(()), _) => {
                    self.lock().remove(&uuid);
                    continue;
                }
                (Err(e), merged) => {
                    log::error!(
                        "The data of player {} cannot be saved in place of the unreadable: {e}",
                        uuid_string(uuid)
                    );
                    merged
                }
            };
            let left = changes.unwrap_or_else(|| {
                left.map(|data| Change {
                    covers: Covers::Record,
                    recovery: false,
                    apply: Box::new(move |to: &mut PlayerData| *to = data),
                })
                .into_iter()
                .collect()
            });
            self.put_back(uuid, left);
        }
    }

    fn put_back(&self, uuid: u128, changes: Vec<Change>) {
        if let Some(entry) = self.lock().get_mut(&uuid) {
            entry.changes = changes;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use soulshale_nbt::{Compound, List, Tag};

    use super::super::{JsonFile, MenuReturn, PlayerDataStore};
    use super::*;

    /// The files of a world whose data records cannot be read while `blocked`.
    struct Flaky {
        files: PlayerFiles,
        blocked: AtomicBool,
        writes: AtomicUsize,
    }

    impl PlayerRecordStore for Flaky {
        fn read_data(&self, uuid: u128) -> io::Result<Option<Compound>> {
            if self.blocked.load(Ordering::SeqCst) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            self.files.read_data(uuid)
        }
        fn write_data(&self, uuid: u128, data: &Compound) -> io::Result<()> {
            if self.blocked.load(Ordering::SeqCst) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            self.writes.fetch_add(1, Ordering::SeqCst);
            self.files.write_data(uuid, data)
        }
        fn read_json(&self, kind: JsonFile, uuid: u128) -> io::Result<Option<String>> {
            self.files.read_json(kind, uuid)
        }
        fn write_json(&self, kind: JsonFile, uuid: u128, text: &str) -> io::Result<()> {
            self.files.write_json(kind, uuid, text)
        }
        fn known(&self) -> io::Result<Vec<u128>> {
            self.files.known()
        }
    }

    fn temp(name: &str) -> PathBuf {
        let dir = soulshale_platform::env::temp_dir().join(format!(
            "soulshale-waiting-{name}-{}",
            soulshale_platform::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn set(key: &'static str, value: i32) -> impl FnOnce(&mut PlayerData) + Clone + Send + 'static {
        move |data| {
            data.other.insert(key, value);
        }
    }

    fn int(data: &PlayerData, key: &str) -> Option<i64> {
        data.other.get(key).and_then(Tag::as_i64)
    }

    /// A plugin that saves many worlds in a row writes every player into each joint save.
    #[test]
    fn a_player_that_did_not_change_is_written_once_in_a_row_of_saves() {
        let dir = temp("row");
        let counted = Arc::new(Flaky {
            files: PlayerFiles::new(&dir),
            blocked: false.into(),
            writes: 0.into(),
        });
        let writer = FileWriter::start().unwrap();
        let store = PlayerDataStore::new(Arc::clone(&counted) as Arc<dyn PlayerRecordStore>)
            .with_writer(writer.clone());
        store.joined(7, None, "Steve");
        let row = |diamonds: i32| {
            store.checkpoint(7, set("diamonds", diamonds));
            assert!(writer.barrier());
            counted.writes.load(Ordering::SeqCst)
        };
        // Read back, a new player's first record has its `DataVersion` too.
        row(3);
        // A slow machine may take longer than such a row does.
        let started = soulshale_platform::time::now();
        let first = row(3);
        let again = (0..5).fold(first, |_, _| row(3));
        assert!(again == first || started.elapsed().as_millis() >= 1000);
        assert_eq!(row(4), again + 1);
        let saved = store.load(7).unwrap().unwrap();
        assert_eq!(int(&saved, "diamonds"), Some(4));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A player leaves while its file cannot be read: the whole state, the pearls of every
    /// world and what a plugin changes afterwards are written together once it can.
    #[test]
    fn every_change_waits_for_an_unreadable_file() {
        let dir = temp("order");
        let flaky = Arc::new(Flaky {
            files: PlayerFiles::new(&dir),
            blocked: false.into(),
            writes: 0.into(),
        });
        let writer = FileWriter::start().unwrap();
        let store = PlayerDataStore::new(Arc::clone(&flaky) as Arc<dyn PlayerRecordStore>)
            .with_writer(writer.clone());
        store.joined(7, None, "Steve");
        store.save_live(7, true, |data| {
            data.other.insert("foreign", 1);
            data.other.insert("diamonds", 10);
        });
        writer.flush();
        flaky.blocked.store(true, Ordering::SeqCst);

        // The saves while it plays do not pile up.
        for n in 11..15 {
            store.checkpoint(7, set("diamonds", n));
            store.save_live(7, false, set("diamonds", n));
        }
        store.save_live(7, true, |data| {
            data.pos = [1.0, 2.0, 3.0];
            data.other.insert("diamonds", 15);
            data.other.remove("pearls");
        });
        writer.flush();
        assert_eq!(
            store.merger.lock().get(&7).map(|w| w.changes.len()),
            Some(1)
        );
        let pearl = |n: i32| {
            move |data: &mut PlayerData| {
                let mut list = match data.other.remove("pearls") {
                    Some(Tag::List(list)) => list.0,
                    _ => Vec::new(),
                };
                list.push(Tag::Int(n));
                data.other.insert("pearls", List(list));
            }
        };
        store.update(7, pearl(1));
        store.left(7);
        store.update(7, pearl(2));
        assert!(store.merge_offline(7, Compound::new().with("plugin", 5), || false));
        writer.flush();
        assert!(store.load_join(7).is_err(), "never the older file");
        store.update(7, pearl(3));
        assert!(!store.on_disk(7) && store.any_waits());
        assert_eq!(writer.health().unwritten(), 1);

        // A deposit given back now would be undone by the state that still waits.
        flaky.blocked.store(false, Ordering::SeqCst);
        assert!(
            store
                .commit_menu_return(7, 1, Some(set("diamonds", 99)))
                .is_err()
        );
        let data = store.load_join(7).unwrap().data.unwrap();
        assert_eq!(writer.health().unwritten(), 0);
        assert!(store.on_disk(7));
        assert_eq!(data.pos, [1.0, 2.0, 3.0]);
        assert_eq!(int(&data, "diamonds"), Some(15));
        assert_eq!(int(&data, "foreign"), Some(1));
        assert_eq!(int(&data, "plugin"), Some(5));
        let pearls = Tag::List(List(vec![Tag::Int(1), Tag::Int(2), Tag::Int(3)]));
        assert_eq!(data.other.get("pearls"), Some(&pearls));
        assert_eq!(PlayerDataStore::files(&dir).load(7).unwrap(), Some(data));
        assert_eq!(
            store
                .commit_menu_return(7, 1, Some(set("diamonds", 99)))
                .unwrap(),
            MenuReturn::Committed
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A plugin's store does not answer: what it lacks is in files at once, for a kill, and gone
    /// once the store has it.
    #[test]
    fn a_store_that_fails_leaves_the_state_in_files() {
        let dir = temp("aside");
        let flaky = Arc::new(Flaky {
            files: PlayerFiles::new(&dir.join("store")),
            blocked: true.into(),
            writes: 0.into(),
        });
        let writer = FileWriter::start().unwrap();
        let aside = dir.join("unconfirmed");
        let store = PlayerDataStore::new(Arc::clone(&flaky) as Arc<dyn PlayerRecordStore>)
            .with_writer(writer.clone())
            .with_aside(&aside);
        let kept = || PlayerFiles::new(&aside).read_data(7).unwrap();
        store.save_live(7, true, set("diamonds", 15));
        store.update(7, set("pearls", 1));
        writer.flush();
        let data = PlayerData::from_nbt(kept().unwrap());
        assert_eq!(
            (int(&data, "diamonds"), int(&data, "pearls")),
            (Some(15), Some(1))
        );
        flaky.blocked.store(false, Ordering::SeqCst);
        store.load(7).unwrap().unwrap();
        assert!(!aside.exists(), "the store has it");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The file cannot be read until the end of the stop: the whole state replaces it and the
    /// file is kept; single entries never do.
    #[test]
    fn a_stop_replaces_only_with_a_whole_state() {
        let dir = temp("stop");
        let writer = FileWriter::start().unwrap();
        let store = PlayerDataStore::files(&dir).with_writer(writer.clone());
        let folder = dir.join("players/data");
        for uuid in [7, 8] {
            for n in [1, 2] {
                store.save_live(uuid, true, set("foreign", n));
                writer.flush();
            }
            // Reading a folder fails like a bad disk, whoever runs the test.
            let path = folder.join(format!("{}.dat", uuid_string(uuid)));
            std::fs::remove_file(&path).unwrap();
            std::fs::create_dir(&path).unwrap();
        }
        store.save_live(7, true, set("diamonds", 15));
        store.update(7, set("pearls", 1));
        store.update(8, set("pearls", 1));
        writer.flush();
        assert_eq!(writer.health().unwritten(), 2);
        store.replace_unreadable();
        assert_eq!(writer.health().unwritten(), 1, "the entries of player 8");

        let restart = PlayerDataStore::files(&dir);
        let data = restart.load(7).unwrap().unwrap();
        assert_eq!(int(&data, "diamonds"), Some(15));
        assert_eq!(int(&data, "pearls"), Some(1));
        assert_eq!(int(&data, "foreign"), Some(1), "from the older version");
        let aside = std::fs::read_dir(&folder)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.contains(".unreadable-"))
            .collect::<Vec<_>>();
        assert_eq!(aside.len(), 1);
        assert!(aside[0].starts_with(&uuid_string(7)));
        assert!(restart.load(8).is_err(), "left as it was");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A damaged file is copied before a whole state replaces it; single entries do not make a
    /// record that would be taken for the whole player.
    #[test]
    fn single_entries_never_replace_a_damaged_file() {
        let dir = temp("damaged");
        let store = PlayerDataStore::files(&dir).with_writer(FileWriter::start().unwrap());
        let folder = dir.join("players/data");
        let path = folder.join(format!("{}.dat", uuid_string(7)));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(&path, b"garbage").unwrap();
        store.update(7, set("pearls", 1));
        assert!(store.load(7).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"garbage");
        store.save_live(7, true, set("diamonds", 15));
        store.update(7, set("pearls", 1));
        let data = store.load(7).unwrap().unwrap();
        assert_eq!(
            (int(&data, "diamonds"), int(&data, "pearls")),
            (Some(15), Some(1))
        );
        let copies = std::fs::read_dir(&folder)
            .unwrap()
            .filter(|e| {
                let name = e.as_ref().unwrap().file_name();
                name.to_string_lossy().contains(".corrupted-")
            })
            .count();
        assert_eq!(copies, 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
