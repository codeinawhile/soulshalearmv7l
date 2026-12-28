//! A stop that a plugin's `disable` holds up ([`HeldUp`]), or a `disable` that never returns while
//! the server runs ([`Stuck`]): the server's thread is inside the plugin, so another one saves the
//! worlds and, in the end, ends the process.
//!
//! It takes every world for itself first ([`soulshale_handover::Slot::call`]): the ones the
//! server's thread has, which are open while the plugin runs its own code, and the ones on their
//! own threads. Only with all of them it saves the first. So the save is one point in time, as an
//! autosave is, and an item that moves between two worlds is in it once. After the last save it
//! keeps them: nothing the plugin still does changes a world.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Weak};

use soulshale_handover::Refused;
use soulshale_platform::time::Duration;
use soulshale_plugin_host::api::World;
use soulshale_plugin_host::{HeldUp, StopLimits, StuckDisable};
use soulshale_protocol::text::style;
use soulshale_storage::player_data::PlayerDataStore;
use soulshale_world::chunks::SaveFence;

use super::super::{Server, save::tell_unsaved};
use super::{tell_end, write_the_rest};
use crate::frame::Frame;
use crate::global::Global;
use crate::server::console::StopAsked;
use crate::watchdog::WatchState;
use crate::world::WorldId;

/// When a stop saves and ends without a plugin.
#[cfg(not(test))]
pub(super) const LIMITS: StopLimits = StopLimits {
    tell: Duration::from_secs(10),
    save: Duration::from_secs(30),
    end: Duration::from_mins(2),
};
#[cfg(test)]
pub(super) const LIMITS: StopLimits = StopLimits {
    tell: Duration::from_millis(200),
    save: Duration::from_millis(500),
    end: Duration::from_secs(3),
};

/// How long the save waits for the worlds: the plugin may be in a call into the server that has
/// them and does not return.
const WORLDS_WAIT: Duration = Duration::from_secs(10);

/// What the thread that saves tells.
enum Step {
    /// It waits for a world.
    Waits,
    /// It has that world.
    Holds,
    /// The save ended: whether everything is in it.
    Saved(bool),
}

/// Runs its argument on every world the save has taken.
type EachWorld<'a> = dyn FnMut(&mut dyn FnMut(&mut dyn World)) + 'a;

/// What a save needs of the server, whose thread is stuck.
#[derive(Clone)]
struct Saver {
    global: Arc<Global>,
    frame: Arc<Frame>,
    players: PlayerDataStore,
    fence: Arc<SaveFence>,
    /// After a crash no world is saved.
    crashed: bool,
}

/// What `server` does while a plugin holds up its stop.
pub(super) fn held_up(server: &Server) -> impl FnMut(HeldUp) + Send + use<> {
    let saver = Saver {
        global: Arc::clone(&server.global),
        frame: Arc::clone(&server.frame),
        players: server.player_store.clone(),
        fence: Arc::clone(&server.factory.save_fence),
        crashed: !server.crashed.is_empty(),
    };
    move |stage| match stage {
        HeldUp::Save if saver.crashed => {}
        HeldUp::Save => {
            if saver.save(false) {
                log::info!("Players and worlds are saved as they are now");
            } else {
                log::warn!("Not everything could be saved now");
            }
        }
        HeldUp::End => saver.end(0),
    }
}

impl Saver {
    /// The end of the server without its thread, with at least the exit code `least`.
    fn end(&self, least: u8) {
        let message = crate::operator::restart::kick_message(&self.frame).unwrap_or_else(|| {
            soulshale_protocol::text::Component::translatable(
                "multiplayer.disconnect.server_shutdown",
                vec![],
            )
        });
        for player in self.global.roster.players.snapshot() {
            player.sink.kick(message.clone());
        }
        let saved = !self.crashed && self.save(true);
        tell_end(&self.global, saved, &[]);
        let restart = &self.frame.operator.restart;
        let code = restart.exit_code().max(least);
        restart.end(if saved { code } else { code.max(1) });
    }

    /// Saves every world and player on a thread of its own; whether everything is saved. `last`:
    /// for good, and that thread keeps the worlds.
    fn save(&self, last: bool) -> bool {
        let (tell, told) = mpsc::channel();
        let late = Arc::new(AtomicBool::new(false));
        let (saver, given_up) = (self.clone(), Arc::clone(&late));
        let thread = soulshale_platform::thread::named("Stop save".to_owned()).spawn(move || {
            let ids: Vec<WorldId> = saver.global.world.dimensions.worlds().collect();
            saver.save_from(&ids, last, &given_up, &tell, &mut |_| {});
        });
        if let Err(e) = thread {
            log::error!("Cannot start the thread that saves: {e}");
            return false;
        }
        loop {
            let step = match told.recv() {
                Ok(Step::Waits) => told.recv_timeout(WORLDS_WAIT),
                step => step.map_err(Into::into),
            };
            match step {
                Ok(Step::Waits | Step::Holds) => {}
                Ok(Step::Saved(saved)) => return saved,
                Err(_) => break,
            }
        }
        late.store(true, Ordering::Relaxed);
        log::error!(
            "A call of the plugin into the server that does not return uses a world: all of them \
             keep their last save"
        );
        false
    }

    /// Takes the worlds `ids`, one inside the other, then saves all and the rest with them held.
    /// `taken`: runs its argument on each of the ones around.
    fn save_from(
        &self,
        ids: &[WorldId],
        last: bool,
        given_up: &AtomicBool,
        tell: &Sender<Step>,
        taken: &mut EachWorld<'_>,
    ) {
        let Some((&id, rest)) = ids.split_first() else {
            let (mut complete, mut worlds) = (true, 0);
            taken(&mut |world| {
                complete &= world.save_held(last);
                worlds += 1;
            });
            // One that is gone meanwhile was saved as it went.
            let open = self.global.world.dimensions.worlds().count();
            let saved = self.save_rest(complete && worlds >= open, last);
            let _ = tell.send(Step::Saved(saved));
            if last {
                // Until the process ends.
                loop {
                    soulshale_platform::thread::sleep(Duration::from_mins(1));
                }
            }
            return;
        };
        let Some(slot) = crate::plugins::world_slot(&self.global, id) else {
            return self.save_from(rest, last, given_up, tell, taken);
        };
        // Once: each refused try would start the wait anew.
        let _ = tell.send(Step::Waits);
        loop {
            let call = slot.handover.call(true, |world, _| {
                if given_up.load(Ordering::Relaxed) {
                    return;
                }
                let _ = tell.send(Step::Holds);
                self.save_from(rest, last, given_up, tell, &mut |each| {
                    taken(each);
                    each(world);
                });
            });
            match call {
                // The plugin's code kept the world from this thread for long.
                Err(Refused::Kept) if !given_up.load(Ordering::Relaxed) => {}
                Err(Refused::Closed) => {
                    return self.save_from(rest, last, given_up, tell, taken);
                }
                Ok(()) | Err(_) => return,
            }
        }
    }

    /// What is saved once per server, after the worlds.
    fn save_rest(&self, complete: bool, last: bool) -> bool {
        let level = &self.global.world.level;
        self.global.systems.game.save(level);
        level.save();
        let writer = level.writer();
        writer.flush();
        tell_unsaved(&self.global, &self.fence);
        if last {
            let saved = write_the_rest(&self.global, &self.players, complete);
            self.players.close();
            return saved;
        }
        let published = match writer.journal() {
            Some(journal) => complete && !journal.in_transit() && writer.publish_now(),
            None => complete,
        };
        published && writer.health().unwritten() == 0
    }
}

/// What the running server does while a plugin's `disable` keeps its thread. The plugin host has
/// it and the server has that host: no owner of either here.
struct Stuck {
    global: Weak<Global>,
    frame: Weak<Frame>,
    players: PlayerDataStore,
    fence: Arc<SaveFence>,
    watch: Arc<WatchState>,
    stop: StopAsked,
    /// `max-tick-time`.
    limit: Option<Duration>,
}

impl StuckDisable for Stuck {
    fn begins(&self) {
        self.watch.plugin_disable.store(true, Ordering::Release);
    }

    fn ended(&self) {
        if let Some(global) = self.global.upgrade()
            && self.watch.progress.load(Ordering::Relaxed) != 0
        {
            let now = global.ticking.clock.now();
            self.watch.progress.store(now, Ordering::Relaxed);
        }
        self.watch.plugin_disable.store(false, Ordering::Release);
    }

    fn tell(&self) -> Duration {
        LIMITS.tell
    }

    fn limit(&self) -> Option<Duration> {
        self.limit
    }

    fn stop_asked(&self) -> bool {
        self.stop.get()
    }

    fn end(&self) {
        let (Some(global), Some(frame)) = (self.global.upgrade(), self.frame.upgrade()) else {
            return;
        };
        log::info!("{}", style::console(style::WARNING, "Stopping server"));
        // As at the begin of a stop.
        frame.operator.copies.stop();
        global.plugin.plugins.stopping();
        global.world.level.writer().health().stop();
        let saver = Saver {
            global,
            frame,
            players: self.players.clone(),
            fence: Arc::clone(&self.fence),
            crashed: false,
        };
        // Nobody asked for the end: a service manager starts the server again, as after a hang.
        saver.end(u8::from(!self.stop.get()));
    }
}

impl Server {
    /// Has a plugin whose `disable` never returns while the server runs end it with a save.
    pub(in crate::server) fn watch_disables(&self) {
        let limit = u64::try_from(self.config.properties.max_tick_time).ok();
        let stuck = Stuck {
            global: Arc::downgrade(&self.global),
            frame: Arc::downgrade(&self.frame),
            players: self.player_store.clone(),
            fence: Arc::clone(&self.factory.save_fence),
            watch: Arc::clone(&self.watch),
            stop: self.stop_asked.clone(),
            limit: limit.filter(|&ms| ms > 0).map(Duration::from_millis),
        };
        self.global.plugin.plugins.on_stuck_disable(Box::new(stuck));
    }

    /// What ends the process, with its exit code, when the server's thread cannot return from
    /// [`Server::run`]: a plugin's `disable` never does. Called on another thread, once the
    /// worlds are saved. Default: the process exits.
    pub fn end_with(&self, end: impl FnOnce(u8) + Send + 'static) {
        self.frame.operator.restart.set_end(Box::new(end));
    }
}
