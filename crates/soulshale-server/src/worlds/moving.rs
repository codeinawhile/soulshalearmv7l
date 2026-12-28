//! Giving an extra world that is not loaded another name (`soulshale.worlds.move_world`).
//!
//! Its folder stays in the place it has, one of its own or in the default world, so that goes with
//! one rename. What names the world in its files and beside them follows: the key and the inner
//! folder of its dimension, its generator choice, the UUID it keeps from before, and the undo
//! stores of its trims.
//!
//! These are several steps, so the move is noted durably in [`NOTE`] before the first one. Each
//! step can be done again, and does nothing then. A start that finds the note does all of them
//! ([`finish_move`]) before anything reads the worlds; after an error all are done the other way
//! round. So the world is whole under exactly one of its names whenever something can open it.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde_json::Value;
use soulshale_abi::status;
use soulshale_platform::fs;
use soulshale_plugin_host::api::{Error, Result};
use soulshale_protocol::types::Uuid;
use soulshale_storage::deleted::{move_folder, plain_folder};
use soulshale_storage::files;
use soulshale_storage::level_dat::LevelData;
use soulshale_storage::trim::{self, trash::RunDir};

use super::deleting::{check_contents, denied, failed, find, own_runs, refuse_fixed};
use super::{dimension_key, hidden_folders::holds_world, world_uid};
use crate::dimensions::{Deleting, Environment};
use crate::global::Global;
use crate::server::StartError;
use crate::world_setup::WorldGen;

/// In the default world's folder: the move that is under way.
const NOTE: &str = "soulshale/world-move.json";

/// Held while a world moves: there is one [`NOTE`].
static MOVES: Mutex<()> = Mutex::new(());

/// A world's name and dimension key.
#[derive(Clone, Debug)]
struct Name {
    name: String,
    key: String,
}

impl Name {
    fn new(name: &str) -> std::result::Result<Name, String> {
        Ok(Name {
            name: name.to_owned(),
            key: dimension_key(name)?,
        })
    }

    /// The path of the world's undo stores in the server folder.
    fn runs(&self) -> PathBuf {
        trim::trash::dimension_dir(Path::new(trim::DIR), &self.key)
    }
}

/// A world on its way from one name to another.
#[derive(Clone, Debug)]
struct Move {
    from: Name,
    to: Name,
    /// Its folder lies in the server folder, not among the default world's dimensions.
    own: bool,
    /// Its files have its dimension under its own key, not under one of Vanilla's.
    inner: bool,
    /// The UUID in its files, which tells its notes in [`world_uid`] from those of other worlds.
    uuid: u128,
    /// The ids of its trims and the ones they get.
    runs: BTreeMap<String, String>,
}

/// A part of a move. Done again, or without its subject, it does nothing.
#[derive(Clone, Debug)]
enum Step {
    /// The world's folder.
    Folder,
    /// The folder of its chunks, where that has its name too.
    Inner,
    /// The key of its dimension in its settings.
    Settings,
    /// Its generator choice.
    Level,
    /// The UUID it keeps from before, in its folder and in the default world's.
    Uuids,
    /// One of its trims.
    Run(String, String),
}

impl Move {
    fn steps(&self) -> Vec<Step> {
        let mut steps = vec![Step::Folder];
        if self.inner {
            steps.extend([Step::Inner, Step::Settings]);
        }
        steps.extend([Step::Level, Step::Uuids]);
        let runs = self.runs.iter();
        steps.extend(runs.map(|(from, to)| Step::Run(from.clone(), to.clone())));
        steps
    }

    /// The same move the other way round.
    fn back(&self) -> Move {
        let runs = self.runs.iter();
        Move {
            from: self.to.clone(),
            to: self.from.clone(),
            runs: runs.map(|(from, to)| (to.clone(), from.clone())).collect(),
            ..*self
        }
    }

    /// The folder the world lies in under both names, and its paths there.
    fn folders<'a>(&self, dir: &'a Path, level_dir: &'a Path) -> (&'a Path, PathBuf, PathBuf) {
        if self.own {
            return (dir, (&self.from.name).into(), (&self.to.name).into());
        }
        let inner = |name: &Name| soulshale_storage::dimension_dir(Path::new(""), &name.key);
        (level_dir, inner(&self.from), inner(&self.to))
    }

    fn step(&self, dir: &Path, level_dir: &Path, step: &Step) -> io::Result<()> {
        let (base, from, to) = self.folders(dir, level_dir);
        let folder = base.join(&to);
        let (old, new) = (self.from.key.as_str(), self.to.key.as_str());
        match step {
            Step::Folder => {
                if !move_folder(base, &from, &to)? {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("{} is gone", base.join(from).display()),
                    ));
                }
                Ok(())
            }
            Step::Inner => {
                let inner = |key| soulshale_storage::dimension_dir(Path::new(""), key);
                move_folder(&folder, &inner(old), &inner(new)).map(drop)
            }
            Step::Settings => WorldGen::rename_dimension(&folder, old, new),
            Step::Level => LevelData::rename_dimension(&folder, old, new),
            Step::Uuids => {
                world_uid::rename_kept(&folder, old, new, self.uuid)?;
                world_uid::rename_kept(level_dir, old, new, self.uuid)
            }
            Step::Run(id, new_id) => {
                let path = self.to.runs().join(new_id);
                if move_folder(dir, &self.from.runs().join(id), &path)? {
                    let run = RunDir {
                        path: dir.join(path),
                    };
                    run.rename_dimension(new)?;
                }
                Ok(())
            }
        }
    }

    /// Does all steps, then forgets the note.
    fn finish(&self, dir: &Path, level_dir: &Path) -> io::Result<()> {
        for step in self.steps() {
            self.step(dir, level_dir, &step)?;
        }
        forget(level_dir)?;
        // Only trims a crash left unfinished can still be there, or those of another world.
        trim::trash::remove_unfinished(&dir.join(trim::DIR), &self.from.key);
        let _ = fs::remove_dir(dir.join(self.from.runs()));
        Ok(())
    }

    fn note(&self, level_dir: &Path) -> io::Result<()> {
        let json = serde_json::json!({
            "about": "A world gets another name. The next start finishes that.",
            "from": self.from.name,
            "to": self.to.name,
            "own-folder": self.own,
            "own-key": self.inner,
            "uuid": Uuid(self.uuid).to_string(),
            "trims": self.runs,
        });
        let path = level_dir.join(NOTE);
        files::write_atomic(&path, &serde_json::to_vec_pretty(&json)?, false)?;
        files::sync_parent(&path)
    }

    /// The move noted in `level_dir`, if there is one.
    fn noted(level_dir: &Path) -> io::Result<Option<Move>> {
        let bytes = match files::read_limited(&level_dir.join(NOTE), files::MAX_FILE) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let json: Value = serde_json::from_slice(&bytes)?;
        let parsed = Move::parse(&json);
        parsed.map(Some).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "it does not say what to move")
        })
    }

    fn parse(json: &Value) -> Option<Move> {
        let name = |field: &str| Name::new(json.get(field)?.as_str()?).ok();
        // Folder names only: nothing outside `trim/` is touched.
        let id = |id: &str| {
            let plain = id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
            (plain && !id.is_empty()).then(|| id.to_owned())
        };
        let runs = json.get("trims")?.as_object()?.iter();
        Some(Move {
            from: name("from")?,
            to: name("to")?,
            own: json.get("own-folder")?.as_bool()?,
            inner: json.get("own-key")?.as_bool()?,
            uuid: Uuid::parse(json.get("uuid")?.as_str()?)?.0,
            runs: runs
                .map(|(from, to)| Some((id(from)?, id(to.as_str()?)?)))
                .collect::<Option<_>>()?,
        })
    }
}

fn forget(level_dir: &Path) -> io::Result<()> {
    let path = level_dir.join(NOTE);
    fs::remove_file(&path)?;
    files::sync_parent(&path)
}

/// Finishes the move of a world that a stop interrupted in the server folder `dir` with the
/// default world in `level_dir`, before anything reads the worlds.
pub(crate) fn finish_move(dir: &Path, level_dir: &Path) -> std::result::Result<(), StartError> {
    let error = |e: &io::Error| {
        StartError::Io(format!(
            "cannot finish moving a world to another name, noted in {}: {e}. Start again once that \
             is solved. Without that file the world stays half moved: it can lack its generator, its \
             UUID and its trims",
            level_dir.join(NOTE).display()
        ))
    };
    let Some(noted) = Move::noted(level_dir).map_err(|e| error(&e))? else {
        return Ok(());
    };
    let (base, from, to) = noted.folders(dir, level_dir);
    if !base.join(from).exists() && !base.join(to).exists() {
        log::warn!(
            "World {}, which was moved to {} when the server stopped, is gone",
            noted.from.name,
            noted.to.name
        );
        return forget(level_dir).map_err(|e| error(&e));
    }
    noted.finish(dir, level_dir).map_err(|e| error(&e))?;
    log::info!(
        "Finished moving world {} to {}, which a stop interrupted",
        noted.from.name,
        noted.to.name
    );
    Ok(())
}

/// Moves the extra world of the first of `names` (as [`super::WorldSpec::name`]) in the server
/// folder `dir` with the default world `level_name` to the second one, for `plugin`.
/// Refused for both names where [`super::delete`] refuses one, and when the second one is taken.
pub(crate) fn move_world(
    global: &Global,
    dir: &Path,
    level_name: &str,
    names: (&str, &str),
    plugin: &str,
) -> Result<()> {
    let level_dir = dir.join(level_name);
    let held = Held::begin(global, level_name, names)?;
    let dims = &global.world.dimensions;
    let copied = || denied("a backup reads the worlds now, try again later");
    if dims.is_copying() {
        return Err(copied());
    }
    // It may bring the files of an old version up to date: a backup that starts does not wait for
    // that, only for the move itself.
    let planned = plan(global, dir, &level_dir, &held)?;
    let done = dims.unless_copying(|| {
        let _one = MOVES.lock().unwrap_or_else(PoisonError::into_inner);
        let note = level_dir.join(NOTE);
        // Moves are done one after the other, so this one is of a move that failed.
        if note.exists() {
            return Err(denied(
                "the next start has to finish the move of another world first",
            ));
        }
        if let Err(e) = planned.note(&level_dir) {
            // Nothing has moved, so the next start must not either.
            let _ = fs::remove_file(&note);
            return Err(failed(status::ERROR, &note, &e));
        }
        Ok(planned
            .finish(dir, &level_dir)
            .map_err(|e| (e, put_back(&planned, dir, &level_dir))))
    });
    let (name, to) = names;
    match done {
        None => Err(copied()),
        Some(Err(refused)) => Err(refused),
        Some(Ok(Ok(()))) => {
            log::info!("{plugin} moved world {name} to {to} ({})", held.to.key);
            held.done();
            Ok(())
        }
        Some(Ok(Err((e, Ok(()))))) => {
            let why = format!("cannot move world {name} to {to}: {e}");
            Err(Error::new(status::ERROR, why))
        }
        Some(Ok(Err((e, Err(left))))) => {
            // Nobody opens either name before the next start has finished it.
            std::mem::forget(held);
            log::error!(
                "Cannot move world {name} to {to}: {e}. It could not be put back either: {left}. \
                 Neither name can be used until the next start, which finishes it"
            );
            let why = format!("cannot move world {name} to {to} before the next start: {e}");
            Err(Error::new(status::ERROR, why))
        }
    }
}

/// Takes the steps of `failed` back.
fn put_back(failed: &Move, dir: &Path, level_dir: &Path) -> io::Result<()> {
    let back = failed.back();
    // A stop from here on goes on with what works. Without it (a full disk) the next start tries
    // the move itself again, which leaves the world whole as well.
    if let Err(e) = back.note(level_dir) {
        log::warn!("Cannot note that a world goes back to its name: {e}");
    }
    back.finish(dir, level_dir)
}

/// Both names of a move, which nobody opens, deletes or moves meanwhile.
struct Held {
    from: Name,
    to: Name,
    keys: [Deleting; 2],
}

impl Held {
    fn begin(global: &Global, level_name: &str, (name, to): (&str, &str)) -> Result<Held> {
        let dims = &global.world.dimensions;
        let from = Name::new(name).map_err(Error::invalid)?;
        let to = Name::new(to).map_err(Error::invalid)?;
        if from.key == to.key {
            return Err(Error::invalid(format!(
                "{} and {} are the same world",
                from.name, to.name
            )));
        }
        for name in [&from, &to] {
            refuse_fixed(dims, level_name, &name.name, &name.key)?;
        }
        let inside = |inner: &Name, outer: &Name| {
            let rest = inner.key.strip_prefix(&outer.key);
            rest.is_some_and(|rest| rest.starts_with('/'))
        };
        if inside(&from, &to) || inside(&to, &from) {
            return Err(denied(format!(
                "one of {} and {} would lie in the other",
                from.key, to.key
            )));
        }
        let keys = [
            dims.begin_delete(&from.key).map_err(denied)?,
            dims.begin_delete(&to.key).map_err(denied)?,
        ];
        Ok(Held { from, to, keys })
    }

    /// Handles of the world, and of an earlier one called as it is now, are refused.
    fn done(self) {
        for key in self.keys {
            key.done();
        }
    }
}

/// What the move of the world `held` takes; refuses one that could not be opened afterwards.
fn plan(global: &Global, dir: &Path, level_dir: &Path, held: &Held) -> Result<Move> {
    let (from, to) = (&held.from, &held.to);
    let (base, inner) = find(dir, level_dir, &from.name, &from.key)?;
    let own = base == dir;
    check_free(dir, level_dir, (&to.name, &to.key), own)?;
    let folder = base.join(inner);
    check_contents(&global.world.dimensions, level_dir, &folder)?;
    // Refuses links in it and a world another process has; Windows moves no open file.
    drop(crate::server::lock_world(&folder).map_err(denied)?);

    // From here on as when it is opened, with the files of an old version brought up to date.
    let level_name = level_dir.strip_prefix(dir).unwrap_or(level_dir);
    let level_name = level_name.to_string_lossy();
    let mut place = super::world_folder(dir, &level_name, &from.name, &from.key).map_err(denied)?;
    // What is written now is synced at once.
    place.unfinished = false;
    let saved = super::saved_world(&place.path, &from.key, Environment::Normal)
        .map_err(denied)?
        .ok_or_else(|| Error::not_found(format!("there is no world {}", from.name)))?;
    let inner = check_keys(&place.path, from, to)?;
    let dimension = place.dimension_dir(&saved.files);
    let keys = (from.key.as_str(), to.key.as_str());
    let (uid, uuid) =
        world_uid::before_move(level_dir, keys, &place, &dimension).map_err(denied)?;
    let runs = own_runs(dir, &from.key, uid)
        .map_err(|e| failed(status::ERROR, &dir.join(trim::DIR), &e))?;
    Ok(Move {
        runs: new_ids(&runs, &dir.join(to.runs())),
        from: from.clone(),
        to: to.clone(),
        own,
        inner,
        uuid,
    })
}

/// Refuses the name `name` with the key `key` when there is something in either place a world of it can lie, when that
/// is in the folder of another world, and for a world with a folder of its `own` when it has a
/// namespace.
pub(super) fn check_free(
    dir: &Path,
    level_dir: &Path,
    (name, key): (&str, &str),
    own: bool,
) -> Result<()> {
    let taken = |path: &Path| Err(denied(format!("{} exists already", path.display())));
    let inner = soulshale_storage::dimension_dir(Path::new(""), key);
    if plain_folder(level_dir, &inner).map_err(denied)? {
        return taken(&level_dir.join(inner));
    }
    // `dimensions/<namespace>` holds the worlds, it is none.
    let depth = inner.components().count();
    for outer in inner.ancestors().skip(1).take(depth.saturating_sub(3)) {
        let outer = level_dir.join(outer);
        if holds_world(&outer) {
            return Err(denied(format!(
                "{name} would lie in the world in {}",
                outer.display()
            )));
        }
    }
    // A plugin's world with a namespace may still wait in the folder older versions gave it.
    let beside = match key.split_once(':') {
        Some(("minecraft", _)) | None => name.to_owned(),
        Some((namespace, path)) => {
            if own {
                return Err(denied(format!(
                    "the world has a folder of its own, which cannot be called {name}"
                )));
            }
            format!("{namespace}_{path}")
        }
    };
    let error = |e: &io::Error| failed(status::ERROR, dir, e);
    for entry in fs::read_dir(dir).map_err(|e| error(&e))? {
        let entry = entry.map_err(|e| error(&e))?;
        // One that differs in case only has the same key.
        let folder = entry.file_name();
        if folder.to_string_lossy().eq_ignore_ascii_case(&beside) {
            return taken(&entry.path());
        }
    }
    Ok(())
}

/// Whether the world in `folder` has its dimension under its own key `from`. Refuses one with
/// another dimension that would be taken for its own once it is called `to`.
fn check_keys(folder: &Path, from: &Name, to: &Name) -> Result<bool> {
    let settings = WorldGen::load(folder).map_err(denied)?;
    let settings = settings.unwrap_or_else(WorldGen::empty);
    let inner = settings.kind_of(&from.key).is_some();
    let only = !inner && settings.only_dimension().is_some();
    let nested = soulshale_storage::dimension_dir(folder, &to.key);
    if (settings.kind_of(&to.key).is_some() && !only) || (inner && nested.exists()) {
        return Err(denied(format!(
            "{} holds another dimension {}",
            folder.display(),
            to.key
        )));
    }
    Ok(inner)
}

/// The ids `runs` get in the folder `target`: their own, else the next free one of their second.
fn new_ids(runs: &[RunDir], target: &Path) -> BTreeMap<String, String> {
    let own: BTreeSet<String> = runs.iter().map(RunDir::id).collect();
    let mut taken = own.clone();
    own.into_iter()
        .map(|id| {
            let mut new = id.clone();
            let second = id.split('-').next().unwrap_or(&id);
            let mut n = 0_u32;
            while target.join(&new).exists() || (new != id && taken.contains(&new)) {
                n = n.saturating_add(1);
                new = format!("{second}-{n}");
            }
            taken.insert(new.clone());
            (id, new)
        })
        .collect()
}

/// Stops the move of `names` after `steps` steps, as a crash does; false when it has no more.
#[cfg(test)]
pub(crate) fn stop_move_after(
    global: &Global,
    dir: &Path,
    level_name: &str,
    names: (&str, &str),
    steps: usize,
) -> Result<bool> {
    let level_dir = dir.join(level_name);
    let held = Held::begin(global, level_name, names)?;
    let planned = plan(global, dir, &level_dir, &held)?;
    let all = planned.steps();
    planned.note(&level_dir).map_err(denied)?;
    for step in all.iter().take(steps) {
        planned.step(dir, &level_dir, step).map_err(denied)?;
    }
    Ok(steps < all.len())
}
