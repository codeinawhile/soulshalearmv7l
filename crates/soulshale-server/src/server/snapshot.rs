//! `soulshale.worlds.snapshot`: copies a running world to a new one while it ticks on.
//!
//! All worlds are saved together between two ticks, with the world's saved data. The file writer
//! hands the world over to the thread that copies it right after that save, before it writes
//! anything newer: first it waits until the small files are copied, then the journal keeps later
//! chunks out of the region files until those are copied too, as for a backup.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread::JoinHandle;

use soulshale_command_exec::NotSaved;
use soulshale_platform::fs;
use soulshale_plugin_host::GlobalWorlds as _;
use soulshale_storage::{deleted, world_copy, writer::FileWriter};

use super::LentWorlds;
use crate::dimensions::Copying;
use crate::server::Server;
use crate::world::{ServerWorld, WorldId};
use crate::worlds::copying::{Source, Target};

/// Disk space a copy leaves to the server, in bytes.
const KEEP_FREE: u64 = 1 << 30;

/// The running copies of worlds.
#[derive(Debug, Default)]
pub(crate) struct Copies {
    threads: Mutex<Vec<JoinHandle<()>>>,
    /// The server stops: a copy ends with its next file.
    pub(crate) stopping: Arc<AtomicBool>,
}

impl Copies {
    fn add(&self, thread: JoinHandle<()>) {
        let mut threads = self.threads.lock().unwrap_or_else(PoisonError::into_inner);
        threads.retain(|t| !t.is_finished());
        threads.push(thread);
    }

    /// The server stops: ends the copies, which leave nothing behind.
    pub(crate) fn stop(&self) {
        self.stopping.store(true, Ordering::Relaxed);
    }

    /// Waits for the copies after [`Copies::stop`].
    pub(crate) fn join(&self) {
        let threads =
            std::mem::take(&mut *self.threads.lock().unwrap_or_else(PoisonError::into_inner));
        for thread in threads {
            let _ = thread.join();
        }
    }
}

/// What the file writer hands to the copying thread behind the save.
struct Saved {
    source: Result<Source, String>,
    /// The writer goes on once this is dropped.
    _writer: mpsc::Sender<()>,
}

/// A copy that a plugin asked for.
#[derive(Debug)]
pub(crate) struct Request {
    pub(crate) world: WorldId,
    pub(crate) generation: Option<u32>,
    pub(crate) target: Target,
    /// Nobody opens a world of the copy's name meanwhile.
    pub(crate) claim: Copying,
}

impl Server {
    /// Copies the world of `request`; `WORLD_SNAPSHOT_FINISH` tells how it ended.
    pub(crate) fn snapshot_world(&mut self, request: Request) {
        // The rest of a leaving world would wait for the copy, and whoever opens that for both.
        let Some(request) = self.snapshot_after_leaving(request) else {
            return;
        };
        let Request {
            world,
            generation,
            target,
            claim,
        } = request;
        let dims = &self.global.world.dimensions;
        let source = dims.name_or_overworld(world).to_owned();
        let handle = self.handle();
        let name = target.name.clone();
        let names = (source.clone(), name.clone());
        let tell = move |copied: Result<(), String>| {
            // Its name is free or it can be opened when the plugins hear of it.
            drop(claim);
            match &copied {
                Ok(()) => log::info!("World {source} is copied to {name}"),
                Err(why) => log::warn!("Cannot copy the world {source} to {name}: {why}"),
            }
            handle.run_global(move |server| {
                let copied = copied.as_ref().copied().map_err(String::as_str);
                crate::operator::events::snapshot_finish(server, &source, &name, copied);
            });
        };
        let gone = !dims.is_loaded(world) || dims.generation(world) != generation;
        // An unload asked for since then is refused: a world is being copied.
        if gone {
            return tell(Err("the world is not loaded any more".into()));
        }
        // The backup reads the files the writer would wait for.
        if self.backup_holds_worlds() {
            return tell(Err("a backup is running".into()));
        }
        let writer = self.global.world.level.writer().clone();
        let copies = &self.frame.operator.copies;
        let (send, saved) = mpsc::channel::<Saved>();
        let (journal, stop) = (writer.clone(), Arc::clone(&copies.stopping));
        let spawned = soulshale_platform::thread::named("World copy".to_owned()).spawn(move || {
            let copied = catch_unwind(AssertUnwindSafe(|| copy(&saved, &journal, &target, &stop)));
            // A writer that waits goes on.
            drop(saved);
            tell(copied.unwrap_or_else(|_| Err("the copying crashed".into())));
        });
        match spawned {
            Ok(thread) => copies.add(thread),
            Err(e) => {
                let why = format!("no thread for it: {e}");
                log::error!("Cannot copy the world {}: {why}", names.0);
                crate::operator::events::snapshot_finish(self, &names.0, &names.1, Err(&why));
                return;
            }
        }
        let mut worlds = LentWorlds::new(self);
        worlds.lend();
        // What the plugins write in it is in the copy.
        worlds.visit_world(world.index(), ServerWorld::fire_save);
        drop(worlds);
        let taken = Arc::new(Mutex::new(None));
        let source = Arc::clone(&taken);
        self.publish_with(
            Box::new(move |worlds| {
                let found = worlds.copy_source(world);
                *source.lock().unwrap_or_else(PoisonError::into_inner) = found;
            }),
            Box::new(move |saved| {
                let source = taken.lock().unwrap_or_else(PoisonError::into_inner).take();
                let source = match saved {
                    Err(why) => Err(why.to_string()),
                    // A small file that could not be written is told there.
                    Ok(()) if writer.health().unwritten() > 0 => Err(NotSaved::Failed.to_string()),
                    Ok(()) => source.ok_or_else(|| "the world is gone or the server stops".into()),
                };
                let (keep, copied) = mpsc::channel();
                let saved = Saved {
                    source,
                    _writer: keep,
                };
                if send.send(saved).is_ok() {
                    let _ = copied.recv();
                }
            }),
        );
    }
}

impl LentWorlds<'_> {
    /// Queues the saved data of the world `id` as it is now, and what its copy needs besides.
    fn copy_source(&mut self, id: WorldId) -> Option<Source> {
        let global = Arc::clone(&self.global);
        let (level, dims) = (&global.world.level, &global.world.dimensions);
        let extra = dims.folder(id).is_some();
        let key = dims.name(id)?;
        let world = self.world(id.index())?;
        if !extra {
            // The main world's game rules, weather and clocks.
            level.save();
        }
        world.save_data();
        let own_spawn = world
            .level()
            .own_spawn
            .get()
            .map(|at| crate::worlds::spawn_at(at, key));
        let spawn = own_spawn.or_else(|| level.spawn().filter(|s| s.dimension == key));
        let gens = self.server.factory.extra_gens.lock();
        let gens = gens.unwrap_or_else(PoisonError::into_inner);
        let world_gen = if extra {
            gens.get(key)?
        } else {
            &self.server.world_gen
        };
        Some(Source {
            dir: PathBuf::clone(&*dims.dir(id)?),
            root: PathBuf::clone(&*dims.root(id)?),
            extra,
            kind: dims.kind(id)?.to_owned(),
            seed: dims.seed(id)?,
            generate_structures: world_gen.generate_structures,
            generator_json: world_gen.generator_json(key),
            generator: crate::generator_choice::choice_of(&*dims.generator(id)?),
            spawn,
            overrides: crate::worlds::level_overrides_defaults(level, global.world.values(id)),
        })
    }
}

/// Removes an unfinished copy.
struct Staged(PathBuf);

impl Drop for Staged {
    fn drop(&mut self) {
        match fs::remove_dir_all(&self.0) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                log::warn!("An unfinished copy of a world stays until the next start: {e}");
            }
            _ => {}
        }
    }
}

/// Waits for the save, then copies the world.
fn copy(
    saved: &mpsc::Receiver<Saved>,
    writer: &FileWriter,
    target: &Target,
    stop: &AtomicBool,
) -> Result<(), String> {
    let started = soulshale_platform::time::now();
    let Saved {
        source,
        _writer: held,
    } = saved.recv().map_err(|_| "the server stops".to_owned())?;
    let source = source?;
    let (dir, size) = (source.dir.clone(), world_copy::records_size(&source.dir));
    let free = fs::free_space(&target.level_dir).unwrap_or(u64::MAX);
    if free < size.saturating_add(KEEP_FREE) {
        return Err(format!(
            "too little disk space: {} free, {} to copy",
            crate::diagnostics::bytes(free),
            crate::diagnostics::bytes(size)
        ));
    }
    let staged = deleted::staging(&target.level_dir).map_err(|e| e.to_string())?;
    let staged = Staged(staged);
    let journal = writer.journal().ok_or("the worlds have no common save")?;
    journal
        .backup(|| {
            source
                .write_data(target, &staged.0, stop)
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            // From here on only the chunk records have to stay as they are.
            drop(held);
            world_copy::records(&dir, &staged.0, stop)
        })
        .and_then(|()| world_copy::finish(&staged.0, &target.folder(), stop))
        .map_err(|e| e.to_string())?;
    log::info!(
        "Copied {} ({:.1}s)",
        crate::diagnostics::bytes(size),
        started.elapsed().as_secs_f64()
    );
    Ok(())
}
