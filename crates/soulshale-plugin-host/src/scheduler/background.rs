//! The background tasks of all plugins share the server's plugin threads: who waits for one of
//! them and who keeps them ([`Background`]), so the console names the plugins whose tasks let the
//! others wait.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError};

use soulshale_platform::time::{Duration, Instant, now};

use crate::Inner;
use crate::lockcheck::CheckedMutex;

/// How long a task waits for a thread, and another one keeps its thread, before the console
/// names the plugins.
const REPORT_AFTER: Duration = Duration::from_secs(10);
/// How soon the console is told again while it lasts.
const REPORT_AGAIN: Duration = Duration::from_secs(60);
/// The ticks between two looks.
const LOOK_EVERY: u64 = 20;

/// The background tasks that wait for a thread or run.
#[derive(Debug, Default)]
pub(super) struct Background {
    /// The length of `tasks`, for the look of every tick.
    count: AtomicUsize,
    tasks: CheckedMutex<HashMap<u64, Listed>>,
    /// When the console was told last.
    told: CheckedMutex<Option<Instant>>,
}

#[derive(Clone, Copy, Debug)]
struct Listed {
    plugin: u32,
    /// Whether it runs, or waits for a thread.
    runs: bool,
    since: Instant,
}

/// The tasks that keep the threads while another one waits.
#[derive(Debug, PartialEq, Eq)]
struct Blocked {
    /// The plugin of the task that waits the longest, and how long.
    waiting: (u32, Duration),
    /// How many tasks run and for how long the longest does, by plugin.
    by: BTreeMap<u32, (u32, Duration)>,
}

impl Background {
    fn set(&self, id: u64, task: Option<Listed>) {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        match task {
            Some(task) => tasks.insert(id, task),
            None => tasks.remove(&id),
        };
        self.count.store(tasks.len(), Ordering::Release);
    }

    /// Who keeps the threads at `at`; `None` while no task waits long, or no other one runs long.
    fn blocked(&self, at: Instant) -> Option<Blocked> {
        let tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        let age = |task: &Listed| at.saturating_duration_since(task.since);
        let waiting = tasks
            .values()
            .filter(|t| !t.runs)
            .map(|t| (t.plugin, age(t)))
            .max_by_key(|&(_, waited)| waited)?;
        let mut by = BTreeMap::new();
        for task in tasks.values().filter(|t| t.runs) {
            let (count, longest) = by.entry(task.plugin).or_insert((0, Duration::ZERO));
            *count += 1;
            *longest = age(task).max(*longest);
        }
        let longest = by.values().map(|&(_, longest)| longest).max()?;
        (waiting.1 >= REPORT_AFTER && longest >= REPORT_AFTER).then_some(Blocked { waiting, by })
    }

    /// Tells the console which plugins' tasks keep the threads while another task waits long.
    /// Call once per tick; one atomic load while there are no background tasks.
    pub(super) fn report(&self, inner: &Inner, turn: u64) {
        if self.count.load(Ordering::Acquire) == 0 || !turn.is_multiple_of(LOOK_EVERY) {
            return;
        }
        let at = now();
        let Some(blocked) = self.blocked(at) else {
            return;
        };
        {
            let mut told = self.told.lock().unwrap_or_else(PoisonError::into_inner);
            if told.is_some_and(|told| at.saturating_duration_since(told) < REPORT_AGAIN) {
                return;
            }
            *told = Some(at);
        }
        let name = |plugin| {
            inner
                .plugin(plugin)
                .map_or_else(|| "unknown".to_owned(), |p| p.id().to_owned())
        };
        let by: Vec<String> = blocked
            .by
            .iter()
            .map(|(&plugin, (count, longest))| {
                format!(
                    "{} ({count}, the longest for {} s)",
                    name(plugin),
                    longest.as_secs()
                )
            })
            .collect();
        log::warn!(
            "A background task of plugin {} has waited {} s for a thread. All plugins share these \
             threads, and background tasks that do not return keep them: {}",
            name(blocked.waiting.0),
            blocked.waiting.1.as_secs(),
            by.join(", ")
        );
    }
}

/// A background task in the list of its host until dropped, also when it never ran.
pub(super) struct Entry {
    pub(super) host: Arc<Inner>,
    id: u64,
    plugin: u32,
}

impl Entry {
    /// Lists the task `id` of `plugin`, which waits for a thread from now on.
    pub(super) fn waits(host: Arc<Inner>, id: u64, plugin: u32) -> Entry {
        let entry = Entry { host, id, plugin };
        entry.set(false);
        entry
    }

    /// The task has a thread.
    pub(super) fn runs(&self) {
        self.set(true);
    }

    fn set(&self, runs: bool) {
        let task = Listed {
            plugin: self.plugin,
            runs,
            since: now(),
        };
        self.host.tasks.background.set(self.id, Some(task));
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        self.host.tasks.background.set(self.id, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only a task that waits long behind tasks that run long names their plugins.
    #[test]
    fn the_plugins_that_keep_the_threads_are_named() {
        let (tasks, start) = (Background::default(), now());
        let list = |id, plugin, runs, after| {
            let since = start + Duration::from_secs(after);
            tasks.set(
                id,
                Some(Listed {
                    plugin,
                    runs,
                    since,
                }),
            );
        };
        let at = |secs| tasks.blocked(start + Duration::from_secs(secs));
        list(1, 7, true, 0);
        list(2, 7, true, 5);
        assert_eq!(at(60), None, "nobody waits");
        list(3, 8, false, 10);
        assert_eq!(at(19), None, "not for long yet");
        let blocked = Blocked {
            waiting: (8, Duration::from_secs(10)),
            by: BTreeMap::from([(7, (2, Duration::from_secs(20)))]),
        };
        assert_eq!(at(20), Some(blocked));
        list(1, 7, true, 19);
        list(2, 7, true, 19);
        assert_eq!(at(20), None, "many short tasks");
    }
}
