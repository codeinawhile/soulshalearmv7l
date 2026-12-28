//! `unload(true)`: worlds that leave with a joint cut in one global phase and write what the cut
//! left out on a thread of their own, while the server ticks on without them.
//!
//! The cut is one point in time of every world and player, so an item that changed worlds is on
//! one side only. Nothing changes a leaving world after it, so its own rest (light, chunks still
//! being generated, positions) may be published alone. The thread never runs plugin code and
//! never waits for the server's thread, which may wait for it ([`Server::settle_leaving`]).

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use soulshale_handover::Wait;
use soulshale_platform::time::{Duration, Instant};
use soulshale_plugin_host::GlobalWorlds;
use soulshale_storage::writer::FileWriter;
use soulshale_world::chunks::Jobs;

use super::super::super::world_thread::WorldThread;
use super::super::super::{Server, attach_world};
use super::super::snapshot;
use super::{
    ApiResult, Arc, Closing, Error, LentWorlds, NO_JOINT_SAVE, PoisonError, WorldHandle, WorldId,
    denied, status,
};
use crate::dimensions::Reserved;
use crate::world::ServerWorld;
use crate::worlds::WorldSpec;

/// How long an unload waits for a moment in which it can leave: no player or entity is between
/// two worlds, and no chunk of the world is being generated.
const LEAVE_WAIT: Duration = Duration::from_secs(10);

/// How many ticks in a row it waits for the commands that wait for their turn in another world.
/// After that it runs them itself: a plugin may send one every tick.
const COMMAND_WAIT: u32 = 5;

/// The worlds that go with a save.
#[derive(Default)]
pub(in crate::server) struct Unloads {
    asked: Vec<Asked>,
    leaving: Vec<Leaving>,
    /// How many worlds have left so far.
    left: u64,
    /// The ticks they have waited for commands ([`COMMAND_WAIT`]).
    for_commands: u32,
    /// Copies of worlds that start when no world is leaving any more.
    copies: Vec<snapshot::Request>,
    /// Told when the cut of the next leaving world is on the disk; the rest waits for the answer.
    #[cfg(test)]
    pub(in crate::server) before_rest: Option<(mpsc::Sender<()>, Receiver<()>)>,
}

/// A load of a world that goes: it opens again afterwards.
type Reopen = (WorldSpec, bool);

/// A world that waits for the moment to leave.
struct Asked {
    world: WorldId,
    generation: u32,
    until: Instant,
    reopen: Vec<Reopen>,
}

/// A world that has left and whose files are written by its thread.
struct Leaving {
    world: WorldId,
    /// Which one it is: a world may leave, open and leave again before its thread is heard.
    number: u64,
    /// Its dimension key.
    key: String,
    /// The folder it was loaded from.
    name: String,
    /// Nobody deletes it, opens it or takes its slot meanwhile.
    reserved: Reserved,
    done: Receiver<Left>,
    reopen: Vec<Reopen>,
}

/// What the thread of a leaving world gives back.
struct Left {
    /// The world itself: what plugins put into it is freed on the server's thread.
    world: Box<ServerWorld>,
    saved: Result<(), &'static str>,
}

/// A world on its way out of the global phase that takes the cut.
struct Going {
    handle: WorldHandle,
    id: WorldId,
    key: String,
    name: String,
    route: Closing,
    reserved: Reserved,
    /// The failures of its small files before this save.
    failures: u64,
}

impl Unloads {
    /// Whether a world is leaving: a backup would miss its last records.
    pub(in crate::server) fn holds_backup(&self) -> bool {
        !self.leaving.is_empty()
    }

    /// Whether the world `id` was asked to go or is leaving; it opens again with `reopen` then.
    fn open_later(&mut self, id: WorldId, reopen: &mut Option<Reopen>) -> bool {
        let asked = self.asked.iter_mut().find(|a| a.world == id);
        let list = match asked {
            Some(asked) => Some(&mut asked.reopen),
            None => (self.leaving.iter_mut().find(|l| l.world == id)).map(|l| &mut l.reopen),
        };
        let Some(list) = list else {
            return false;
        };
        list.extend(reopen.take());
        true
    }
}

impl Server {
    /// The world `id` leaves with a save as soon as it can ([`Server::unload_waiting`]).
    pub(in crate::server) fn leave_later(&mut self, id: WorldId, generation: u32) {
        self.unloads.asked.push(Asked {
            world: id,
            generation,
            until: soulshale_platform::time::now() + LEAVE_WAIT,
            reopen: Vec::new(),
        });
        self.run_in_world(id, Box::new(|w| w.chunks_mut().wind_down(true)));
    }

    /// Queues a load of the world `id` behind its unload; `false` if it is not on its way out.
    pub(in crate::server) fn open_after_leaving(
        &mut self,
        id: WorldId,
        spec: &WorldSpec,
        create: bool,
    ) -> bool {
        let closing = self.global.world.dimensions.closing(id).is_some();
        closing && (self.unloads).open_later(id, &mut Some((spec.clone(), create)))
    }

    /// Keeps the copy of a world until no world is leaving; gives it back if none is.
    pub(in crate::server) fn snapshot_after_leaving(
        &mut self,
        copy: snapshot::Request,
    ) -> Option<snapshot::Request> {
        if self.unloads.leaving.is_empty() {
            return Some(copy);
        }
        self.unloads.copies.push(copy);
        None
    }

    /// Lets the worlds asked to go leave, all those that can with one cut. Between ticks, while no
    /// earlier cut is being written.
    pub(in crate::server) fn unload_waiting(&mut self) {
        if self.unloads.asked.is_empty() {
            return;
        }
        let dims = self.global.world.dimensions.clone();
        let mut asked = std::mem::take(&mut self.unloads.asked);
        asked.retain_mut(|a| {
            let waits = dims.generation(a.world) == Some(a.generation)
                && dims.is_loaded(a.world)
                && dims.closing(a.world).is_some();
            if !waits && dims.is_loaded(a.world) {
                // Opened again, or a listener kept it.
                self.run_in_world(a.world, Box::new(|w| w.chunks_mut().wind_down(false)));
            } else if !waits {
                // A plugin's `unload_now` was faster.
                self.reopen(std::mem::take(&mut a.reopen));
            }
            waits
        });
        let mut worlds = LentWorlds::new(self);
        worlds.lend();
        let mut refused = Vec::new();
        asked.retain(|a| match worlds.removable(a.handle()) {
            Ok(_) => true,
            Err(e) => {
                refused.push((a.world, e));
                false
            }
        });
        let ready = worlds.may_leave(&asked);
        let (go, stay): (Vec<_>, Vec<_>) =
            (asked.into_iter()).partition(|a| ready.contains(&a.world));
        let going = worlds.leave(&go);
        drop(worlds);
        let now = soulshale_platform::time::now();
        for asked in stay {
            if now < asked.until && self.crashed.is_empty() {
                self.unloads.asked.push(asked);
            } else {
                refused.push((asked.world, denied(NO_JOINT_SAVE)));
            }
        }
        for (asked, left) in go.into_iter().zip(going) {
            match left {
                Ok(leaving) => self.unloads.leaving.push(Leaving {
                    reopen: asked.reopen,
                    ..leaving
                }),
                Err(e) => refused.push((asked.world, e)),
            }
        }
        for (id, e) in refused {
            dims.end_closing(id);
            self.run_in_world(id, Box::new(|w| w.chunks_mut().wind_down(false)));
            self.unload_failed(id, &e);
        }
    }

    /// Waits for the thread of the world `id` if it is leaving, and ends its unload: afterwards it
    /// is gone, with all its files written, or loaded again. Loads asked for meanwhile stay queued.
    pub(in crate::server) fn settle_leaving(&mut self, id: WorldId) {
        let Some(at) = self.unloads.leaving.iter().position(|l| l.world == id) else {
            return;
        };
        let leaving = self.unloads.leaving.swap_remove(at);
        // Its jobs neither wait for the end of the tick nor for a worker: this thread takes them.
        let executors = [&self.factory.executor, &self.factory.plugin_executor].map(Arc::clone);
        let mut told = false;
        let left = soulshale_handover::owner_wait(Wait::Unload, || {
            loop {
                match leaving.done.try_recv() {
                    Ok(left) => return Some(Some(left)),
                    Err(TryRecvError::Disconnected) => return Some(None),
                    Err(TryRecvError::Empty) => {}
                }
                if !std::mem::replace(&mut told, true) {
                    for e in &executors {
                        e.blocked(true, Jobs::Any);
                    }
                }
                if !executors.iter().any(|e| e.help(Jobs::Any)) {
                    return None;
                }
            }
        });
        if told {
            for e in &executors {
                e.blocked(false, Jobs::Any);
            }
        }
        self.end_leaving(leaving.world, &leaving.key, &leaving.name, left);
        drop(leaving.reserved);
        self.reopen(leaving.reopen);
        if self.unloads.leaving.is_empty() {
            if self.waiting_backup.is_some() {
                self.handle().run_global(Server::start_waiting_backup);
            }
            for copy in std::mem::take(&mut self.unloads.copies) {
                (self.handle()).run_global(move |server| server.snapshot_world(copy));
            }
        }
    }

    /// The thread of the world that left as `number` is done.
    fn settle_left(&mut self, number: u64) {
        let world = self.unloads.leaving.iter().find(|l| l.number == number);
        if let Some(id) = world.map(|l| l.world) {
            self.settle_leaving(id);
        }
    }

    /// [`Server::settle_leaving`] of every world, before the last save of a stop.
    pub(in crate::server) fn settle_all_leaving(&mut self) {
        while let Some(id) = self.unloads.leaving.first().map(|l| l.world) {
            self.settle_leaving(id);
        }
    }

    fn end_leaving(&mut self, id: WorldId, key: &str, name: &str, left: Option<Left>) {
        let dims = self.global.world.dimensions.clone();
        let Some(Left { mut world, saved }) = left else {
            // The cut has everything players could lose; the light and the like are made again.
            self.forget_world(id, key);
            dims.end_leaving(id, true);
            log::error!(
                "The last save of world {name} crashed after it was unloaded, keeping its folder \
                 locked"
            );
            return;
        };
        let Err(why) = saved else {
            let freed = catch_unwind(AssertUnwindSafe(|| drop(world)));
            self.forget_world(id, key);
            if freed.is_ok() {
                self.extra_locks.remove(key);
                log::info!("Unloaded world {name} ({key})");
            } else {
                log::error!("World {name} unloaded but cleanup failed, keeping the folder locked");
            }
            dims.end_leaving(id, true);
            return;
        };
        world.set_off_tick(false);
        world.chunks_mut().wind_down(false);
        world.end_chunk_requests();
        let attached = attach_world(
            &mut self.worlds,
            &self.routes,
            *world,
            &self.compute,
            &self.budget,
            &self.global,
            &self.sender,
            &self.watch,
        );
        if let Err(e) = &attached {
            log::error!("Cannot keep world {name} loaded, keeping its folder locked: {e}");
            self.forget_world(id, key);
        }
        dims.end_leaving(id, attached.is_err());
        self.unload_failed(id, &Error::new(status::ERROR, why));
    }

    /// Drops what the server keeps of the unloaded world `id` beside its lock.
    pub(in crate::server) fn forget_world(&mut self, id: WorldId, key: &str) {
        self.frame.operator.trim.close(id);
        let (gens, terrains) = (&self.factory.extra_gens, &self.factory.terrains);
        gens.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(key);
        terrains
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(key);
    }

    fn reopen(&mut self, loads: Vec<Reopen>) {
        for (spec, create) in loads {
            self.handle().run_global(move |server| {
                let key = crate::worlds::dimension_key(&spec.name).unwrap_or_default();
                server.open_requested(&spec, create, &key);
            });
        }
    }
}

impl Asked {
    fn handle(&self) -> WorldHandle {
        WorldHandle {
            index: u32::from(self.world.0),
            generation: self.generation,
        }
    }
}

impl LentWorlds<'_> {
    /// Which of the worlds `asked` can leave with a joint cut now.
    fn may_leave(&mut self, asked: &[Asked]) -> Vec<WorldId> {
        if asked.is_empty() {
            return Vec::new();
        }
        let waits = self.global.held_commands.waiting();
        if waits && self.server.unloads.for_commands < COMMAND_WAIT {
            self.server.unloads.for_commands += 1;
            return Vec::new();
        }
        self.server.unloads.for_commands = 0;
        let Ok(loaded) = self.group_worlds() else {
            return Vec::new();
        };
        let global = Arc::clone(&self.global);
        for id in loaded {
            self.visit_world(id.index(), |w| w.level_mut().load_pending_entities());
            if self
                .world(id.index())
                .is_none_or(|w| w.awaits_entities(&global))
            {
                return Vec::new();
            }
        }
        (asked.iter().map(|a| a.world))
            .filter(|id| {
                self.world(id.index())
                    .is_some_and(|w| !w.level().chunks.steps_in_flight())
            })
            .collect()
    }

    /// Asks the plugins, takes one joint cut of every world and player, and takes the worlds
    /// `asked` out of the server, whose threads write the rest. What came of each.
    fn leave(&mut self, asked: &[Asked]) -> Vec<ApiResult<Leaving>> {
        if asked.is_empty() {
            return Vec::new();
        }
        let mut going: Vec<ApiResult<(Going, _)>> = Vec::with_capacity(asked.len());
        for a in asked {
            let going_out = self.ask_to_leave(a.handle());
            going.push(going_out);
        }
        if going.iter().any(Result::is_ok) {
            // As the cut itself would run them, but ahead of the last look at the worlds.
            for id in self.server.loaded_worlds() {
                self.visit_world(id.index(), |w| w.level_mut().load_pending_entities());
            }
            self.run_held_commands();
            let loaded = self.server.loaded_worlds();
            self.unload_hidden(loaded);
        }
        // From here on no plugin runs until the worlds are out.
        let mut going: Vec<ApiResult<(Going, _)>> = (going.into_iter())
            .map(|g| {
                let (going, queue) = g?;
                self.removable(going.handle)?;
                Ok((going, queue))
            })
            .collect();
        for (going, _) in going.iter_mut().flatten() {
            if let Some(world) = self.world(going.id.index()) {
                going.failures = world.data.writes.failures();
                world.save_data();
            }
        }
        let cuts = match self.cut_for(going.iter().flatten().count()) {
            Ok(cuts) => cuts,
            Err(e) => {
                return (going.into_iter())
                    .map(|g| g.and_then(|_| Err(e.clone())))
                    .collect();
            }
        };
        // The worlds go: the worlds this callback opened are its alone from now on.
        soulshale_handover::withdraw();
        let mut cuts = cuts.into_iter();
        (going.into_iter())
            .map(|g| {
                let (going, _queue) = g?;
                let cut = cuts.next().ok_or_else(|| denied(NO_JOINT_SAVE))?;
                self.send_off(going, cut)
            })
            .collect()
    }

    /// Has the plugins hear of the unload of the world `handle` and refuse it, and then of its
    /// save. Its queue and its route are closed from here on until the result drops.
    fn ask_to_leave(&mut self, handle: WorldHandle) -> ApiResult<(Going, impl Drop + use<>)> {
        let id = self.removable(handle)?;
        let queue = self.global.plugin.plugins.close_world_queue(handle.index);
        let queue = queue.map_err(|_| denied("tasks of plugins wait for the world"))?;
        let route = Closing::begin(&self.server.routes, id)?;
        let (key, name) = self.fire_unload(id, true)?;
        let reserved = self.global.world.dimensions.reserve(&key).map_err(|e| {
            log::warn!("World {key} cannot leave: {e}");
            denied("its files are being deleted")
        })?;
        self.visit_world(id.index(), ServerWorld::fire_save);
        let going = Going {
            handle,
            id,
            key,
            name,
            route,
            reserved,
            failures: 0,
        };
        Ok((going, queue))
    }

    /// One joint cut of every world and player, and `count` receivers of whether it is on the disk.
    fn cut_for(&mut self, count: usize) -> ApiResult<Vec<Receiver<bool>>> {
        if count == 0 {
            return Ok(Vec::new());
        }
        let global = Arc::clone(&self.global);
        global.world.level.save_with_cut();
        self.wait_for_fence();
        let (begun, ready) = self.cut_worlds(|_| true);
        if ready.is_err() {
            self.finish_group(&begun);
            if let Some(j) = global.world.level.writer().journal() {
                j.request();
            }
            return Err(denied(NO_JOINT_SAVE));
        }
        let (senders, cuts): (Vec<_>, Vec<_>) = (0..count).map(|_| mpsc::channel()).unzip();
        self.publish_group(&begun, None, move |end| {
            for sender in senders {
                let _ = sender.send(end.on_disk);
            }
        });
        self.server.pending_world_saves.clear();
        Ok(cuts)
    }

    /// Takes the world of `going` out of the server and starts the thread that writes the rest of
    /// it once its `cut` is on the disk.
    fn send_off(&mut self, going: Going, cut: Receiver<bool>) -> ApiResult<Leaving> {
        let Going {
            id,
            key,
            name,
            mut route,
            reserved,
            failures,
            ..
        } = going;
        let (world, old_thread) = self.take_out(id)?;
        route.route = None;
        self.global.world.dimensions.begin_leaving(id);
        self.server.unloads.left += 1;
        let number = self.server.unloads.left;
        let (send, done) = mpsc::channel();
        let writer = self.global.world.level.writer().clone();
        let server = self.server.handle();
        let job = std::sync::Mutex::new(Some((world, old_thread, cut)));
        let job = Arc::new(job);
        let on_thread = Arc::clone(&job);
        let ended = send.clone();
        #[cfg(test)]
        let before_rest = self.server.unloads.before_rest.take();
        let run = move || {
            let taken = on_thread
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some((world, old_thread, cut)) = taken {
                #[cfg(test)]
                let cut = super::super::super::extra_worlds_tests::leaving_worlds::pause_after(
                    cut,
                    before_rest,
                );
                write_rest(world, old_thread, &cut, failures, &writer, &ended);
            }
            drop(ended);
            server.run_global(move |server| server.settle_left(number));
        };
        let short = key.strip_prefix("minecraft:").unwrap_or(&key);
        let thread = soulshale_platform::thread::named(format!("Close world {short}")).spawn(run);
        if let Err(e) = thread {
            log::error!("Cannot start the thread that closes world {name}: {e}");
            let taken = job.lock().unwrap_or_else(PoisonError::into_inner).take();
            if let Some((world, ..)) = taken {
                let saved = Err("the thread that writes it could not start");
                let _ = send.send(Left { world, saved });
            }
            let retry = self.server.handle();
            retry.run_global(move |server| server.settle_left(number));
        }
        Ok(Leaving {
            world: id,
            number,
            key,
            name,
            reserved,
            done,
            reopen: Vec::new(),
        })
    }
}

/// The thread of a leaving world: writes what its `cut` left out and gives it back through `done`.
/// A crash in it publishes nothing more and gives nothing back.
fn write_rest(
    mut world: Box<ServerWorld>,
    old_thread: Option<WorldThread>,
    cut: &Receiver<bool>,
    failures: u64,
    writer: &FileWriter,
    done: &mpsc::Sender<Left>,
) {
    if let Some(thread) = old_thread {
        // It ends on its own without its world.
        let _ = thread.handle.join();
    }
    let ran = catch_unwind(AssertUnwindSafe(|| {
        world.set_off_tick(true);
        let saved = if cut.recv() == Ok(true) {
            save_rest(&mut world, failures, writer)
        } else {
            // Without it an item could be in this world and in another one after a kill.
            Err("the joint save of the worlds failed; the log has the cause")
        };
        if saved.is_ok() {
            world.chunks_mut().release_chunks();
        }
        saved
    }));
    if let Ok(saved) = ran {
        let _ = done.send(Left { world, saved });
    }
}

/// Everything of the frozen `world` that its cut left out, written into its files.
fn save_rest(
    world: &mut ServerWorld,
    failures: u64,
    writer: &FileWriter,
) -> Result<(), &'static str> {
    world.level_mut().save_rest();
    let name = world.dimension().to_owned();
    let chunks = &mut world.level_mut().chunks;
    chunks.wait_for_commit();
    let committed = chunks.unconfirmed_commit().is_none();
    let written = committed && writer.publish_dimension(&name) && writer.barrier();
    let left = world.data.writes.pending() || world.level().chunks.outstanding_writes();
    if written && !left && world.data.writes.failures() == failures {
        return Ok(());
    }
    log::error!(
        "Cannot unload {name}, it has unsaved chunks or data:{}",
        writer.health().unsaved()
    );
    Err("some of its chunks or data could not be written")
}
