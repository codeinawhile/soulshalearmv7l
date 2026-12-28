//! The plugins' last `disable`, as the server stops, and what holds it up.
//!
//! A plugin's `disable` may never return, and the worlds are saved after it: plugins still change
//! them there. So a thread watches the calls ([`Watch`]). It names the plugin early, has the
//! server save again and again while they go on, and once one plugin made no progress for long the
//! server ends without it. Until then nothing is cut off: a plugin may write its data for as long
//! as it needs within that limit, and the plugins of a hosting plugin have it each.
//!
//! While the server runs, a `disable` is watched in the same way ([`Inner::watch_disable`]). It
//! runs on the server's thread with every world open to it, and a thread cannot be taken out of a
//! plugin's code: nothing can tick beside it. So a server that does not get it back saves and ends
//! ([`StuckDisable`]). It saves only then: a `disable` that returns costs nothing more.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use soulshale_abi::Status;
use soulshale_handover::{PollingWait, Wait};
use soulshale_platform::time::{Duration, Instant, now};

use crate::serial_lock::SerialLock;
use crate::{GlobalWorlds, Inner, Plugin, PluginHost, api, crash, hang_report};

/// How long a stop waits for a serialized plugin whose running call keeps its lock.
const LOCK_WAIT: Duration = Duration::from_secs(10);

/// The same once one plugin did not come free: the worlds still wait to be saved.
const LOCK_WAIT_NEXT: Duration = Duration::from_secs(1);

/// How long a `disable` in the running server takes before the console names the plugin, where
/// the server does not say. Under Miri even a quick `disable` takes longer than the tests' time.
const TELL: Duration = if cfg!(all(test, not(miri))) {
    Duration::from_millis(100)
} else {
    Duration::from_secs(10)
};

/// What the server has to do while a plugin's `disable` holds up its stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeldUp {
    /// Save everything as it is now. The plugin goes on, and may still change the worlds.
    Save,
    /// Save everything and end the process: the plugin is not waited for any more, and
    /// [`PluginHost::disable_all_watched`] does not return.
    End,
}

/// When a stop does something about a plugin that is still being disabled.
#[derive(Clone, Copy, Debug)]
pub struct StopLimits {
    /// The console names the plugin.
    pub tell: Duration,
    /// Everything is saved ([`HeldUp::Save`]), each time this long into the stop.
    pub save: Duration,
    /// The server ends without the plugin ([`HeldUp::End`]).
    pub end: Duration,
}

impl Default for StopLimits {
    fn default() -> Self {
        StopLimits {
            tell: Duration::from_secs(10),
            save: Duration::from_secs(30),
            end: Duration::from_mins(2),
        }
    }
}

/// What the running server does while a plugin's `disable` keeps its thread.
pub trait StuckDisable: Send + Sync {
    /// A `disable` begins. It has its own limit until [`StuckDisable::ended`].
    fn begins(&self);
    /// It returned.
    fn ended(&self);
    /// How long it takes before the console names the plugin.
    fn tell(&self) -> Duration;
    /// How long the server waits for one plugin; `None`: without limit.
    fn limit(&self) -> Option<Duration>;
    /// Whether the server was asked to stop: it waits no longer than [`StuckDisable::tell`] then.
    fn stop_asked(&self) -> bool;
    /// Saves everything and ends the process, on a thread of its own. The plugin keeps the
    /// server's thread, and no plugin is called any more.
    fn end(&self);
}

/// Whose `disable` it is.
#[derive(Clone)]
struct Who {
    local: u32,
    id: String,
    /// The plugin it was asked to turn off, for a plugin that manages others.
    managed: Option<String>,
}

impl Who {
    fn of(plugin: &Plugin) -> Who {
        Who {
            local: plugin.local,
            id: plugin.id().to_owned(),
            managed: None,
        }
    }

    /// Who holds up the server, and how many plugins its plugin still hosts.
    fn at(&self, inner: &Inner) -> (String, usize) {
        match &self.managed {
            Some(name) => (format!("Plugin {name} (run by {})", self.id), 0),
            None => inner.being_disabled(self.local, &self.id),
        }
    }
}

/// When [`Watch::watch`] does something, and what it tells.
struct Rules<'a> {
    tell: Duration,
    save: Option<Duration>,
    /// Whether a plugin that takes this long is left behind.
    over: &'a dyn Fn(Duration) -> bool,
    /// What the server does about it, for the console.
    then: &'a str,
}

/// A `disable` that runs.
struct Running {
    who: Who,
    since: Instant,
    /// Tells the calls apart.
    call: u64,
    /// The server ends without it: its thread must not go on.
    left: bool,
}

#[derive(Default)]
struct State {
    running: Option<Running>,
    calls: u64,
    finished: bool,
}

/// The `disable` that runs now, shared by the thread that calls the plugins and the one that
/// watches it.
#[derive(Default)]
struct Watch {
    state: Mutex<State>,
    changed: Condvar,
}

impl Watch {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs the `disable` of `plugin`. Does not return once the server ends without the plugin:
    /// the worlds stay open for the thread that saves them.
    fn run(&self, plugin: &Arc<Plugin>, disable: &dyn Fn() -> Status) -> Status {
        self.begin(Who::of(plugin));
        self.call(disable)
    }

    fn begin(&self, who: Who) {
        {
            let mut state = self.lock();
            state.calls += 1;
            state.running = Some(Running {
                who,
                since: now(),
                call: state.calls,
                left: false,
            });
        }
        self.changed.notify_all();
    }

    /// Runs the call of [`Watch::begin`]; also one the server left while it waited for its turn
    /// does not begin any more.
    fn call(&self, disable: &dyn Fn() -> Status) -> Status {
        drop(self.unless_left());
        let result = disable();
        self.unless_left().running = None;
        result
    }

    /// Does not return once the server ends without the plugin.
    fn unless_left(&self) -> MutexGuard<'_, State> {
        let mut state = self.lock();
        while state.running.as_ref().is_some_and(|running| running.left) {
            state = (self.changed.wait(state)).unwrap_or_else(PoisonError::into_inner);
        }
        state
    }

    fn finish(&self) {
        self.unless_left().finished = true;
        self.changed.notify_all();
    }

    /// Watches the calls until the last one is over.
    fn watch(&self, inner: &Inner, rules: &Rules<'_>, held_up: &mut dyn FnMut(HeldUp)) {
        let mut next_save = rules.save.map(|save| now() + save);
        // The hosted plugins are looked at anew.
        let step = rules.tell.min(Duration::from_secs(1));
        // The call, how many plugins its plugin still hosts, since when, and whether it was told.
        let mut last = (0, 0, now(), false);
        let mut state = self.lock();
        while !state.finished {
            let wait = match state.running.as_ref() {
                None => rules.save.unwrap_or(step),
                Some(running) => {
                    let (name, hosted) = running.who.at(inner);
                    if (running.call, hosted) != (last.0, last.1) {
                        let same = running.call == last.0;
                        let since = if same { now() } else { running.since };
                        last = (running.call, hosted, since, false);
                    }
                    let lasts = now().saturating_duration_since(last.2);
                    if (rules.over)(lasts) {
                        if let Some(running) = &mut state.running {
                            running.left = true;
                        }
                        drop(state);
                        inner.leave_behind(&name, lasts);
                        return held_up(HeldUp::End);
                    }
                    if lasts >= rules.tell && !last.3 {
                        last.3 = true;
                        log::warn!(
                            "{name} is still being disabled after {} s. {}",
                            lasts.as_secs(),
                            rules.then
                        );
                    }
                    if next_save.is_some_and(|at| now() >= at) {
                        drop(state);
                        log::info!(
                            "Saving players and worlds while {name} is still being disabled"
                        );
                        held_up(HeldUp::Save);
                        next_save = rules.save.map(|save| now() + save);
                        state = self.lock();
                        continue;
                    }
                    step
                }
            };
            state = (self.changed.wait_timeout(state, wait))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

/// The watch of a `disable` in the running server; it ends when this drops.
pub(crate) struct Watched {
    inner: Arc<Inner>,
    watch: Arc<Watch>,
}

impl Watched {
    /// Runs the `disable`, with the worlds open. Does not return once the server ends without the
    /// plugin.
    pub(crate) fn call(&self, disable: &dyn Fn() -> Status) -> Status {
        self.watch.call(disable)
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        self.watch.finish();
        if let Some(stuck) = self.inner.stuck_disable.get() {
            stuck.ended();
        }
    }
}

impl Inner {
    /// Watches a `disable` of `plugin` on the server's thread, on a thread that ends with the
    /// value. `managed`: the plugin that `plugin` turns off in this call.
    pub(crate) fn watch_disable(
        self: &Arc<Self>,
        plugin: &Plugin,
        managed: Option<String>,
    ) -> Watched {
        let watch = Arc::new(Watch::default());
        watch.begin(Who {
            managed,
            ..Who::of(plugin)
        });
        if let Some(stuck) = self.stuck_disable.get() {
            stuck.begins();
        }
        let (inner, watching) = (Arc::clone(self), Arc::clone(&watch));
        let run = move || {
            let stuck = inner.stuck_disable.get();
            let tell = stuck.map_or(TELL, |stuck| stuck.tell());
            let limit = stuck.and_then(|stuck| stuck.limit());
            let then = match (stuck, limit) {
                (None, _) => "The server stands still until that ends".to_owned(),
                (_, None) => "The server stands still until that ends; `stop` saves and ends it \
                              without the plugin"
                    .to_owned(),
                (_, Some(limit)) => format!(
                    "The server stands still until that ends. After {} s (max-tick-time), or with \
                     `stop` at once, it saves and stops without the plugin",
                    limit.as_secs()
                ),
            };
            let rules = Rules {
                tell,
                save: None,
                over: &|lasts| {
                    limit.is_some_and(|limit| lasts >= limit)
                        || lasts >= tell && stuck.is_some_and(|stuck| stuck.stop_asked())
                },
                then: &then,
            };
            watching.watch(&inner, &rules, &mut |_| {
                if let Some(stuck) = stuck {
                    stuck.end();
                }
            });
        };
        if let Err(e) = soulshale_platform::thread::named("Disable watch".to_owned()).spawn(run) {
            log::warn!("Cannot watch the plugin's `disable`: {e}");
        }
        Watched {
            inner: Arc::clone(self),
            watch,
        }
    }
}

impl Plugin {
    /// Its `disable` as the server stops: left out when another call of a serialized plugin, a
    /// background task that never returns for example, keeps its lock for `wait`. Whether it was
    /// not left out.
    fn call_last_disable(
        self: &Arc<Self>,
        worlds: &mut dyn GlobalWorlds,
        wait: Duration,
        watch: &Watch,
    ) -> bool {
        self.give_up_after(wait);
        self.call_disable_in(worlds, |disable| watch.run(self, disable));
        let given_up = self.serialized.as_ref().is_some_and(SerialLock::given_up);
        if given_up {
            log::warn!(
                "Plugin {} is still in a call that does not return ({}) after {} s: the server \
                 stops without its `disable`",
                self.id(),
                crash::threads_in(self.tag).join(", "),
                wait.as_secs()
            );
        }
        !given_up
    }

    /// From `wait` on, no call waits for the lock of a serialized plugin any more.
    fn give_up_after(&self, wait: Duration) {
        if let Some(serial) = &self.serialized {
            serial.give_up_at(now() + wait);
        }
    }
}

impl Inner {
    /// Who holds up the stop while the plugin `id` is being disabled, and how many of the plugins it
    /// hosts still run. A hosting plugin disables them in reverse order and reports the rest
    /// after each (`set_hosted_plugins`), so the last one that runs is the one it is at.
    pub(crate) fn being_disabled(&self, local: u32, id: &str) -> (String, usize) {
        let hosted = self.hosted.read().unwrap_or_else(PoisonError::into_inner);
        let mut running = hosted
            .iter()
            .filter(|(host, _)| *host == local)
            .flat_map(|(_, plugins)| plugins)
            .filter(|hosted| hosted.enabled);
        match running.next_back() {
            Some(at) => (
                format!("Plugin {} (run by {id})", at.name),
                running.count() + 1,
            ),
            None => (format!("Plugin {id}"), 0),
        }
    }

    /// The server ends without the plugin `name`: no plugin is called any more, so the save that
    /// follows waits for none.
    fn leave_behind(&self, name: &str, lasts: Duration) {
        let mut rest = Vec::new();
        for plugin in &*self.plugins.read().unwrap_or_else(PoisonError::into_inner) {
            if plugin.enabled.swap(false, Ordering::AcqRel) && plugin.parent.is_none() {
                rest.push(plugin.id().to_owned());
                let hosted = self.hosted.read().unwrap_or_else(PoisonError::into_inner);
                let hosted = hosted.iter().filter(|(host, _)| *host == plugin.local);
                let running = hosted
                    .flat_map(|(_, plugins)| plugins)
                    .filter(|h| h.enabled);
                rest.extend(running.map(|h| h.name.clone()));
            }
        }
        log::error!(
            "{name} was not disabled within {} s: the server saves and stops without it. These \
             plugins were not disabled: {}",
            lasts.as_secs(),
            rest.join(", ")
        );
        for line in hang_report::collect(hang_report::TIMEOUT) {
            log::error!("{line}");
        }
    }
}

impl PluginHost {
    /// Sets what the running server does while a plugin's `disable` keeps its thread; the first
    /// one stays. Without it the console only names the plugin.
    pub fn on_stuck_disable(&self, stuck: Box<dyn StuckDisable>) {
        let _ = self.inner.stuck_disable.set(stuck);
    }

    /// Disables every plugin in reverse load order (shutdown) and drops their tasks. As in
    /// `enable`, a plugin that asks for an exclusive lifecycle gets every world: Bukkit plugins
    /// read chunks and blocks in their `onDisable` from the main thread. Waits for a `disable`
    /// that never returns, too ([`PluginHost::disable_all_watched`]).
    pub fn disable_all(&self, worlds: &mut dyn GlobalWorlds) {
        self.disable_each(worlds, &Watch::default());
    }

    /// [`PluginHost::disable_all`] that calls `held_up` on a thread of its own while a plugin's
    /// `disable` takes long. That thread reaches the worlds lent here as any other does.
    pub fn disable_all_watched(
        &self,
        worlds: &mut dyn GlobalWorlds,
        limits: StopLimits,
        mut held_up: impl FnMut(HeldUp) + Send + 'static,
    ) {
        let watch = Arc::new(Watch::default());
        let thread = {
            let (watch, inner) = (Arc::clone(&watch), Arc::clone(&self.inner));
            let run = move || {
                let end = limits.end.as_secs();
                let rules = Rules {
                    tell: limits.tell,
                    save: Some(limits.save),
                    over: &|lasts| lasts >= limits.end,
                    then: &format!("The server waits up to {end} s for it before it stops"),
                };
                watch.watch(&inner, &rules, &mut held_up);
            };
            soulshale_platform::thread::named("Stop watch".to_owned()).spawn(run)
        };
        self.disable_each(worlds, &watch);
        watch.finish();
        let thread = match thread {
            Ok(thread) => thread,
            Err(e) => return log::warn!("Cannot watch the plugins' `disable`: {e}"),
        };
        // A save it still runs needs the worlds this thread has.
        worlds.hold(&mut || {
            let mut wait = PollingWait::new(Wait::Barrier);
            while !thread.is_finished() {
                wait.serve();
                soulshale_platform::thread::sleep(Duration::from_millis(1));
            }
        });
    }

    fn disable_each(&self, worlds: &mut dyn GlobalWorlds, watch: &Watch) {
        self.stopping();
        self.inner.tasks.stopping();
        let plugins = self
            .inner
            .plugins
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let enabled = |p: &Plugin| p.enabled.load(Ordering::Acquire) && p.parent.is_none();
        if plugins
            .iter()
            .any(|p| enabled(p) && p.info.exclusive_lifecycle())
        {
            worlds.lend();
        }
        let mut wait = LOCK_WAIT;
        for plugin in plugins.iter().rev() {
            if !enabled(plugin) {
                continue;
            }
            self.inner.plugin_state(plugin, false, worlds);
            log::info!("Disabling plugin {}", plugin.id());
            self.inner.begin_disable(plugin);
            if !plugin.call_last_disable(worlds, wait, watch) {
                // The worlds are not saved yet: the next one that hangs costs less time.
                wait = LOCK_WAIT_NEXT;
            }
            plugin.enabled.store(false, Ordering::Release);
            hang_report::remove_plugin(plugin.abi_id);
            api::chunks::drop_captures(plugin.abi_id);
            self.inner.areas.drop_plugin(plugin.abi_id);
        }
        // What is dropped now is called without waiting for ever, too.
        for plugin in &plugins {
            plugin.give_up_after(wait);
        }
        self.inner.tasks.report_slow(true);
        self.inner.clear_later_calls();
        self.inner.tasks.clear(&self.inner);
        self.inner.join_gates.clear();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, reason = "a test: a failed step fails it")]

    use std::path::PathBuf;

    use soulshale_abi::{self as abi, status};

    use super::*;
    use crate::NoWorlds;
    use crate::entry::Entry;
    use crate::interop::tests::{running, serialized};

    /// The warnings of this process.
    struct Console(Mutex<Vec<String>>);

    static CONSOLE: Console = Console(Mutex::new(Vec::new()));

    impl Console {
        fn says(&self, text: &str) -> bool {
            let lines = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            lines.iter().any(|line| line.contains(text))
        }
    }

    impl log::Log for Console {
        fn enabled(&self, _: &log::Metadata<'_>) -> bool {
            true
        }

        fn log(&self, record: &log::Record<'_>) {
            let mut lines = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            lines.push(record.args().to_string());
        }

        fn flush(&self) {}
    }

    const NAMED: &str = "Plugin guard is still being disabled";

    /// A `disable` that ends only once the console named the plugin.
    extern "C" fn hangs(_: abi::Ctx) -> Status {
        let since = now();
        while !CONSOLE.says(NAMED) {
            if since.elapsed() > TELL + Duration::from_secs(20) {
                return status::ERROR;
            }
            soulshale_platform::thread::sleep(Duration::from_millis(5));
        }
        status::OK
    }

    extern "C" fn quick(_: abi::Ctx) -> Status {
        status::OK
    }

    /// While the server runs, the console names a plugin whose `disable` it waits for.
    #[test]
    fn the_console_names_a_plugin_that_keeps_the_running_server_waiting() {
        log::set_logger(&CONSOLE).expect("no other logger");
        log::set_max_level(log::LevelFilter::Warn);
        let host = running();
        let listed = serialized(&host, "guard");
        let package = crate::loader::Package {
            path: PathBuf::new(),
            manifest: listed.manifest.clone(),
            library: PathBuf::new(),
            sha256: String::new(),
        };
        let mut slow = Entry::with_lifecycle(quick);
        slow.disable = hangs;
        assert_eq!(host.replace(&listed, &package, slow, &mut NoWorlds), Ok(()));
        assert!(!CONSOLE.says(NAMED), "a quick `disable` is not told");
        assert_eq!(host.restart("guard", &mut NoWorlds), Ok(()));
        assert!(CONSOLE.says(NAMED));
    }
}
