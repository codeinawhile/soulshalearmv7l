//! Completion of a save across all loaded worlds.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use super::{FileWriter, Server, ServerHandle, lent::LentWorlds};
use soulshale_abi::events::event;
use soulshale_base::jcast;
use soulshale_config::VanillaOr;
use soulshale_platform::time::{Duration, Instant};
use soulshale_plugin_host::GlobalWorlds;
use soulshale_world::chunks::SaveFence;

use crate::global::Global;
use crate::world::WorldId;

/// Vanilla's autosave period in seconds of game time.
const AUTOSAVE_SECONDS: f32 = 300.0;

pub(crate) use soulshale_command_exec::{AfterSave, NotSaved};

/// How long a save somebody waits for (`save-all`, a backup) waits for a moment in which no
/// player or entity is between two worlds.
const CUT_WAIT: Duration = Duration::from_secs(10);
/// The time between two tries meanwhile.
const CUT_RETRY: Duration = Duration::from_millis(250);

/// Runs while all worlds are at the point in time of a joint cut, before it is published: the
/// small files it queues belong to that cut.
pub(crate) type AtCut = Box<dyn FnOnce(&mut LentWorlds<'_>) + Send>;

/// Who waits for a joint cut ([`Server::publish_worlds`]).
pub(super) struct WaitingSave {
    until: Instant,
    at_cut: Option<AtCut>,
    done: AfterSave,
}

impl WaitingSave {
    fn new(done: AfterSave) -> Self {
        Self {
            until: soulshale_platform::time::now() + CUT_WAIT,
            at_cut: None,
            done,
        }
    }
}

/// How many ticks in a row a joint cut waits for the commands that wait for their turn in another
/// world. After that it runs them itself: a plugin may send one every tick.
const COMMAND_WAIT: u32 = 5;

/// The saves that found no moment for a joint cut yet, and when they try again.
#[derive(Default)]
pub(super) struct WaitingSaves {
    saves: Vec<WaitingSave>,
    next: Option<Instant>,
    /// The ticks the next cut has waited for commands ([`COMMAND_WAIT`]).
    for_commands: u32,
}

/// The save points plugins asked for ([`soulshale_storage::save_points::SavePoints`]) as the
/// global owner sees them.
#[derive(Default)]
pub(super) struct AskedSaves {
    /// When the last one began.
    began: Option<Instant>,
    /// The newest one plugins were told of.
    told: u64,
}

impl WaitingSaves {
    /// Answers all of them at the stop, after the last save and before the server waits for a
    /// backup that is one of them.
    pub(super) fn answer(&mut self, saved: Result<(), NotSaved>) {
        for save in std::mem::take(&mut self.saves) {
            (save.done)(saved);
        }
    }
}

fn written(ok: bool) -> Result<(), NotSaved> {
    if ok { Ok(()) } else { Err(NotSaved::Failed) }
}

/// The worlds a save took and when, for [`crate::dimensions::Dimensions::last_save`].
pub(super) struct Taken {
    dimensions: crate::dimensions::Dimensions,
    worlds: Vec<(WorldId, u32)>,
    millis: i64,
}

impl Taken {
    /// A save takes `worlds` now.
    pub(super) fn now(global: &Global, worlds: &[WorldId]) -> Self {
        let dimensions = global.world.dimensions.clone();
        let generations = |&id: &WorldId| Some((id, dimensions.generation(id)?));
        let worlds = worlds.iter().filter_map(generations).collect();
        let millis = soulshale_platform::time::wall()
            .duration_since(soulshale_platform::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
        Taken {
            dimensions,
            worlds,
            millis,
        }
    }

    /// All of it is on the disk.
    pub(super) fn is_saved(&self) {
        for &(world, generation) in &self.worlds {
            self.dimensions.saved(world, generation, self.millis);
        }
    }
}

struct SaveDone {
    remaining: AtomicUsize,
    failed: AtomicBool,
    writer: FileWriter,
    flush: bool,
    group: Option<ServerHandle>,
    then: Mutex<Option<AfterSave>>,
    events: crate::events::Events,
    /// The worlds it saves as a whole itself; `None` where a joint cut does.
    taken: Option<Taken>,
}

impl SaveDone {
    fn world_saved(self: Arc<Self>, ok: bool) {
        if !ok {
            self.failed.store(true, Ordering::Relaxed);
        }
        if self.remaining.fetch_sub(1, Ordering::AcqRel) != 1 {
            return;
        }
        // Also when a chunk could not be saved: the others are published without it.
        if let Some(handle) = self.group.clone() {
            handle.run_global(move |server| {
                server.publish_soon(Box::new(move |saved| self.finish(saved)));
            });
            return;
        }
        // Without the chunks (`/save-off`) the players alone are written, as in Vanilla.
        self.writer.publish_players();
        if self.flush {
            self.finish(written(self.writer.barrier()));
        } else {
            // Complete behind the queued writes without blocking the tick.
            self.writer.clone().submit(move || self.finish(Ok(())));
        }
    }

    fn finish(&self, drained: Result<(), NotSaved>) {
        // A drained queue may still have files retained for retry.
        let saved = drained.and_then(|()| {
            written(!self.failed.load(Ordering::Relaxed) && self.writer.health().unwritten() == 0)
        });
        if saved.is_ok()
            && let Some(taken) = &self.taken
        {
            taken.is_saved();
        }
        let then = self
            .then
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(then) = then {
            then(saved);
        }
        if saved.is_ok() {
            self.events.saved(self.flush);
        }
    }
}

impl Server {
    /// Ticks until the next autosave (Vanilla's `computeNextAutosaveInterval`).
    pub(super) fn autosave_interval(&self) -> i64 {
        match self.config.server.autosave.interval {
            VanillaOr::Value(ticks) => i64::from(ticks),
            VanillaOr::Vanilla => {
                let tick_rate = self.global.ticking.tick_rate();
                let rate = if tick_rate.is_sprinting() {
                    1e9 / (jcast::d2f(self.average_tick_nanos) + 1.0)
                } else {
                    tick_rate.tick_rate()
                };
                jcast::f2l(rate * AUTOSAVE_SECONDS).max(100)
            }
        }
    }

    pub(super) fn autosave(&mut self) {
        self.ticks_until_autosave = self.autosave_interval();
        log::debug!("Autosave started");
        self.save_everything(false, false, None);
    }

    /// Vanilla's `saveEverything`: the players, `level.dat`, the saved data and the chunks of
    /// every world; after `/save-off` the chunks only when `force`d (the players are written
    /// without them then, so a kill can leave an item in a chest and with a player, or in
    /// neither, as in Vanilla). Each world saves between
    /// its ticks, which go on meanwhile; with `flush` the save also has the light of the blocks
    /// changed before. `then` receives the result after the chunk commits and small file writes.
    pub(crate) fn save_everything(&mut self, flush: bool, force: bool, then: Option<AfterSave>) {
        let skip_chunks = !force && !self.global.world.level.auto_save.load(Ordering::Relaxed);
        self.global.systems.game.save(&self.global.world.level);
        self.global.world.level.save();
        self.level_saved = Some(self.tick_count / self.commit_ticks());
        let loaded = self.loaded_worlds();
        let joint = self.global.world.level.writer().journal().is_some();
        let done = Arc::new(SaveDone {
            group: (!skip_chunks && joint).then(|| self.handle()),
            taken: (!skip_chunks && !joint).then(|| Taken::now(&self.global, &loaded)),
            remaining: AtomicUsize::new(loaded.len()),
            failed: AtomicBool::new(false),
            writer: self.global.world.level.writer().clone(),
            flush,
            then: Mutex::new(then),
            events: self.events.clone(),
        });
        for id in loaded {
            let done = Arc::clone(&done);
            // `then` (backups) waits until the world's save round is committed.
            self.run_in_world(
                id,
                Box::new(move |w| {
                    // The autosave writes the entities like a journal cut.
                    w.save_in_ticks(flush, skip_chunks, force);
                    w.when_saved(Box::new(move |ok| done.world_saved(ok)));
                }),
            );
        }
    }
}

impl Server {
    /// Capture the remaining changes together after the budgeted save rounds. This
    /// deliberately includes subsequent transfers, including into other worlds.
    /// Between ticks only the cut itself runs: the players' checkpoints and the chunks' capture.
    /// Their encoding and the publication follow on the pool and the writer, and the
    /// [`soulshale_world::chunks::SaveFence`] keeps every later chunk record out of this group.
    /// `done` waits up to [`CUT_WAIT`] while something is on its way between two worlds.
    pub(crate) fn publish_worlds(&mut self, done: Option<AfterSave>) {
        self.publish_for(done.map(WaitingSave::new).into_iter().collect());
    }

    /// [`Server::publish_worlds`] that does not wait for a cut still being written: its turn
    /// comes in a later tick then.
    pub(super) fn publish_after_cut(&mut self, done: AfterSave) {
        self.publish_when_free(WaitingSave::new(done));
    }

    /// [`Server::publish_worlds`], but not while a backup or the copy of a world may hold up the
    /// previous cut for minutes: the ticks must not wait for it ([`Server::publish_after_cut`]).
    pub(crate) fn publish_soon(&mut self, done: AfterSave) {
        if self.backup_running() || self.global.world.dimensions.copies_worlds() {
            self.publish_after_cut(done);
        } else {
            self.publish_worlds(Some(done));
        }
    }

    /// [`Server::publish_after_cut`] that runs `at_cut` with the cut.
    pub(crate) fn publish_with(&mut self, at_cut: AtCut, done: AfterSave) {
        self.publish_when_free(WaitingSave {
            at_cut: Some(at_cut),
            ..WaitingSave::new(done)
        });
    }

    fn publish_when_free(&mut self, save: WaitingSave) {
        if !self.factory.save_fence.holding() {
            return self.publish_for(vec![save]);
        }
        self.waiting_saves.saves.push(save);
        self.waiting_saves.next = Some(soulshale_platform::time::now());
    }

    /// Tries again for the saves that wait for a joint cut.
    fn retry_waiting_saves(&mut self) {
        let now = soulshale_platform::time::now();
        if self.waiting_saves.next.is_some_and(|next| next <= now) {
            self.waiting_saves.next = None;
            let saves = std::mem::take(&mut self.waiting_saves.saves);
            self.publish_for(saves);
        }
    }

    /// The ticks between two joint cuts (`storage.commit-interval`).
    fn commit_ticks(&self) -> u64 {
        u64::from(self.config.server.storage.commit_interval).max(1) * 20
    }

    /// The first joint cut of each commit interval takes `level.dat` and the main world's rules,
    /// time and weather with it: without them a crash would put them back to the last autosave.
    fn save_level_with_cut(&mut self) {
        let interval = Some(self.tick_count / self.commit_ticks());
        if self.level_saved != interval {
            self.level_saved = interval;
            self.global.world.level.save_with_cut();
        }
    }

    fn publish_for(&mut self, mut waiting: Vec<WaitingSave>) {
        self.save_level_with_cut();
        let writer = self.global.world.level.writer().clone();
        let global = Arc::clone(&self.global);
        let players = self.player_store.clone();
        let may_wait = self.waiting_saves.for_commands < COMMAND_WAIT;
        let mut worlds = LentWorlds::new(self);
        // The world threads have run the commands sent to them before.
        worlds.lend();
        if may_wait && global.held_commands.waiting() {
            drop(worlds);
            self.wait_for_commands(waiting);
            return;
        }
        // Rare: the previous cut is still being written (a save right after it).
        worlds.wait_for_fence();
        let asked = writer.journal().and_then(|_| writer.save_points().begin());
        let (begun, ready) = worlds.begin_group();
        if let Err(why) = ready {
            worlds.finish_group(&begun);
            if asked.is_some() {
                writer.save_points().put_off();
            }
            if let Some(j) = writer.journal() {
                j.not_ready();
                j.request();
            }
            drop(worlds);
            self.asked_began(asked);
            self.waiting_saves.for_commands = 0;
            self.wait_for_cut(waiting, why);
            return;
        }
        for at_cut in waiting.iter_mut().filter_map(|save| save.at_cut.take()) {
            at_cut(&mut worlds);
        }
        let answer = asked.map(|number| {
            let points = Arc::clone(writer.save_points());
            move |whole: bool| points.ended(number, whole && !players.any_waits())
        });
        worlds.publish_group(&begun, None, move |end| {
            if let Some(answer) = answer {
                answer(end.whole);
            }
            for save in waiting {
                (save.done)(written(end.on_disk));
            }
        });
        drop(worlds);
        self.asked_began(asked);
        self.waiting_saves.for_commands = 0;
        self.pending_world_saves.clear();
    }

    /// Commands wait for their turn in another world: the cut comes in the next tick, after them.
    fn wait_for_commands(&mut self, waiting: Vec<WaitingSave>) {
        self.waiting_saves.for_commands += 1;
        if !waiting.is_empty() {
            self.waiting_saves.saves.extend(waiting);
            self.waiting_saves.next = Some(soulshale_platform::time::now());
        } else if let Some(j) = self.global.world.level.writer().journal() {
            j.request();
        }
    }

    /// No joint cut was possible for `waiting`: they try again until their time is over. After
    /// a crash none will ever be.
    fn wait_for_cut(&mut self, waiting: Vec<WaitingSave>, why: NotSaved) {
        let now = soulshale_platform::time::now();
        for save in waiting {
            if self.crashed.is_empty() && now < save.until {
                self.waiting_saves.saves.push(save);
                self.waiting_saves.next = Some(now + CUT_RETRY);
                continue;
            }
            if self.crashed.is_empty() {
                log::warn!(
                    "Cannot save the worlds together after {} seconds: {why}. It is tried again on \
                     its own",
                    CUT_WAIT.as_secs()
                );
            }
            (save.done)(Err(why));
        }
    }

    /// Tells the owner what is not saved: the chunks left out of the saves, and again at
    /// growing intervals everything that still is not.
    pub(super) fn tell_unsaved(&self) {
        tell_unsaved(&self.global, &self.factory.save_fence);
    }

    pub(super) fn commit_transfers(&mut self, advanced: bool) {
        self.tell_unsaved();
        self.tell_asked();
        // The previous cut is still being written; requests wait for it.
        if self.factory.save_fence.holding() {
            return;
        }
        self.unload_waiting();
        self.retry_waiting_saves();
        let level = &self.global.world.level;
        let Some(j) = level.writer().journal() else {
            self.save_asked_apart();
            return;
        };
        // A save that still waits for its moment is tried again by itself.
        if self.waiting_saves.saves.is_empty() && j.take_explicit() {
            let journal = Arc::clone(j);
            // The same cut answers a request made with it.
            j.take_request();
            self.publish_worlds(Some(Box::new(move |ok| {
                if ok.is_err() {
                    journal.request_explicit();
                }
            })));
            return;
        }
        if self.waiting_saves.saves.is_empty() && !j.paused() && self.asked_due() {
            j.take_request();
            self.publish_worlds(None);
            return;
        }
        if !level.auto_save.load(Ordering::Relaxed) {
            // `ServerLevel.noSave` holds back the chunks only: who left is written alone.
            if self.crashed.is_empty() && j.take_request() {
                level.writer().publish_players();
            }
            return;
        }
        let interval = self.commit_ticks();
        if j.take_request() || (advanced && self.tick_count.is_multiple_of(interval) && j.pending())
        {
            self.publish_worlds(None);
        } else if advanced && pre_round_due(self.tick_count, interval) {
            self.start_pre_rounds();
        }
    }

    /// Whether a save point plugins asked for begins now.
    fn asked_due(&self) -> bool {
        let points = self.global.world.level.writer().save_points();
        points.wanted()
            && self.asked_saves.began.is_none_or(|began| {
                soulshale_platform::time::now().saturating_duration_since(began) >= points.pause()
            })
    }

    /// A save began, with its number if plugins wait for it.
    fn asked_began(&mut self, number: Option<u64>) {
        if number.is_some() {
            self.asked_saves.began = Some(soulshale_platform::time::now());
        }
    }

    /// Without the journal (a plugin stores the players or the chunks) there is no joint save:
    /// every world and its players are saved, and each store answers for what it took.
    fn save_asked_apart(&mut self) {
        if !self.asked_due() {
            return;
        }
        let points = Arc::clone(self.global.world.level.writer().save_points());
        let Some(number) = points.begin() else {
            return;
        };
        self.asked_began(Some(number));
        let players = self.player_store.clone();
        self.save_everything(
            false,
            true,
            Some(Box::new(move |saved| {
                points.ended(number, saved.is_ok() && !players.any_waits());
            })),
        );
    }

    /// Tells plugins once of the save points that are on disk (`PLAYERS_SAVED`).
    fn tell_asked(&mut self) {
        let upto = self.global.world.level.writer().save_points().on_disk();
        if upto > self.asked_saves.told {
            self.asked_saves.told = upto;
            if self.global.plugin.plugins.wants(event::PLAYERS_SAVED) {
                self.fire_global(|plugins| plugins.players_saved(upto));
            }
        }
    }

    /// Starts a save round in every loaded world ahead of the next cut, full chunks first: the
    /// ticks' remaining time captures what changed so far, and the cut captures only what
    /// changed since. Their records join the cut's group like every record written before it.
    pub(super) fn start_pre_rounds(&mut self) {
        for id in self.loaded_worlds() {
            self.run_in_world(
                id,
                Box::new(|w| {
                    let level = w.level_mut();
                    level.chunks.start_save_round_full_first();
                    level.start_record_round();
                }),
            );
        }
    }
}

/// Ticks between the save rounds ahead of a cut ([`Server::start_pre_rounds`]), and in the
/// last [`PRE_ROUND_TICKS`] before it.
const PRE_ROUND_TICKS: u64 = 100;
const LAST_PRE_ROUND_TICKS: u64 = 20;

/// Whether a save round starts ahead of the cut due every `interval` ticks: every
/// [`PRE_ROUND_TICKS`] in the half of the interval before it, every [`LAST_PRE_ROUND_TICKS`]
/// close to it, so the cut captures about one second of changes.
fn pre_round_due(tick: u64, interval: u64) -> bool {
    let left = interval - tick % interval;
    let step = if left <= PRE_ROUND_TICKS {
        LAST_PRE_ROUND_TICKS
    } else {
        PRE_ROUND_TICKS
    };
    left < interval && left <= interval / 2 && left.is_multiple_of(step)
}

/// Tells the storage health which chunks the saves left out, and the owner what is unsaved.
pub(super) fn tell_unsaved(global: &Global, fence: &SaveFence) {
    let health = global.world.level.writer().health();
    for (world, chunks, reason) in fence.take_left_out() {
        let reason = std::io::Error::new(std::io::ErrorKind::InvalidData, reason);
        health.report(&format!("chunks of {world}"), chunks, Some(&reason));
    }
    health.remind();
}

#[cfg(test)]
mod tests {
    #[test]
    fn pre_rounds_run_in_the_half_interval_before_a_cut() {
        let due: Vec<u64> = (0..1200)
            .filter(|&t| super::pre_round_due(t, 600))
            .collect();
        assert_eq!(
            due,
            [
                300, 400, 500, 520, 540, 560, 580, 900, 1000, 1100, 1120, 1140, 1160, 1180
            ]
        );
        assert!(!(0..100).any(|t| super::pre_round_due(t, 20)));
    }
}
