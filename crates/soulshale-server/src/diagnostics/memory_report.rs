//! The memory report for plugins (`soulshale.server`'s `report`): asking returns the latest one
//! and has a new one gathered when that is old, so no plugin call waits for the server thread or
//! a world, and any number of calls costs the server at most one walk per [`INTERVAL`].

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use soulshale_platform::limits;
use soulshale_platform::time::{Duration, Instant};

use super::{Detail, WorldSnapshot, snapshot};
use crate::commands::server_facts;
use crate::profiler::json::memory_json;
use crate::server::Server;

/// The least time between two gatherings.
const INTERVAL: Duration = Duration::from_secs(10);
/// Compute pool priority: before chunk jobs, which never end on a busy server.
const PRIORITY: u32 = 0;

/// The latest report.
#[derive(Debug, Default)]
pub(crate) struct MemoryReport(Mutex<State>);

#[derive(Debug, Default)]
struct State {
    latest: Option<String>,
    /// When the last gathering began.
    began: Option<Instant>,
    /// Alive while a gathering runs. It is dropped with the gathering's tasks, so one that a
    /// world took with it when it was unloaded does not keep the next from beginning.
    running: Weak<Gathering>,
}

/// A gathering that runs.
#[derive(Debug)]
pub(crate) struct Gathering;

impl MemoryReport {
    /// The latest report, and a gathering for the caller to start when one is due.
    pub(crate) fn ask(&self, now: Instant) -> (Option<String>, Option<Arc<Gathering>>) {
        let mut state = self.state();
        let recent = state
            .began
            .is_some_and(|began| now.saturating_duration_since(began) < INTERVAL);
        let due = (!recent && state.running.strong_count() == 0).then(|| {
            let gathering = Arc::new(Gathering);
            state.began = Some(now);
            state.running = Arc::downgrade(&gathering);
            gathering
        });
        (state.latest.clone(), due)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Gathers a report as `/soulshale memory` does. What asks the system runs on a worker thread:
/// it walks the page tables of the process.
pub(crate) fn gather(server: &mut Server, gathering: Arc<Gathering>) {
    let facts = server_facts(server, true);
    let global = Arc::clone(server.global_arc());
    let compute = server.compute().clone();
    server.gather_worlds(
        |world| snapshot(world, Detail::Memory),
        move |worlds: Vec<WorldSnapshot>| {
            compute.spawn_background(PRIORITY, move || {
                let stats = &global.diagnostics.stats;
                let (process, huge) = (limits::process(), limits::huge_page_memory());
                let json = memory_json(stats.uptime_millis(), &facts, &worlds, process, huge);
                stats.memory.state().latest = Some(json);
                drop(gathering);
            });
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asking_again_gathers_once_per_interval() {
        let (report, start) = (MemoryReport::default(), soulshale_platform::time::now());
        let due = |after: Duration| report.ask(start + after).1;
        let first = due(Duration::ZERO).expect("the first call gathers");
        assert!(due(INTERVAL * 2).is_none(), "one runs");
        drop(first);
        assert!(due(INTERVAL / 2).is_none(), "the last one is recent");
        assert!(due(INTERVAL).is_some(), "it ended without a report");
    }
}
