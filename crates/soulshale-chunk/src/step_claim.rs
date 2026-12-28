//! Taking a chunk job over from a thread that gets no CPU time ([`StepClaim`]).
//!
//! A world thread that needs a chunk at once does not wait for a job such a thread began: it drops
//! that job and runs the step again. That is exact for a step that only computes: its chunks change
//! when its result is applied, and only one result is. What a step changes elsewhere (a structure
//! piece notes that its chest was placed, a plugin handles an event) must happen once, so the step
//! commits itself first ([`commit_step`]): from then on nobody takes it over, and one that was
//! taken over already changes nothing any more.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

const OPEN: u8 = 0;
const COMMITTED: u8 = 1;
const TAKEN_OVER: u8 = 2;

/// Who finishes a chunk job: the thread that began it, or the one that takes it over.
#[derive(Debug, Default)]
pub struct StepClaim(AtomicU8);

impl StepClaim {
    /// The running job is about to change more than its result; whether it still may.
    fn commit(&self) -> bool {
        self.settle(COMMITTED)
    }

    /// Takes the job over: its result must be dropped. `false` if it committed itself.
    pub fn take_over(&self) -> bool {
        self.settle(TAKEN_OVER)
    }

    /// Whether the job was taken over.
    pub fn is_taken_over(&self) -> bool {
        self.0.load(Ordering::Acquire) == TAKEN_OVER
    }

    fn settle(&self, state: u8) -> bool {
        match self
            .0
            .compare_exchange(OPEN, state, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => true,
            Err(now) => now == state,
        }
    }
}

std::thread_local! {
    /// The claim of the step running on this thread.
    static RUNNING: RefCell<Option<Arc<StepClaim>>> = const { RefCell::new(None) };
}

/// Commits the generation step running on this thread, before it changes anything but the chunks
/// it was given or calls a plugin. `false` if it was taken over: it must do neither, and its result
/// is dropped. Always `true` outside such a step.
pub fn commit_step() -> bool {
    RUNNING.with_borrow(|claim| claim.as_ref().is_none_or(|claim| claim.commit()))
}

/// Runs `step` as the step of `claim`.
pub(crate) fn run_claimed<R>(claim: &Arc<StepClaim>, step: impl FnOnce() -> R) -> R {
    struct Restore(Option<Arc<StepClaim>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            RUNNING.set(self.0.take());
        }
    }
    // A handler inside a step may load a chunk, whose steps this thread may run too.
    let _outer = Restore(RUNNING.replace(Some(Arc::clone(claim))));
    step()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_is_committed_or_taken_over() {
        assert!(commit_step(), "outside a step");
        let claim = Arc::new(StepClaim::default());
        run_claimed(&claim, || {
            assert!(commit_step() && commit_step());
            let inner = Arc::new(StepClaim::default());
            assert!(inner.take_over());
            run_claimed(&inner, || assert!(!commit_step()));
            assert!(commit_step());
        });
        assert!(!claim.take_over() && !claim.is_taken_over());
    }
}
