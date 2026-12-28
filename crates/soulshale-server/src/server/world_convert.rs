//! What is slow before an extra world is built: its files (which format they are in, the id table
//! if it has none of this version, and with `storage.convert-world` their conversion), then the
//! server's own generator for it. For a world that loads while the server runs this happens on a
//! preparation thread ([`super::world_prep::Preparations`]), so the worlds tick on.
//!
//! The thread owns the world's folder lock and its reserved key until it hands them back with
//! the result, and it needs nothing from the server thread meanwhile. So the server thread may
//! wait for it, which only a plugin's `worlds.open` does.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};

use soulshale_datapack::LoadedPacks;
use soulshale_handover::Wait;
use soulshale_storage::WorldFormat;
use soulshale_storage::format::{self, Interrupted};
use soulshale_storage::level_dat::{GeneratorRecord, LevelData, Spawn};
use soulshale_storage::upgrade::Upgrades;

use super::{Server, StartError, WorldId, WorldLock, world_prep};
use crate::dimensions::Reserved;
use crate::world_setup::{BuiltInGenerators, MadeAhead};

/// An extra world that is being opened.
pub(super) struct Opening {
    pub(super) id: WorldId,
    pub(super) place: crate::worlds::WorldFolder,
    /// The generator and the spawn its creator gave.
    pub(super) generator: String,
    pub(super) spawn: Option<([f64; 3], [f32; 2])>,
    pub(super) new_world: bool,
    /// The generator a plugin takes it over from ([`crate::worlds::WorldSpec::replaces`]).
    pub(super) replaces: Option<String>,
    /// Nobody deletes its files until it is open.
    pub(super) reserved: Reserved,
    pub(super) lock: WorldLock,
}

/// The files of an extra world and what their conversion needs.
pub(super) struct WorldFiles {
    pub(super) config: soulshale_config::Config,
    /// The server folder.
    pub(super) dir: PathBuf,
    pub(super) place: crate::worlds::WorldFolder,
    /// The dimension whose folder has the chunks ([`crate::worlds::SavedWorld::files`]).
    pub(super) files: String,
    /// The world's dimension key and type.
    pub(super) key: String,
    pub(super) kind: String,
    pub(super) packs: Option<Arc<LoadedPacks>>,
    pub(super) world_gen: crate::world_setup::WorldGen,
    pub(super) threads: usize,
    /// A backup copies the worlds' folders now: no file changes its place.
    pub(super) copied: bool,
}

/// The files and the format they are in now.
type Settled = (WorldFiles, Result<WorldFormat, StartError>);

/// What an extra world is generated with, and what was read for it.
pub(super) struct Chosen {
    /// The name of its folder.
    pub(super) name: String,
    pub(super) format: WorldFormat,
    pub(super) upgrades: Arc<Upgrades>,
    pub(super) level_data: Option<LevelData>,
    pub(super) saved_spawn: Option<Spawn>,
    pub(super) generator: GeneratorRecord,
    /// Whether the generator is not in its `level.dat` yet.
    pub(super) store: bool,
    /// What a preparation thread made.
    pub(super) ahead: Option<MadeAhead>,
}

/// What a thread needs to make a world's generator.
pub(super) struct MakeAhead {
    pub(super) built_in: Arc<BuiltInGenerators>,
    /// The default world's tree features, when those of the world have another seed.
    pub(super) trees: Option<Arc<soulshale_game::block::TreeFeatures>>,
}

/// The slow part of opening a world that a preparation thread does next.
pub(super) enum Work {
    Files(WorldFiles),
    Generator(WorldFiles, Box<Chosen>, MakeAhead),
}

/// What came of a [`Work`].
pub(super) enum Done {
    Files(Settled),
    Generator(WorldFiles, Box<Chosen>),
}

/// What a preparation thread takes; `None` once somebody did.
type Job = Arc<Mutex<Option<(Opening, Work)>>>;

/// A world some of whose work is done on a preparation thread.
pub(super) struct Converting {
    job: Job,
    /// Whether its files, which a backup would copy, may change their place.
    moves_files: bool,
    done: Receiver<(Opening, Done)>,
}

impl std::fmt::Debug for Converting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Converting").finish_non_exhaustive()
    }
}

fn take(job: &Job) -> Option<(Opening, Work)> {
    job.lock().unwrap_or_else(PoisonError::into_inner).take()
}

impl WorldFiles {
    pub(super) fn dimension_dir(&self) -> PathBuf {
        self.place.dimension_dir(&self.files)
    }

    /// Finishes or undoes what a stopped conversion left, then converts the files if
    /// `storage.convert-world` asks for it; the format they are in now. A conversion that fails
    /// leaves the world as it was.
    pub(super) fn settle(&self) -> Result<WorldFormat, StartError> {
        let (config, dir) = (&self.config, self.dir.as_path());
        let relative = self.place.relative(dir);
        let dims = [self.dimension_dir()];
        if self.copied
            && format::has_old_names(&self.place.path, &dims)
                .map_err(|e| StartError::io(&self.place.path, &e))?
        {
            return Err(StartError::Io(
                "its files must be renamed once for this version, which cannot happen while a \
                 backup copies them; load it again when the backup is finished"
                    .into(),
            ));
        }
        let plan = self
            .place
            .write(|| crate::world_format::plan_in(config, dir, &relative, &dims))?;
        if plan.convert_to.is_none() {
            return Ok(plan.format);
        }
        let [chunks] = dims;
        if self.copied {
            let begun = format::finish_interrupted(
                dir,
                &self.place.path,
                std::slice::from_ref(&chunks),
                None,
            );
            let begun = begun.map_err(|e| StartError::io(&self.place.path, &e))?;
            if let Interrupted::Pending(_) = begun {
                return Err(StartError::Io(
                    "its conversion was interrupted and cannot go on while a backup runs; load \
                     it again when the backup is finished"
                        .into(),
                ));
            }
            log::info!(
                "World \"{relative}\" is not converted while a backup runs, but when it is \
                 loaded the next time"
            );
            return Ok(plan.format);
        }
        let info = crate::world_setup::world_info(
            self.packs.as_deref(),
            chunks,
            &self.key,
            &self.kind,
            self.world_gen.seed,
        )?;
        Ok(crate::world_format::convert_on_start(
            plan,
            config,
            dir,
            &relative,
            &[info],
            &self.world_gen,
            self.threads,
        ))
    }

    /// [`WorldFiles::settle`] with these files; a crash in it is an error.
    fn settled(self) -> Settled {
        let format = catch_unwind(AssertUnwindSafe(|| self.settle()));
        let crashed = |_| Err(StartError::Io("the conversion of its files crashed".into()));
        (self, format.unwrap_or_else(crashed))
    }
}

impl MakeAhead {
    /// Makes the generator of the world with `files`; without one the server's thread makes it, and
    /// says why it cannot.
    fn make(self, files: &WorldFiles) -> Option<MadeAhead> {
        let packs = files.packs.as_deref();
        let seed = files.world_gen.seed;
        let dir = files.dimension_dir();
        let info =
            crate::world_setup::world_info(packs, dir, &files.key, &files.kind, seed).ok()?;
        let trees = (self.trees).and_then(|t| crate::world_setup::trees_with_seed(&t, packs, seed));
        let mut made = MadeAhead::new(self.built_in, &info);
        made.trees = trees;
        Some(made)
    }
}

impl Work {
    fn run(self) -> Done {
        match self {
            Self::Files(files) => Done::Files(files.settled()),
            Self::Generator(files, mut chosen, make) => {
                let made = catch_unwind(AssertUnwindSafe(|| make.make(&files)));
                chosen.ahead = made.unwrap_or_default();
                Done::Generator(files, chosen)
            }
        }
    }
}

impl Converting {
    /// Whether a thread may be moving the world's files now.
    pub(super) fn moving(&self) -> bool {
        let job = self.job.lock().unwrap_or_else(PoisonError::into_inner);
        self.moves_files && job.is_none()
    }

    /// Has the files stay where they are because a backup copies them; `false` if a thread may
    /// be moving them already.
    pub(super) fn keep_files(&self) -> bool {
        let mut job = self.job.lock().unwrap_or_else(PoisonError::into_inner);
        match job.as_mut() {
            Some((_, Work::Files(files))) => files.copied = true,
            Some(_) => {}
            None => return !self.moves_files,
        }
        true
    }

    /// The world and what came of its work: waits for the thread that has it, or does it here
    /// when none took it yet.
    pub(super) fn wait(self) -> Result<(Opening, Done), StartError> {
        if let Some((opening, work)) = take(&self.job) {
            return Ok((opening, work.run()));
        }
        // Lends the worlds this thread has to those that wait for them meanwhile.
        soulshale_handover::owner_wait(Wait::Conversion, || match self.done.try_recv() {
            Ok(done) => Some(Ok(done)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(StartError::Io(
                "the thread that prepares it is gone".into(),
            ))),
        })
    }
}

impl Server {
    /// Has a preparation thread do the `work` of a world, then goes on opening it.
    pub(super) fn work_later(&mut self, opening: Opening, work: Work) {
        let (Work::Files(files) | Work::Generator(files, ..)) = &work;
        let key = files.key.clone();
        let (sender, done) = mpsc::channel();
        self.preparing.insert(key.clone(), opening.id);
        // Those of a new world are not in a backup before it is open.
        let moves_files = matches!(work, Work::Files(_)) && !opening.new_world;
        let job: Job = Arc::new(Mutex::new(Some((opening, work))));
        let converting = Converting {
            job: Arc::clone(&job),
            moves_files,
            done,
        };
        self.converting.insert(key.clone(), converting);
        let handle = self.handle();
        let preparing = key.clone();
        let run = move || {
            if let Some((opening, work)) = take(&job) {
                // Nobody takes it when the server is gone.
                let _ = sender.send((opening, work.run()));
            }
            handle.run_global(move |server| server.converted(&key, &job));
        };
        self.prepare_later(world_prep::Preparation {
            key: preparing,
            run: Box::new(run),
        });
    }

    /// The preparation thread is done with `job` of the world `key`: goes on opening the world
    /// unless a plugin's `worlds.open` did.
    fn converted(&mut self, key: &str, job: &Job) {
        self.preparation_ended();
        // A later load of the same world has a job of its own.
        let same = |c: &Converting| Arc::ptr_eq(&c.job, job);
        if !self.converting.get(key).is_some_and(same) {
            return;
        }
        let Some(converting) = self.converting.remove(key) else {
            return;
        };
        let opened = converting
            .wait()
            .and_then(|(opening, done)| self.open_done(opening, done, true));
        match opened {
            Ok(id) if self.global.world.dimensions.is_loaded(id) => self.announce_world(id),
            Ok(_) => {}
            Err(e) => {
                self.forget_preparation(key);
                self.load_failed(key, &e.to_string());
            }
        }
    }
}
