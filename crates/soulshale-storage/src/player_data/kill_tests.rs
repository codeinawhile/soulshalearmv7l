//! A player's file cannot be read, and the server is killed: the player's state and the worlds
//! come from the same save point, whatever the kill interrupted.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use soulshale_nbt::{Compound, List, Tag};

use super::{PlayerData, PlayerDataStore, PlayerFiles, PlayerRecordStore, uuid_string};
use crate::journal::recover;
use crate::writer::FileWriter;

const PLAYER: u128 = 7;
/// Stands for the world: its record is in the same groups.
const WORLD: u128 = 2;

fn open(base: &Path) -> (FileWriter, PlayerDataStore) {
    let level = base.join("world");
    let mut writer = FileWriter::start().unwrap();
    writer.enable_journal(base, &level);
    let files = PlayerFiles::journaled(&level, writer.journal().unwrap().clone());
    files.create_data_dir().unwrap();
    let store = PlayerDataStore::new(Arc::new(files)).with_writer(writer.clone());
    (writer, store)
}

fn set(diamonds: i32) -> impl FnOnce(&mut PlayerData) + Clone + Send + 'static {
    move |data| {
        data.other.insert("diamonds", diamonds);
    }
}

fn add_pearl(data: &mut PlayerData) {
    let mut pearls = match data.other.remove("pearls") {
        Some(Tag::List(list)) => list.0,
        _ => Vec::new(),
    };
    pearls.push(Tag::Int(1));
    data.other.insert("pearls", List(pearls));
}

fn diamonds(data: &PlayerData) -> i64 {
    data.other.get("diamonds").and_then(Tag::as_i64).unwrap()
}

fn file(base: &Path) -> PathBuf {
    (base.join("world/players/data")).join(format!("{}.dat", uuid_string(PLAYER)))
}

fn waiting(base: &Path) -> PathBuf {
    super::waiting_path(&file(base))
}

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap().map(Result::unwrap) {
        let to = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &to);
        } else {
            fs::copy(entry.path(), to).unwrap();
        }
    }
}

/// How many files next to the player's have `part` in their name.
fn aside(base: &Path, part: &str) -> usize {
    fs::read_dir(base.join("world/players/data"))
        .unwrap()
        .filter(|e| {
            let name = e.as_ref().unwrap().file_name();
            name.to_string_lossy().contains(part)
        })
        .count()
}

/// Puts `bytes` where a folder or an older version is.
fn put(path: &Path, bytes: &[u8]) {
    let _ = fs::remove_dir_all(path);
    fs::write(path, bytes).unwrap();
}

/// Kills the server of `base` now and starts it again after `change`: the diamonds of the player
/// (`None`: it cannot join) and of the world, and the player's pearls.
fn killed(base: &Path, change: impl FnOnce(&Path)) -> (Option<i64>, i64, usize) {
    let image = base.with_extension("image");
    let _ = fs::remove_dir_all(&image);
    copy(base, &image);
    change(&image);
    recover(&image, &image.join("world")).unwrap();
    let (_writer, store) = open(&image);
    let world = diamonds(&store.load(WORLD).unwrap().unwrap());
    let Ok(joined) = store.load_join(PLAYER) else {
        return (None, world, 0);
    };
    assert!(!waiting(&image).exists(), "nothing waits after a join");
    let data = joined.data.unwrap();
    let pearls = match data.other.get("pearls") {
        Some(Tag::List(list)) => list.0.len(),
        _ => 0,
    };
    (Some(diamonds(&data)), world, pearls)
}

#[test]
fn a_kill_keeps_the_state_that_waits_for_its_file() {
    let base = std::env::temp_dir().join(format!("soulshale-kill-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let (writer, store) = open(&base);
    // The two have 15 diamonds together.
    let save = |player: i32| {
        store.save_live(PLAYER, true, set(player));
        store.save_live(WORLD, true, set(15 - player));
    };
    store.joined(PLAYER, None, "Steve");
    save(10);
    assert!(writer.publish_now());
    let old = fs::read(file(&base)).unwrap();
    // Reading a folder fails like a bad disk, whoever runs the test.
    fs::remove_file(file(&base)).unwrap();
    fs::create_dir(file(&base)).unwrap();
    let readable = |image: &Path| put(&file(image), &old);

    save(15);
    store.update(PLAYER, add_pearl);
    writer.flush();
    assert_eq!(killed(&base, |_| ()), (None, 5, 0), "not saved yet");
    assert_eq!(killed(&base, readable), (Some(10), 5, 0));

    assert!(writer.publish_now());
    assert!(store.load_join(PLAYER).is_err(), "refused until a restart");
    let image = base.with_extension("image");
    assert_eq!(killed(&base, |_| ()), (Some(15), 0, 1));
    assert_eq!(aside(&image, ".dat.unreadable-"), 1);
    // The older file does not win because it can be read again.
    assert_eq!(killed(&base, readable), (Some(15), 0, 1));
    assert_eq!(aside(&image, ".dat.replaced-"), 1);
    // Killed again between the two renames of that start.
    let halfway = |image: &Path| fs::remove_dir(file(image)).unwrap();
    assert_eq!(killed(&base, halfway), (Some(15), 0, 1));
    // An older server played on with the file.
    let newer = |image: &Path| {
        fs::remove_dir(file(image)).unwrap();
        let seen = Compound::new().with("last_seen", super::now_millis() + 60_000);
        let data = Compound::new().with("diamonds", 3).with("soulshale", seen);
        let files = PlayerFiles::new(&image.join("world"));
        files.write_data(PLAYER, &data).unwrap();
    };
    assert_eq!(killed(&base, newer), (Some(3), 0, 0));
    assert_eq!(aside(&image, ".dat.replaced-"), 1);

    // The next save point has the next state, with the pearl once.
    save(14);
    assert!(writer.publish_now());
    assert_eq!(killed(&base, |_| ()), (Some(14), 1, 1));

    // The file can be read again: the waiting state goes with the save that has the newer one.
    readable(&base);
    save(13);
    writer.flush();
    assert_eq!(killed(&base, |_| ()), (Some(14), 1, 1));
    let state = fs::read(waiting(&base)).unwrap();
    fs::remove_file(waiting(&base)).unwrap();
    fs::create_dir_all(waiting(&base).join("blocked")).unwrap();
    fs::remove_file(file(&base)).unwrap();
    fs::create_dir(file(&base)).unwrap();
    assert!(!writer.publish_now(), "neither file can be changed");
    let undeleted = |image: &Path| put(&waiting(image), &state);
    let unwritten = |image: &Path| {
        undeleted(image);
        readable(image);
    };
    assert_eq!(killed(&base, unwritten), (Some(13), 2, 1));
    readable(&base);
    assert!(!writer.publish_now(), "the state cannot be deleted");
    assert_eq!(killed(&base, undeleted), (Some(13), 2, 1));
    put(&waiting(&base), &state);
    assert!(writer.publish_now());
    assert!(!waiting(&base).exists());
    assert_eq!(killed(&base, |_| ()), (Some(13), 2, 1));
    let joined = store.load_join(PLAYER).unwrap().data.unwrap();
    assert_eq!(diamonds(&joined), 13);
    drop((store, writer));
    let _ = fs::remove_dir_all(&base);
    let _ = fs::remove_dir_all(&image);
}
