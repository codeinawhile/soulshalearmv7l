//! Persistence operations while the global owner holds every world between ticks.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, PoisonError};

use soulshale_abi::{Status, WorldHandle, status};
use soulshale_base::hash::FxHashMap;

use soulshale_command_exec::NotSaved;
use soulshale_plugin_host::api::{Error, Result as ApiResult};

use super::super::world_thread::WorldThread;
use super::{LentWorlds, WorldId, Worlds};
use crate::server::save::Taken;
use crate::server::{Route, Routes};
use crate::world::ServerWorld;

mod leaving;
pub(in crate::server) use leaving::Unloads;

/// How a joint cut ended.
#[derive(Clone, Copy)]
pub(crate) struct CutEnd {
    pub(crate) on_disk: bool,
    /// It is on the disk with everything: a cut goes on without what cannot be saved.
    pub(crate) whole: bool,
}

fn denied(why: &'static str) -> Error {
    Error::new(status::DENIED, why)
}

fn not_loaded() -> Error {
    Error::not_found("the world is not loaded")
}

/// Detach the route without holding the routing lock over callbacks or I/O.
/// Unwinding or refusing the unload restores it.
struct Closing {
    routes: Routes,
    id: WorldId,
    route: Option<Arc<Route>>,
}

impl Closing {
    fn begin(routes: &Routes, id: WorldId) -> ApiResult<Self> {
        let mut slots = routes.write().unwrap_or_else(PoisonError::into_inner);
        let slot = slots.get_mut(id.index()).ok_or_else(not_loaded)?;
        if slot.as_ref().is_none_or(|r| Arc::strong_count(r) != 1) {
            return Err(denied("another thread is just using the world"));
        }
        Ok(Self {
            routes: Arc::clone(routes),
            id,
            route: slot.take(),
        })
    }
}

impl Drop for Closing {
    fn drop(&mut self) {
        if let Some(route) = self.route.take() {
            let mut slots = self.routes.write().unwrap_or_else(PoisonError::into_inner);
            if let Some(slot) = slots.get_mut(self.id.index()) {
                *slot = Some(route);
            }
        }
    }
}

/// How many commands [`LentWorlds::run_held_commands`] runs beside those that wait: each may send
/// the next one.
const MAX_COMMANDS: usize = 1000;

/// How many commands it runs for each one that waits: a line may read in other worlds first.
const PER_COMMAND: usize = 16;

/// Why no world can be saved now: an item on its way would be in none of them.
const NO_JOINT_SAVE: &str = "the worlds cannot be saved together now: players or entities are \
                             changing worlds, or a world crashed";

impl LentWorlds<'_> {
    /// Unloads the entities of the hidden chunks of `ids` before the first of these worlds is
    /// captured ([`soulshale_game::level::Level::unload_hidden`]): every world answers the
    /// listeners' calls meanwhile. A cut that waits no longer for chunks that are still loading
    /// ([`ServerWorld::awaits_entities`]) stores what moved into them here too.
    fn unload_hidden(&mut self, ids: impl IntoIterator<Item = WorldId>) {
        if !self.lent_all || !self.server.crashed.is_empty() {
            return;
        }
        let journal = self.global.world.level.writer().journal();
        let overdue = journal.is_some_and(|j| j.overdue());
        for id in ids {
            self.visit_world(id.index(), |w| {
                w.level_mut().unload_hidden();
                if overdue {
                    w.level_mut().store_waiting_entities();
                }
            });
        }
    }

    /// Runs the commands that wait for their turn in another world, in their order: a save point
    /// that cannot wait for them has what they change too, like what their callers changed.
    /// So do the data pack functions, which come after the commands of the players' input. What
    /// handlers of a command's events changed in its world is there before the next one.
    pub(in crate::server) fn run_held_commands(&mut self) {
        if !self.lent_all || !self.server.crashed.is_empty() {
            return;
        }
        let global = Arc::clone(&self.global);
        let waiting = global.held_commands.count();
        for _ in 0..waiting
            .saturating_mul(PER_COMMAND)
            .saturating_add(MAX_COMMANDS)
        {
            let Some((world, command)) = global.held_commands.take_first() else {
                return;
            };
            self.visit_world(world.index(), |w| {
                command(w);
                w.apply_waiting_writes(&global);
            });
        }
    }

    /// The loaded worlds if a joint cut is possible now.
    fn group_worlds(&mut self) -> Result<Vec<WorldId>, NotSaved> {
        if !self.lent_all || !self.server.crashed.is_empty() {
            return Err(NotSaved::Failed);
        }
        if self
            .global
            .world
            .level
            .writer()
            .journal()
            .is_some_and(|j| j.in_transit())
        {
            return Err(NotSaved::Travelling);
        }
        let ids = self.server.loaded_worlds();
        if ids
            .iter()
            .any(|id| self.world(id.index()).is_none_or(|w| w.in_transit()))
        {
            return Err(NotSaved::Travelling);
        }
        Ok(ids)
    }

    pub(crate) fn capture_group(&mut self) -> bool {
        self.run_held_commands();
        let loaded = self.server.loaded_worlds();
        self.unload_hidden(loaded);
        let Ok(ids) = self.group_worlds() else {
            return false;
        };
        let global = Arc::clone(&self.global);
        let mut ok = true;
        for id in ids {
            ok &= self
                .world(id.index())
                .is_some_and(|w| w.capture_group(&global));
        }
        ok
    }

    /// [`LentWorlds::capture_group`] without waiting for the chunk encoding: returns the worlds
    /// whose rounds [`LentWorlds::finish_group`] must commit and why the cut is not complete.
    pub(crate) fn begin_group(&mut self) -> (Vec<WorldId>, Result<(), NotSaved>) {
        self.begin_group_of(|_| true)
    }

    fn begin_group_of(
        &mut self,
        include: impl Fn(WorldId) -> bool,
    ) -> (Vec<WorldId>, Result<(), NotSaved>) {
        self.run_held_commands();
        let loaded = self.server.loaded_worlds();
        self.unload_hidden(loaded.into_iter().filter(|id| include(*id)));
        self.cut_worlds(include)
    }

    /// The cut of [`LentWorlds::begin_group`] itself: no plugin runs in it.
    fn cut_worlds(
        &mut self,
        include: impl Fn(WorldId) -> bool,
    ) -> (Vec<WorldId>, Result<(), NotSaved>) {
        let ids = match self.group_worlds() {
            Ok(ids) => ids,
            Err(why) => return (Vec::new(), Err(why)),
        };
        let global = Arc::clone(&self.global);
        let compute = self.server.compute.clone();
        let mut ready = Ok(());
        let mut begun = Vec::with_capacity(ids.len());
        for id in ids.into_iter().filter(|id| include(*id)) {
            if self
                .world(id.index())
                .is_some_and(|w| w.begin_group(&global, &compute))
            {
                begun.push(id);
            } else {
                ready = Err(NotSaved::LoadingEntities);
            }
        }
        (begun, ready)
    }

    /// Hands the cut of [`LentWorlds::begin_group`] to the writer, which publishes it once its
    /// records are encoded and tells `done`. Until then the fence keeps later records out of it.
    /// `first`: a dimension whose files come first, and who is told once they are written.
    pub(crate) fn publish_group(
        &mut self,
        begun: &[WorldId],
        first: Option<soulshale_storage::journal::First>,
        done: impl FnOnce(CutEnd) + Send + 'static,
    ) {
        let fence = Arc::clone(&self.server.factory.save_fence);
        fence.hold();
        let drained = Arc::clone(&fence);
        let writer = self.global.world.level.writer();
        let health = writer.health().clone();
        let taken = Taken::now(&self.global, begun);
        writer.publish_when(
            move || drained.drained(),
            move || fence.release(),
            first,
            move |encoded, on_disk| {
                let whole = on_disk && encoded && health.unwritten() == 0;
                if whole {
                    taken.is_saved();
                }
                done(CutEnd { on_disk, whole });
            },
        );
        self.finish_group(begun);
    }

    /// The joint cut of the worlds `include` picks, safe from a kill when this returns. With
    /// `only` the files of that dimension are written then, those of the others follow from the
    /// journal. If that world also `leaves`, nothing writes into its folder any more.
    /// The calling thread helps to encode it.
    fn publish_group_now(
        &mut self,
        include: impl Fn(WorldId) -> bool,
        only: Option<String>,
        leaves: bool,
    ) -> Result<(), NotSaved> {
        if !self.lent_all || !self.server.crashed.is_empty() {
            return Err(NotSaved::Failed);
        }
        // Entities still read from the disk would refuse the cut, and no tick comes meanwhile.
        for id in self.server.loaded_worlds() {
            if include(id) {
                self.visit_world(id.index(), |w| w.level_mut().load_pending_entities());
            }
        }
        self.wait_for_fence();
        let (begun, ready) = self.begin_group_of(include);
        if let Err(why) = ready {
            self.finish_group(&begun);
            return Err(why);
        }
        let (send, wait) = std::sync::mpsc::channel();
        let told = send.clone();
        let first = only.map(|dimension| soulshale_storage::journal::First {
            dimension,
            leaves,
            done: Box::new(move |ok| {
                let _ = told.send(ok);
            }),
        });
        self.publish_group(&begun, first, move |end| {
            let _ = send.send(end.on_disk);
        });
        self.wait_for_fence();
        if wait.recv() == Ok(true) {
            Ok(())
        } else {
            Err(NotSaved::Failed)
        }
    }

    /// Commits the rounds of [`LentWorlds::begin_group`] (behind the cut's publication).
    pub(crate) fn finish_group(&mut self, begun: &[WorldId]) {
        for id in begun {
            if let Some(world) = self.world(id.index()) {
                world.level_mut().chunks.finish_group();
            }
        }
    }

    /// Waits until the previous cut's records are taken (see [`LentWorlds::begin_group`]) and has
    /// the worlds take back what it could not save.
    pub(crate) fn wait_for_fence(&mut self) {
        for id in self.server.loaded_worlds() {
            if let Some(world) = self.world(id.index()) {
                world.level_mut().chunks.wait_for_fence();
            }
        }
    }

    fn current(&mut self, handle: WorldHandle) -> ApiResult<WorldId> {
        let id = WorldId(u16::try_from(handle.index).map_err(|_| not_loaded())?);
        let dims = &self.global.world.dimensions;
        if !self.lent_all
            || !dims.is_loaded(id)
            || dims.generation(id) != Some(handle.generation)
            || self.world(id.index()).is_none()
        {
            return Err(not_loaded());
        }
        Ok(id)
    }

    /// Whether nothing uses the world, else what does. Its unfinished writes are no reason to
    /// refuse: [`LentWorlds::settle_writes`] ends them.
    fn removable(&mut self, handle: WorldHandle) -> ApiResult<WorldId> {
        let id = self.current(handle)?;
        let index = handle.index;
        let mut menus = self.server.remote_menus.iter();
        let why = if self.global.world.dimensions.folder(id).is_none() {
            "the default world's dimensions stay loaded"
        } else if self.server.backup_holds_worlds() {
            "a backup is running"
        } else if self.global.world.dimensions.copies_worlds() {
            "a world is being copied"
        } else if self.server.frame.operator.pregen.of(id).is_some() {
            "its chunks are being pregenerated"
        } else if menus.any(|m| m.home.index == index || m.target.index == index) {
            "a player in one world has a container of another one open"
        } else if self
            .global
            .roster
            .players
            .presences()
            .iter()
            .any(|(_, w, _)| *w == id)
        {
            "players are in the world"
        } else if self.world(id.index()).is_none_or(|w| w.occupied()) {
            "players or entities are about to arrive in it"
        } else if self.worlds_here().iter().any(|w| w.may_send_back_to(id)) {
            "an entity that left it has not arrived in its new world"
        } else {
            return Ok(id);
        };
        Err(denied(why))
    }

    /// Whether the joint cut of [`LentWorlds::save_checked`] took everything of the closing world
    /// `id` with it. Then nothing writes into its folder any more, and nobody has to wait until the
    /// writer is done with the other worlds and the players.
    fn left_with_cut(&mut self, id: WorldId) -> bool {
        let joint = self.global.world.level.writer().journal().is_some();
        joint
            && self.world(id.index()).is_some_and(|world| {
                world.level_mut().chunks.settle_cut() && !world.data.writes.pending()
            })
    }

    /// Ends every write of the closing world `id`, so that nothing touches its folder once it
    /// is unloaded: its owner may delete the folder at once. Writes under way are finished,
    /// with a save a plugin asked for before; changes no save took yet are dropped. A write
    /// that fails refuses the unload.
    fn settle_writes(&mut self, id: WorldId) -> ApiResult<()> {
        let global = Arc::clone(&self.global);
        let writer = global.world.level.writer();
        let asked = self.server.pending_world_saves.contains_key(&id);
        let world = self.world(id.index()).ok_or_else(not_loaded)?;
        // Also waits for the writer's cut under way: behind it the writer waits for no encode
        // job, so it never waits for this thread.
        world.level_mut().chunks.settle_saves(asked);
        let name = world.dimension().to_owned();
        // Its records belong to one cut with those of the other worlds or stay where they are: an
        // item can have changed worlds on ways the journal knows nothing of.
        if writer.holds_world(&name) {
            match self.publish_group_now(|other| other != id, None, false) {
                Err(NotSaved::Failed) if self.server.crashed.is_empty() => {}
                Err(_) => {
                    if let Some(j) = writer.journal() {
                        j.request();
                    }
                    return Err(denied(NO_JOINT_SAVE));
                }
                Ok(()) => {}
            }
            // The files of another world may have failed, not its own.
            if writer.holds_world(&name) {
                let unsaved = writer.health().unsaved();
                log::error!("Cannot unload {name}, its last writes failed:{unsaved}");
                return Err(denied("its last writes failed; the log has the cause"));
            }
        }
        if !writer.barrier() {
            return Err(denied("the file writer stopped"));
        }
        let world = self.world(id.index()).ok_or_else(not_loaded)?;
        if world.data.writes.pending() || world.level().chunks.outstanding_writes() {
            log::error!(
                "Cannot unload {name}, it has unsaved chunks or data:{}",
                writer.health().unsaved()
            );
            return Err(denied("some of its chunks or data could not be written"));
        }
        self.server.pending_world_saves.remove(&id);
        Ok(())
    }

    /// Refuses a save that must be on the disk at once while no joint cut is possible, and
    /// asks for one.
    fn check_joint(&mut self) -> ApiResult<()> {
        let global = Arc::clone(&self.global);
        if let Some(j) = global.world.level.writer().journal()
            && self.group_worlds().is_err()
        {
            j.request();
            return Err(denied(NO_JOINT_SAVE));
        }
        Ok(())
    }

    pub(super) fn save_checked(
        &mut self,
        handle: WorldHandle,
        flush: bool,
        unloading: bool,
    ) -> ApiResult<()> {
        let id = self.current(handle)?;
        if flush && !unloading {
            self.check_joint()?;
        }
        // The other worlds answer the listeners' reads meanwhile.
        self.visit_world(id.index(), ServerWorld::fire_save)
            .ok_or_else(not_loaded)?;
        self.unload_hidden([id]);
        if unloading {
            self.removable(handle)?;
        } else {
            self.current(handle)?;
        }
        let global = Arc::clone(&self.global);
        let level = &global.world.level;
        if flush && !unloading {
            self.check_joint()?;
        }
        let taken = Taken::now(&global, &[id]);
        let world = self.world(id.index()).ok_or_else(not_loaded)?;
        let data_errors = world.data.writes.failures();
        let level_errors = level.level_writes.failures();
        let result = catch_unwind(AssertUnwindSafe(|| {
            world.save_world(flush);
            level.save_level_dat();
        }));
        let mut ok = result.is_ok();
        if flush {
            ok &= level.writer().barrier();
            ok &= !world.data.writes.pending() && !level.level_writes.pending();
            if let Some(round) = world.level().chunks.unconfirmed_commit() {
                log::error!("Unconfirmed chunk commit {round} in {}", world.dimension());
                ok = false;
            }
            ok &= world.level().chunks.left_out().is_empty();
        }
        ok &= data_errors == world.data.writes.failures();
        let name = world.dimension().to_owned();
        if ok && level.writer().journal().is_some() {
            // Always every world: an item can have come from another one on ways the journal
            // knows nothing of (a command, block entity data).
            if flush {
                ok = self
                    .publish_group_now(|_| true, Some(name.clone()), unloading)
                    .is_ok();
                if ok {
                    self.server.pending_world_saves.clear();
                }
            } else {
                // One cut after the tick for all worlds saved until then.
                self.server
                    .pending_world_saves
                    .insert(id, handle.generation);
                if let Some(j) = level.writer().journal() {
                    j.request_explicit();
                }
            }
        }
        if !ok || level_errors != level.level_writes.failures() {
            log::error!(
                "Partial save of {name} (chunks, saved data or level.dat); retained writes will retry"
            );
            return Err(Error::new(
                status::ERROR,
                "not all of its changes could be saved; the log has the cause",
            ));
        }
        if flush && level.writer().journal().is_none() {
            taken.is_saved();
        }
        Ok(())
    }

    pub(super) fn unload_checked(&mut self, handle: WorldHandle, save: bool) -> ApiResult<()> {
        let id = self.removable(handle)?;
        let queue = self.global.plugin.plugins.close_world_queue(handle.index);
        let _queue = queue.map_err(|_| denied("tasks of plugins wait for the world"))?;
        let mut closing = Closing::begin(&self.server.routes, id)?;
        let (key, name) = self.fire_unload(id, save)?;
        self.removable(handle)?;
        if save {
            self.save_checked(handle, true, true)?;
        }
        if !save || !self.left_with_cut(id) {
            self.settle_writes(id)?;
        }
        self.removable(handle)?;
        // The world goes: the worlds this callback opened are its alone from now on.
        soulshale_handover::withdraw();
        let (world, thread) = self.take_out(id)?;
        closing.route = None;
        self.global.world.dimensions.set_loaded(id, false);
        self.server.forget_world(id, &key);
        let cleaned = catch_unwind(AssertUnwindSafe(|| {
            let joined = thread.is_none_or(|t| t.handle.join().is_ok());
            drop(world);
            joined
        }));
        if matches!(cleaned, Ok(true)) {
            self.server.extra_locks.remove(&key);
            log::info!("Unloaded world {name} ({key})");
        } else {
            log::error!("World {name} unloaded but cleanup failed, keeping the folder locked");
        }
        Ok(())
    }

    /// Fires `WORLD_UNLOAD` of the world `id`, which a plugin may refuse; its dimension key and
    /// folder.
    fn fire_unload(&mut self, id: WorldId, save: bool) -> ApiResult<(String, String)> {
        let dims = &self.global.world.dimensions;
        let key = dims.name_or_overworld(id).to_owned();
        let name = dims
            .folder(id)
            .ok_or_else(|| denied("the default world's dimensions stay loaded"))?
            .to_owned();
        let mut ev = soulshale_game::hooks::Event {
            key: key.clone(),
            text: name.clone(),
            flags: u32::from(save),
            ..soulshale_game::hooks::Event::new(soulshale_game::hooks::EventKind::WorldUnload)
        };
        let global = Arc::clone(&self.global);
        let hooks = crate::plugins::hooks_of_world(&global, id);
        // Every world here answers the listeners' calls meanwhile, the closing one too.
        soulshale_plugin_host::GlobalWorlds::hold(self, &mut || hooks.event(&mut ev));
        if ev.cancelled {
            return Err(denied("a plugin cancelled it"));
        }
        Ok((key, name))
    }

    /// Takes the world `id` out of the server, with its thread, which ends without it. Nothing
    /// refuses the unload any more, so the plugins' tasks of entities leave the world and
    /// their open chunk requests end here.
    fn take_out(&mut self, id: WorldId) -> ApiResult<(Box<ServerWorld>, Option<WorldThread>)> {
        let taken = match &mut self.server.worlds {
            Worlds::Sequential(worlds) => {
                let world = worlds
                    .get_mut(id.index())
                    .and_then(Option::take)
                    .ok_or_else(not_loaded)?;
                (Box::new(world), None)
            }
            Worlds::Parallel(threads) => {
                let slot = threads
                    .get_mut(id.index())
                    .filter(|s| s.is_some())
                    .ok_or_else(not_loaded)?;
                let mut lent = self
                    .lent
                    .get_mut(id.index())
                    .and_then(Option::take)
                    .ok_or_else(not_loaded)?;
                let world = lent.world.take().ok_or_else(not_loaded)?;
                drop(lent);
                (world, slot.take())
            }
        };
        self.global.plugin.plugins.release_world(id.0.into());
        Ok(taken)
    }

    pub(super) fn save_sessions(&mut self) -> Result<(), Status> {
        if !self.lent_all {
            return Err(status::WRONG_OWNER);
        }
        // Before the pass below: they may move players.
        self.run_held_commands();
        let global = Arc::clone(&self.global);
        let mut online = FxHashMap::default();
        for (uuid, world, session) in global.roster.players.presences() {
            if !self.server.player_store.writable(uuid.0)
                || online.insert(uuid.0, (world, session)).is_some()
            {
                return Err(status::DENIED);
            }
        }
        // No callbacks or ticks can move a player between this pass and the writes.
        for id in global.world.dimensions.worlds() {
            let world = self.world(id.index()).ok_or(status::WRONG_OWNER)?;
            let entities = &world.level().entities;
            for (entity, player) in entities.all_players() {
                let uuid = entities.store.get(entity).ok_or(status::NOT_FOUND)?.uuid();
                let (owner, session) = online.remove(&uuid).ok_or(status::DENIED)?;
                if owner != id
                    || !Arc::ptr_eq(&session, &player.connection.presence)
                    || player.connection.sink.is_closed()
                {
                    return Err(status::DENIED);
                }
            }
        }
        if !online.is_empty() {
            return Err(status::DENIED);
        }
        if global.world.level.writer().journal().is_some() {
            if !self.capture_group() {
                return Err(status::ERROR);
            }
            for id in global.world.dimensions.worlds() {
                let world = self.world(id.index()).ok_or(status::WRONG_OWNER)?;
                world.players.save_all(world.level());
            }
            let saved = global.world.level.writer().publish_now();
            return (saved && !self.server.player_store.any_waits())
                .then_some(())
                .ok_or(status::ERROR);
        }
        let mut ok = true;
        for id in global.world.dimensions.worlds() {
            let world = self.world(id.index()).ok_or(status::WRONG_OWNER)?;
            ok &= world.players.save_all_now(world.level(), &global);
        }
        ok.then_some(()).ok_or(status::ERROR)
    }
}
