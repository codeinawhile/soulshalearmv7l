//! Who lends a world: the thread owning it outside of holds ([`Owned`]), and what becomes of the
//! chunk jobs' requests once nobody does.

use super::{
    Arc, Core, DECLINED_LOAD, Doorbell, MutexGuard, Ordering, PhantomData, State, VecDeque, answer,
    local, lock,
};

impl State {
    /// Whether no thread has the world and none can be woken for it: a new world between its
    /// preparation (the spawn search) and the owner that ticks it. Not before its first owner.
    pub(super) fn is_unattended(&self) -> bool {
        self.owned
            && self.waker.is_none()
            && self.owners.is_empty()
            && self.holders.is_empty()
            && self.loading.is_empty()
            && self.open.is_empty()
    }
}

impl Core {
    /// [`State::is_unattended`].
    pub(super) fn is_unattended(&self) -> bool {
        lock(&self.state).is_unattended()
    }

    /// A thread gave the world up. If nobody has it now, the requests of generator code end
    /// ([`Refused::Generator`](crate::Refused::Generator)), as later ones do at once: a chunk job
    /// may hold a plugin's lock, and the threads that would give the world its next owner may wait
    /// for that lock. Every other request waits for the next owner unless a thread waits for a lock
    /// its caller holds ([`Slot::call`](super::Slot::call)).
    pub(super) fn left(&self, mut state: MutexGuard<'_, State>) {
        if state.queue.is_empty() || !state.is_unattended() {
            return;
        }
        let (declined, kept): (VecDeque<_>, VecDeque<_>) = std::mem::take(&mut state.queue)
            .into_iter()
            .partition(|request| request.generator);
        state.queue = kept;
        self.pending
            .store(!state.queue.is_empty(), Ordering::Relaxed);
        drop(state);
        for request in declined {
            answer(&request, DECLINED_LOAD);
        }
    }
}

/// A thread's ownership of a world outside of holds ([`Slot::own`]); it stays on the thread.
#[derive(Debug)]
#[must_use = "the thread owns the world only while the guard lives"]
pub struct Owned {
    pub(super) core: Arc<Core>,
    pub(super) bell: Arc<Doorbell>,
    pub(super) thread: PhantomData<*const ()>,
}

impl Drop for Owned {
    fn drop(&mut self) {
        let mut state = lock(&self.core.state);
        if let Some(at) = state
            .owners
            .iter()
            .rposition(|b| Arc::ptr_eq(b, &self.bell))
        {
            state.owners.remove(at);
        }
        self.core.left(state);
        local(|l| {
            let mut owned = l.owned.borrow_mut();
            if let Some(at) = owned.iter().rposition(|c| Arc::ptr_eq(c, &self.core)) {
                owned.remove(at);
            }
        });
    }
}
