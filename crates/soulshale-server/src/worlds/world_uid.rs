//! The UUID plugins know a world by (Bukkit's `World.getUID`), kept where Paper and Spigot keep
//! it, so that a folder has the same one on every server.
//!
//! Paper 26 keeps it in the world's dimension folder, `data/paper/metadata.dat`; Spigot, and a
//! world in its own folder, which Paper takes over with it, in `<world>/uid.dat`. A world
//! without either file gets one when it loads.
//!
//! Soulshale used to derive the UUID from the dimension key ([`by_name`]) and ignored those
//! files. A world it ran last that way keeps that UUID, because the data its plugins saved
//! since then names it: without a file of Paper it is written into one, beside another UUID of
//! Paper it is noted in [`FILE`]. Which worlds those are is decided once for a world folder,
//! at the first start that reads the UUIDs ([`settle`]); that file, also an empty one, says it
//! is done.
//!
//! An extra world whose UUID is in its file says so in its `level.dat`
//! ([`LevelData::uuid_in_file`]). If the file is gone, it is a copy or another world put in its
//! place and gets a random UUID, as on Paper. A world without that mark may be one an older
//! version ran, and gets the UUID of its name.

use std::collections::BTreeMap;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use soulshale_nbt::{Compound, Tag};
use soulshale_platform::fs;
use soulshale_protocol::types::Uuid;
use soulshale_storage::level_dat::LevelData;
use soulshale_storage::{WorldLayout, files};

use crate::dimensions::Dimensions;
use crate::server::StartError;

/// Paper's saved data with a world's UUID (`PaperWorldMetadata`).
const METADATA: &str = "paper:metadata";
/// Spigot's file with a world's UUID, two big-endian longs, in the world folder.
const UID_DAT: &str = "uid.dat";
/// In a world folder: the worlds that keep the UUID Soulshale gave them before.
const FILE: &str = "soulshale-world-uuids.json";
const ABOUT: &str = "Worlds that keep the UUID plugins knew them by on Soulshale before it read \
                     Paper's. Remove a world here to give it Paper's UUID again.";

/// The UUID Soulshale derives from a dimension key: `UUID.nameUUIDFromBytes`.
pub(crate) fn by_name(key: &str) -> u128 {
    Uuid::from_name_bytes(key.as_bytes()).0
}

/// Where the UUID of a world is.
#[derive(Clone, Debug)]
pub(crate) struct UidPlace {
    /// Its dimension folder (`data/paper/metadata.dat`).
    pub(crate) dimension: PathBuf,
    /// The world folder with its `uid.dat`.
    pub(crate) world: PathBuf,
    /// Whether the world is where Paper 26 keeps it, so that `metadata.dat` counts first;
    /// otherwise `uid.dat` does. The other file is read when that one is missing.
    pub(crate) paper: bool,
}

impl UidPlace {
    /// The place of a dimension of the default world.
    pub(crate) fn of_default(
        layout: WorldLayout,
        server_dir: &Path,
        level_name: &str,
        key: &str,
    ) -> UidPlace {
        UidPlace {
            dimension: layout.dimension_dir(server_dir, level_name, key),
            world: WorldLayout::Spigot.world_dir(server_dir, level_name, key),
            paper: layout == WorldLayout::Vanilla,
        }
    }

    /// The UUID and whether it comes from the file that counts first; `None` without one.
    fn read(&self) -> io::Result<Option<(u128, bool)>> {
        for first in [true, false] {
            let found = if self.paper == first {
                read_metadata(&self.dimension)?
            } else {
                read_uid_dat(&self.world)?
            };
            if let Some(uid) = found {
                return Ok(Some((uid, first)));
            }
        }
        Ok(None)
    }

    /// Writes `uid` to the file that counts first.
    fn write(&self, uid: u128) -> io::Result<()> {
        if self.paper {
            let data = Compound::new().with("uuid", Tag::uuid(uid));
            soulshale_storage::write_saved_data(&self.dimension, METADATA, data)
        } else {
            files::write_atomic(&self.world.join(UID_DAT), &uid.to_be_bytes(), false)
        }
    }

    /// Removes the world folder of the Spigot layout when only a `uid.dat` with the UUID `uid`,
    /// which is in Paper's file too, is left of it: a world that moved out leaves no folder
    /// behind.
    fn remove_left_folder(&self, uid: u128) -> io::Result<()> {
        if !self.paper || !matches!(read_uid_dat(&self.world), Ok(Some(old)) if old == uid) {
            return Ok(());
        }
        for entry in fs::read_dir(&self.world)? {
            if entry?.file_name() != UID_DAT {
                return Ok(());
            }
        }
        fs::remove_file(self.world.join(UID_DAT))?;
        fs::remove_dir(&self.world)
    }
}

fn invalid(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{} holds no world UUID", path.display()),
    )
}

fn read_metadata(dimension: &Path) -> io::Result<Option<u128>> {
    let Some(data) = soulshale_storage::read_saved_data(dimension, METADATA)? else {
        return Ok(None);
    };
    data.get("uuid")
        .and_then(Tag::as_uuid)
        .map(Some)
        .ok_or_else(|| invalid(&soulshale_storage::saved_data_path(dimension, METADATA)))
}

fn read_uid_dat(world: &Path) -> io::Result<Option<u128>> {
    let path = world.join(UID_DAT);
    let mut file = match fs::File::open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut bytes = [0; 16];
    file.read_exact(&mut bytes).map_err(|_| invalid(&path))?;
    Ok(Some(u128::from_be_bytes(bytes)))
}

/// A world that keeps its UUID from before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Kept {
    uid: u128,
    /// The one in Paper's file: another one there is another world of that name.
    paper: u128,
}

type KeptWorlds = BTreeMap<String, Kept>;

/// The worlds `folder` notes; `None` before it was settled.
fn read_kept(folder: &Path) -> io::Result<Option<KeptWorlds>> {
    let path = folder.join(FILE);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let broken = |what: String| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{}: {what}", path.display()),
        )
    };
    let json: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|e| broken(e.to_string()))?;
    let worlds = json
        .get("worlds")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| broken("no \"worlds\"".to_owned()))?;
    let mut kept = KeptWorlds::new();
    for (key, entry) in worlds {
        let uid = |name: &str| {
            entry
                .get(name)
                .and_then(serde_json::Value::as_str)
                .and_then(Uuid::parse)
                .map(|u| u.0)
                .ok_or_else(|| broken(format!("{key} has no valid {name:?}")))
        };
        let entry = Kept {
            uid: uid("uuid")?,
            paper: uid("paper")?,
        };
        kept.insert(key.clone(), entry);
    }
    Ok(Some(kept))
}

/// Held while a world's note changes: a world can move on a plugin's thread while another one opens,
/// and both may be in the default world's file.
static CHANGES: Mutex<()> = Mutex::new(());

fn changes() -> MutexGuard<'static, ()> {
    CHANGES.lock().unwrap_or_else(PoisonError::into_inner)
}

fn write_kept(folder: &Path, kept: &KeptWorlds) -> io::Result<()> {
    let worlds: serde_json::Map<String, serde_json::Value> = kept
        .iter()
        .map(|(key, k)| {
            let entry = serde_json::json!({
                "uuid": Uuid(k.uid).to_string(),
                "paper": Uuid(k.paper).to_string(),
            });
            (key.clone(), entry)
        })
        .collect();
    let json = serde_json::json!({ "about": ABOUT, "worlds": worlds });
    let mut text = serde_json::to_vec_pretty(&json)?;
    text.push(b'\n');
    files::write_atomic(&folder.join(FILE), &text, false)
}

/// Whether Soulshale was the last server that saved the world in `folder`: Paper, Spigot and
/// Vanilla drop its own part of `level.dat` when they save it.
fn ran_here_last(folder: &Path) -> bool {
    level_is(folder, LevelData::saved_by_soulshale)
}

/// Whether Soulshale ever saved the world of `level`.
fn ran_here(level: &LevelData) -> bool {
    level.saved_by_soulshale() || level.server_brands.iter().any(|b| b == "soulshale")
}

/// Whether the `level.dat` in `folder` is one that `f` accepts.
fn level_is(folder: &Path, f: impl FnOnce(&LevelData) -> bool) -> bool {
    LevelData::read(folder).is_ok_and(|l| l.is_some_and(|l| f(&l)))
}

/// Decides, once, which of `worlds` (key, place, the folder of its `level.dat`) in the world
/// folder `folder` keep the UUID Soulshale derived from their name.
fn settle(
    folder: &Path,
    worlds: impl IntoIterator<Item = (String, UidPlace, PathBuf)>,
) -> io::Result<KeptWorlds> {
    if let Some(kept) = read_kept(folder)? {
        return Ok(kept);
    }
    let mut kept = KeptWorlds::new();
    for (key, place, level) in worlds {
        // An unreadable file is reported when the world loads.
        let Ok(Some((paper, _))) = place.read() else {
            continue;
        };
        let uid = by_name(&key);
        if uid != paper && ran_here_last(&level) {
            log::warn!(
                "World {key}: plugins keep knowing it by the UUID it had on Soulshale so far, {}, \
                 not by Paper's {}. To change that, see {}",
                Uuid(uid),
                Uuid(paper),
                folder.join(FILE).display()
            );
            kept.insert(key, Kept { uid, paper });
        }
    }
    write_kept(folder, &kept)?;
    Ok(kept)
}

/// Gives the default world's `dimensions` their UUIDs, before anything saves the world.
pub(crate) fn settle_default_world(
    layout: WorldLayout,
    server_dir: &Path,
    level_name: &str,
    dimensions: &Dimensions,
) -> Result<(), StartError> {
    let level_dir = server_dir.join(level_name);
    let place = |key: &str| UidPlace::of_default(layout, server_dir, level_name, key);
    let defaults = dimensions
        .names()
        .map(|key| (key.to_owned(), place(key), level_dir.clone()));
    let mut extra = Vec::new();
    extra_dimensions(&level_dir.join("dimensions"), "", &mut extra);
    let extra = extra
        .into_iter()
        .filter(|(key, _)| dimensions.world(key).is_none())
        .map(|(key, dir)| (key, in_dimension_folder(&dir), dir));
    let kept =
        settle(&level_dir, defaults.chain(extra)).map_err(|e| StartError::io(&level_dir, &e))?;
    let ran = level_is(&level_dir, ran_here);
    let mut taken: Vec<u128> = Vec::new();
    for (id, key, _) in dimensions.iter() {
        let mut uid = resolve(key, &place(key), &kept, ran);
        if taken.contains(&uid) {
            log::warn!(
                "World {key} has the UUID of another world in {} (a copied folder?): plugins get \
                 {} for it. Remove its data/paper/metadata.dat to give it a UUID of its own",
                level_dir.display(),
                Uuid(by_name(key))
            );
            uid = by_name(key);
        }
        taken.push(uid);
        dimensions.set_uid(id, uid);
    }
    Ok(())
}

/// The UUID of the extra world `key` that is not loaded, in the world folder `folder`; `own` when
/// that is a folder beside the default world. Without a file the one derived from its name.
pub(crate) fn of_stored_world(level_dir: &Path, key: &str, folder: &Path, own: bool) -> u128 {
    let place = UidPlace {
        paper: !own,
        ..in_dimension_folder(folder)
    };
    let Ok(Some((paper, _))) = place.read() else {
        return by_name(key);
    };
    let kept = read_kept(level_dir).ok().flatten().unwrap_or_default();
    kept_or(&kept, key, paper)
}

/// The UUID the world `key` keeps from before, else `paper`, the one in its file.
fn kept_or(kept: &KeptWorlds, key: &str, paper: u128) -> u128 {
    kept.get(key)
        .filter(|k| k.paper == paper)
        .map_or(paper, |k| k.uid)
}

fn in_dimension_folder(dir: &Path) -> UidPlace {
    UidPlace {
        dimension: dir.to_path_buf(),
        world: dir.to_path_buf(),
        paper: true,
    }
}

/// The extra worlds in dimension folders below `dir` (keys start with `prefix`): Soulshale
/// keeps a `level.dat` in them.
fn extra_dimensions(dir: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for path in entries.filter_map(Result::ok).map(|e| e.path()) {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let key = match prefix {
            "" => format!("{name}:"),
            p if p.ends_with(':') => format!("{p}{name}"),
            p => format!("{p}/{name}"),
        };
        if path.join("level.dat").is_file() {
            if soulshale_storage::valid_dimension_key(&key) {
                out.push((key, path));
            }
        } else if path.is_dir() && !path.join("region").is_dir() && !path.join("data").is_dir() {
            extra_dimensions(&path, &key, out);
        }
    }
}

/// Where the UUID of the extra world in `folder` is, whose chunks are in `dimension`.
fn extra_place(folder: &super::WorldFolder, dimension: &Path) -> UidPlace {
    if folder.direct {
        return in_dimension_folder(&folder.path);
    }
    UidPlace {
        dimension: dimension.to_path_buf(),
        world: folder.path.clone(),
        paper: false,
    }
}

/// [`of_extra_world`] of the world `from`, which exists and gets the key `to`: the UUID plugins
/// know it by, and the one in its file, which moves with its folder. Fails when it would have
/// another UUID as `to`.
pub(super) fn before_move(
    level_dir: &Path,
    (from, to): (&str, &str),
    folder: &super::WorldFolder,
    dimension: &Path,
) -> Result<(u128, u128), StartError> {
    let path = folder.path.as_path();
    let (uid, _) = of_extra_world(level_dir, from, folder, dimension, false)?;
    let stored = extra_place(folder, dimension)
        .read()
        .map_err(|e| StartError::io(path, &e))?;
    let Some((paper, true)) = stored else {
        return Err(StartError::Io(format!(
            "cannot save the UUID of the world in {}",
            path.display()
        )));
    };
    let noted = if folder.direct { level_dir } else { path };
    for (notes, counts) in [(level_dir, noted == level_dir), (path, noted == path)] {
        let kept = read_kept(notes).map_err(|e| StartError::io(notes, &e))?;
        let kept = kept.unwrap_or_default();
        if counts && kept_or(&kept, from, paper) != uid {
            return Err(StartError::Io(format!(
                "cannot read the UUID of the world in {}",
                path.display()
            )));
        }
        let own = kept.get(from).filter(|k| k.paper == paper);
        let fits = kept.get(to).is_none_or(|other| match own {
            Some(own) => own == other,
            None => other.paper != paper,
        });
        if !fits {
            return Err(StartError::Io(format!(
                "{} keeps the UUID of an earlier world {to}: remove it there if that world is gone",
                notes.join(FILE).display()
            )));
        }
    }
    Ok((uid, paper))
}

/// Gives the UUID that the world folder `folder` notes for the world `from`, whose file has
/// `paper`, to `to`; nothing without one.
pub(super) fn rename_kept(folder: &Path, from: &str, to: &str, paper: u128) -> io::Result<()> {
    let _changes = changes();
    let Some(mut kept) = read_kept(folder)? else {
        return Ok(());
    };
    if kept.get(from).is_none_or(|k| k.paper != paper) {
        return Ok(());
    }
    if let Some(entry) = kept.remove(from) {
        kept.insert(to.to_owned(), entry);
    }
    write_kept(folder, &kept)?;
    files::sync_parent(&folder.join(FILE))
}

/// The UUID of the extra world `key` in `folder`, whose chunks are in `dimension`; `new` for one
/// that is created now, and whether that UUID is in its file
/// ([`LevelData::set_uuid_in_file`]). Asked before the world is saved.
pub(crate) fn of_extra_world(
    level_dir: &Path,
    key: &str,
    folder: &super::WorldFolder,
    dimension: &Path,
    new: bool,
) -> Result<(u128, bool), StartError> {
    let path = folder.path.as_path();
    let error = |e: &io::Error| StartError::io(path, e);
    let place = extra_place(folder, dimension);
    let (place, kept) = if folder.direct {
        let kept = read_kept(level_dir).map_err(|e| StartError::io(level_dir, &e))?;
        (place, kept.unwrap_or_default())
    } else {
        let world = (key.to_owned(), place.clone(), path.to_path_buf());
        let kept = settle(path, [world]).map_err(|e| error(&e))?;
        // Paper moves the world into the default world and drops the rest of its folder.
        if let Some(entry) = kept.get(key) {
            let _changes = changes();
            let mut level = read_kept(level_dir)
                .map_err(|e| StartError::io(level_dir, &e))?
                .unwrap_or_default();
            if level.insert(key.to_owned(), *entry) != Some(*entry) {
                write_kept(level_dir, &level).map_err(|e| StartError::io(level_dir, &e))?;
            }
        }
        (place, kept)
    };
    let by_name = !new && level_is(path, |l| ran_here(l) && !l.uuid_in_file());
    let uid = folder.write(|| resolve(key, &place, &kept, by_name));
    let in_file = matches!(place.read(), Ok(Some((file, _))) if file == uid);
    Ok((uid, in_file))
}

/// The UUID of the world `key` in `place`, written there when it has none: the one derived from
/// its name when Soulshale `ran` it before without one, else a random one, as on Paper.
fn resolve(key: &str, place: &UidPlace, kept: &KeptWorlds, ran: bool) -> u128 {
    let (uid, write) = match place.read() {
        Ok(Some((paper, first))) => {
            let written = if first { Ok(()) } else { place.write(paper) };
            match written {
                Ok(()) => {
                    if let Err(e) = place.remove_left_folder(paper) {
                        log::warn!("World {key}: {}: {e}", place.world.display());
                    }
                }
                Err(e) => log::warn!("World {key}: cannot save its UUID for Paper: {e}"),
            }
            return kept_or(kept, key, paper);
        }
        Ok(None) if ran => (by_name(key), place.write(by_name(key))),
        Ok(None) => {
            let uid = random();
            (uid, place.write(uid))
        }
        Err(e) => {
            log::warn!(
                "World {key}: cannot read its UUID: {e}. Plugins get {} until the file is \
                 repaired or removed",
                Uuid(by_name(key))
            );
            return by_name(key);
        }
    };
    match write {
        Ok(()) => uid,
        // One that lasts: the next start would make up another random one.
        Err(e) => {
            log::warn!("World {key}: cannot save its UUID: {e}");
            by_name(key)
        }
    }
}

/// Gives the world in the dimension folder `dir`, a copy of another one, a UUID of its own.
pub(super) fn assign_new(dir: &Path) -> io::Result<()> {
    in_dimension_folder(dir).write(random())
}

/// `UUID.randomUUID`.
fn random() -> u128 {
    let half = || u128::from(crate::world_setup::random_seed().cast_unsigned());
    let bits = (half() << 64) | half();
    (bits & !(0xF000 << 64) & !(0xC000 << 48)) | (0x4000 << 64) | (0x8000 << 48)
}
