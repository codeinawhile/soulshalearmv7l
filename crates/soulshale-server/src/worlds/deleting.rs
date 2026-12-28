//! Deleting an extra world's files for a plugin (`soulshale.worlds.delete_world`).

use std::path::{Path, PathBuf};

use soulshale_abi::{Status, status};
use soulshale_platform::fs;
use soulshale_plugin_host::api::{Error, Result};
use soulshale_protocol::types::Uuid;
use soulshale_storage::deleted::{Taken, plain_folder};
use soulshale_storage::new_world::unfinished;
use soulshale_storage::trim::{self, trash::RunDir};

use super::{dimension_key, hidden_folders::holds_world, holds_world_settings};
use crate::dimensions::Dimensions;
use crate::global::Global;
use crate::server::VANILLA_DIMENSIONS;

pub(super) fn denied(why: impl std::fmt::Display) -> Error {
    Error::new(status::DENIED, why.to_string())
}

pub(super) fn failed(code: Status, what: &Path, e: &std::io::Error) -> Error {
    Error::new(code, format!("{}: {e}", what.display()))
}

/// Deletes the extra world `name` (as [`super::WorldSpec::name`]) of the server folder `dir` with
/// the default world `level_name`, for `plugin`: its folder and the undo stores of its trims, not
/// those of another world that had its name.
/// Refused while it is loaded or opened and while a backup reads the worlds, for the default world,
/// for a world of `[extra-worlds]` and for a folder that is not only this world's. It is gone when
/// this returns; the files are removed on a thread.
pub(crate) fn delete(
    global: &Global,
    dir: &Path,
    level_name: &str,
    name: &str,
    plugin: &str,
) -> Result<()> {
    let key = dimension_key(name).map_err(Error::invalid)?;
    let dims = &global.world.dimensions;
    refuse_fixed(dims, level_name, name, &key)?;
    // From here on nobody opens it.
    let deleting = dims.begin_delete(&key).map_err(denied)?;
    let level_dir = dir.join(level_name);
    let (base, inner) = find(dir, &level_dir, name, &key)?;
    let folder = base.join(&inner);
    check_contents(dims, &level_dir, &folder)?;
    // Refuses links in it and a world another process has; Windows moves no open file.
    drop(crate::server::lock_world(&folder).map_err(denied)?);

    let uid = super::world_uid::of_stored_world(&level_dir, &key, &folder, base == dir);
    let undo =
        undo_stores(dir, &key, uid).map_err(|e| failed(status::ERROR, &dir.join(trim::DIR), &e))?;
    let mut taken = Taken::default();
    let moved = dims.unless_copying(|| {
        // The undo stores first: they must not outlive the world. A new one of its name would
        // get the chunks back from those of older servers, which name no world.
        for undo in &undo {
            taken
                .take(dir, undo)
                .map_err(|e| failed(status::ERROR, &dir.join(undo), &e))?;
        }
        taken
            .take(&base, &inner)
            .map_err(|e| failed(status::ERROR, &folder, &e))
    });
    match moved {
        Some(Ok(())) => {}
        Some(Err(e)) => {
            if let Err(e) = taken.put_back() {
                log::error!("The undo stores of the trims of {key} are lost: {e}");
            }
            return Err(e);
        }
        None => return Err(denied("a backup reads the worlds now, try again later")),
    }
    deleting.done();
    log::info!("{plugin} deleted world {name} ({key})");
    let remove = move || {
        if let Err(e) = taken.remove() {
            log::warn!("Files of the deleted world {key} stay until the next start: {e}");
        }
    };
    if let Err(e) = soulshale_platform::thread::named("World removal".to_owned()).spawn(remove) {
        log::warn!("The files of a deleted world stay until the next start: {e}");
    }
    Ok(())
}

/// Refuses the names of worlds that are always there: those of the default world and of
/// `[extra-worlds]`.
pub(crate) fn refuse_fixed(
    dims: &Dimensions,
    level_name: &str,
    name: &str,
    key: &str,
) -> Result<()> {
    if dims.is_configured(key) {
        return Err(denied(format!(
            "world {name} is in [extra-worlds] of soulshale.toml: it would be created again at the \
             next start"
        )));
    }
    let level = Path::new(level_name)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    // With the names of its Nether and End on other servers.
    let default_names = ["", "_nether", "_the_end"].map(|end| format!("{level}{end}"));
    if VANILLA_DIMENSIONS.contains(&key)
        || default_names.iter().any(|d| d.eq_ignore_ascii_case(name))
    {
        return Err(denied(format!("{name} belongs to the default world")));
    }
    Ok(())
}

/// The folders in the server folder `dir` with the undo stores of the world `key` with the UUID
/// `uid`: the one of its name, or its runs in it when another world has some there too.
fn undo_stores(dir: &Path, key: &str, uid: u128) -> std::io::Result<Vec<PathBuf>> {
    let all = trim::trash::dimension_dir(Path::new(trim::DIR), key);
    let count = RunDir::list(&dir.join(trim::DIR), key).len();
    let own = own_runs(dir, key, uid)?;
    Ok(if own.len() == count {
        vec![all]
    } else {
        own.iter().map(|run| all.join(run.id())).collect()
    })
}

/// The trims in the server folder `dir` of the world `key` with the UUID `uid`: not those of
/// another world that had its name.
pub(super) fn own_runs(dir: &Path, key: &str, uid: u128) -> std::io::Result<Vec<RunDir>> {
    let uuid = Uuid(uid).to_string();
    let mut own = Vec::new();
    for run in RunDir::list(&dir.join(trim::DIR), key) {
        if run.is_of(&uuid)? {
            own.push(run);
        }
    }
    Ok(own)
}

/// The folder of the world `name` (key `key`), as the folder it lies in and its path there, where
/// [`super::world_folder`] finds it. Without a world there, what a creation that failed left in the
/// dimension folder.
pub(super) fn find(
    dir: &Path,
    level_dir: &Path,
    name: &str,
    key: &str,
) -> Result<(PathBuf, PathBuf)> {
    let mut places = vec![(
        level_dir.to_path_buf(),
        soulshale_storage::dimension_dir(Path::new(""), key),
    )];
    if key.starts_with("minecraft:") {
        places.push((dir.to_path_buf(), PathBuf::from(name)));
    }
    let mut found = Vec::new();
    let mut leftover = None;
    for (base, inner) in places {
        let folder = base.join(&inner);
        if !plain_folder(&base, &inner).map_err(denied)? {
            continue;
        }
        let holds = if base == dir {
            folder.join("level.dat").is_file() || holds_world_settings(&folder)
        } else {
            holds_world(&folder)
        };
        if holds {
            found.push((base, inner));
        } else if base != dir && unfinished(&folder) {
            leftover = Some((base, inner));
        }
    }
    let place = found
        .pop()
        .or(leftover)
        .ok_or_else(|| Error::not_found(format!("there is no world {name}")))?;
    if let Some(other) = found.pop() {
        return Err(denied(super::conflicting_worlds(
            &other.0.join(other.1),
            &place.0.join(place.1),
        )));
    }
    Ok(place)
}

/// Refuses a folder that holds more than its world: the default world, a loaded one or a world of
/// a key below its own (`iris:a/b` in `iris:a`).
pub(super) fn check_contents(dims: &Dimensions, level_dir: &Path, folder: &Path) -> Result<()> {
    let loaded = dims
        .worlds()
        .filter_map(|w| dims.dir(w))
        .any(|d| d.starts_with(folder));
    if loaded || level_dir.starts_with(folder) {
        return Err(denied(format!("{} holds a loaded world", folder.display())));
    }
    if let Some(other) = other_world(folder).map_err(|e| failed(status::ERROR, folder, &e))? {
        return Err(denied(format!(
            "there is another world in it: {}",
            other.display()
        )));
    }
    Ok(())
}

/// A world in a folder below the world folder `folder`, besides its own dimensions.
fn other_world(folder: &Path) -> std::io::Result<Option<PathBuf>> {
    const OWN: [&str; 5] = ["region", "entities", "poi", "data", "dimensions"];
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() || OWN.iter().any(|own| entry.file_name() == *own) {
            continue;
        }
        let inner = entry.path();
        if holds_world(&inner) || unfinished(&inner) {
            return Ok(Some(inner));
        }
        if let Some(found) = other_world(&inner)? {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

/// Removes what earlier runs left of deleted worlds in the server folder `dir`.
pub(crate) fn clear_deleted(dir: &Path, level_name: &str) {
    for base in [dir.to_path_buf(), dir.join(level_name)] {
        if let Err(e) = soulshale_storage::deleted::clear(&base) {
            log::warn!("Cannot remove the files of deleted worlds: {e}");
        }
    }
}
