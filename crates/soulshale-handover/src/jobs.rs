//! Lock waits of chunk jobs whose lock's holder waits for chunks: no wait names the threads that
//! run the jobs, so the job looks where its lock holder's waits end ([`waits_for_chunks`]).
//!
//! The holder may wait for chunks of another world than the job's: that world's jobs may be queued
//! behind this one.

use super::{Target, bell, lend};
use crate::bell::Doorbell;
use crate::sync::{Arc, Ordering, lock};
use crate::{Wait, Waker};

/// The longest chain of waits looked at: longer ones, and cycles, end in their own way.
const LONGEST: usize = 16;

/// Whether the thread of `from` waits for chunks, itself or through the waits of others.
fn waits_for_chunks(from: &Arc<Doorbell>) -> bool {
    let mut at = Arc::clone(from);
    for _ in 0..LONGEST {
        let Some(waiting) = lock(&at.waiting).clone() else {
            return false;
        };
        let next = match waiting.target {
            Some(Target::Thread(bell)) => Some(bell),
            Some(Target::Lent(request)) if request.between_calls() => None,
            Some(Target::Lent(request)) => Some(Arc::clone(&request.caller)),
            Some(Target::Taken(gate)) => gate.taker().map(|r| Arc::clone(&r.caller)),
            Some(Target::World(request)) => request.core.holder_or_owner(),
            None if matches!(waiting.wait, Wait::ChunkLoad | Wait::ChunkRequest) => return true,
            None => waiting.helper.or(waiting.lock),
        };
        match next {
            Some(next) => at = next,
            None => return false,
        }
    }
    false
}

/// A lock wait that looks whether the lock's `holder` waits for this thread's chunk job.
#[derive(Default)]
pub(super) struct JobWait {
    /// Whether the last look found it so: a wait that just ended still shows, so it takes two.
    seen: bool,
}

impl JobWait {
    /// Whether the holder waits for the chunk job this thread runs, or for one that waits for a
    /// world of this thread; `None`: look again soon, nothing rings when that changes.
    pub(super) fn look(&mut self, holder: &Arc<Doorbell>) -> Option<bool> {
        if !lend::holds_up_jobs() {
            self.seen = false;
            return Some(false);
        }
        let seen = std::mem::replace(&mut self.seen, waits_for_chunks(holder));
        (seen && self.seen).then_some(true)
    }
}

impl Waker {
    /// Tells the thread that a chunk job needed a call only it could make, and it could not: its
    /// wait for that chunk, or for a world that waits for it, ends without it ([`refused`]).
    pub fn refuse(&self) {
        self.0.refused_job.store(true, Ordering::Release);
        self.0.ring();
    }
}

/// Whether a chunk job was refused a call of this thread since the last look
/// ([`Waker::refuse`]). A wait that ends for it looks once before it starts.
pub fn refused() -> bool {
    bell().take_refused()
}

impl Doorbell {
    pub(crate) fn take_refused(&self) -> bool {
        self.refused_job.load(Ordering::Relaxed) && self.refused_job.swap(false, Ordering::AcqRel)
    }
}
