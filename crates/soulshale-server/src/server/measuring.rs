//! The end of a measurement (`/soulshale lag`, `/soulshale profile`): collects the worlds' parts
//! and reports.

use std::sync::Arc;

use super::{Server, ServerHandle};
use crate::global::Global;
use crate::profiler::{Kind, ServerLaps};

impl Server {
    /// A server tick of a running profile ended: its laps go to the profile; a finished
    /// profile collects the worlds' parts and reports.
    pub(super) fn profile_tick(&mut self, laps: ServerLaps) {
        let Some(mut finished) = self.global.diagnostics.stats.profiler.server_tick(laps) else {
            return;
        };
        finished.plugins = self.global.plugin.plugins.stop_timings();
        let global = Arc::clone(&self.global);
        let dir = self.dir.join("profiles");
        let collecting = Collecting {
            global: Arc::clone(&self.global),
            handle: self.handle(),
            kind: finished.kind,
            number: finished.number,
        };
        self.gather_worlds(crate::world::ServerWorld::take_profile, move |worlds| {
            let worlds: Vec<_> = worlds.into_iter().flatten().collect();
            match finished.kind {
                Kind::Profile => {
                    crate::commands::profile_finished(&global, &dir, &finished, &worlds);
                }
                Kind::Lag => {
                    crate::commands::lag_finished(&global, &finished, &worlds);
                }
            }
            drop(collecting);
        });
    }
}

/// Ends the collecting of a finished measurement when it is dropped: after its report, or
/// without one when a world unloads before it gave its part. Then plugins hear of the end.
pub(super) struct Collecting {
    pub(super) global: Arc<Global>,
    pub(super) handle: ServerHandle,
    pub(super) kind: Kind,
    pub(super) number: u64,
}

impl Drop for Collecting {
    fn drop(&mut self) {
        self.global.diagnostics.stats.profiler.collected();
        let (kind, number) = (self.kind, self.number);
        self.handle.run_global(move |server| {
            crate::operator::events::report_finish(server, kind, number);
        });
    }
}
