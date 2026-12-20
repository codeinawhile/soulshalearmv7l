//! The re-entrant lock of a serialized plugin, which refuses a call instead of deadlocking.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering, fence};
use std::sync::{Mutex, PoisonError};

use soulshale_handover::{ThreadToken, Wait, Waker, owner_wait_for, waker};

/// A token of the current thread, never 0 and unique among threads (for [`SerialLock`]).
fn thread_token() -> u64 {
    soulshale_handover::thread_token().get()
}

/// The lock of a serialized plugin, re-entrant for the thread holding it (nested calls).
///
/// Plugin A on one thread may call into B (an event, a command, a permission check) while B on
/// another thread calls into A. Blocking both would hang the server, so a thread that finds the
/// lock held registers in [`WAITS`] and refuses the call instead when the holder waits, directly
/// or through other threads, for a lock this thread holds. An uncontended lock never touches
/// [`WAITS`].
///
/// A thread that waits for the lock waits as a world owner
/// ([`soulshale_handover::owner_wait_for`] the holder): it lends what the call holds
/// ([`crate::context::Held`]), so a holder that waits for that world goes on, and declines the
/// holder's requests for a world it owns but cannot lend now. The unlock wakes the waiters.
#[derive(Debug, Default)]
pub(crate) struct SerialLock {
    lock: Mutex<()>,
    /// [`thread_token`] of the holding thread, 0 when free.
    holder: AtomicU64,
    /// Whether threads may wait: the unlock then wakes them.
    contended: AtomicBool,
    /// The threads waiting for the lock.
    waiters: Mutex<Vec<Waker>>,
}

/// A held [`SerialLock`]; `None` inside for a nested call of the holding thread.
pub(crate) struct SerialGuard<'a> {
    lock: &'a SerialLock,
    guard: Option<std::sync::MutexGuard<'a, ()>>,
}

/// Threads blocked on a held [`SerialLock`]: (thread token, the lock it waits for).
struct Waits(Vec<(u64, *const SerialLock)>);

// SAFETY: the pointers are only read under the mutex of [`WAITS`]; see [`closes_cycle`].
unsafe impl Send for Waits {}

static WAITS: Mutex<Waits> = Mutex::new(Waits(Vec::new()));

impl SerialLock {
    /// Locks it for this thread; `None` when waiting for the holder would deadlock. A wait lends
    /// what `held` has.
    pub(crate) fn lock(&self, held: &mut impl crate::context::Held) -> Option<SerialGuard<'_>> {
        let me = thread_token();
        // Only this thread stores its own token, so equality cannot race.
        if self.holder.load(Ordering::Acquire) == me {
            return Some(SerialGuard {
                lock: self,
                guard: None,
            });
        }
        let guard = match self.lock.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                let mut guard = None;
                held.hold(&mut || guard = self.wait(me));
                guard?
            }
        };
        self.holder.store(me, Ordering::Release);
        Some(SerialGuard {
            lock: self,
            guard: Some(guard),
        })
    }

    /// Blocks until the lock is free, unless that closes a wait cycle.
    fn wait(&self, me: u64) -> Option<std::sync::MutexGuard<'_, ()>> {
        {
            let mut waits = WAITS.lock().unwrap_or_else(PoisonError::into_inner);
            if closes_cycle(&waits.0, self, me) {
                return None;
            }
            waits.0.push((me, std::ptr::from_ref(self)));
        }
        let guard = loop {
            // The wait declines the holder's requests it cannot serve; a new holder starts it
            // anew.
            let holder = self.holder.load(Ordering::Acquire);
            let locked = owner_wait_for(Wait::PluginLock, ThreadToken::from_raw(holder), || {
                let mut waiters = self.waiters.lock().unwrap_or_else(PoisonError::into_inner);
                // Dekker with the unlock: either this try sees it free, or the unlock sees
                // `contended` and wakes the waker pushed before it takes `waiters`.
                self.contended.store(true, Ordering::SeqCst);
                fence(Ordering::SeqCst);
                match self.lock.try_lock() {
                    Ok(guard) => Some(Some(guard)),
                    Err(std::sync::TryLockError::Poisoned(p)) => Some(Some(p.into_inner())),
                    Err(std::sync::TryLockError::WouldBlock)
                        if self.holder.load(Ordering::Acquire) != holder =>
                    {
                        Some(None)
                    }
                    Err(std::sync::TryLockError::WouldBlock) => {
                        waiters.push(waker());
                        None
                    }
                }
            });
            if let Some(guard) = locked {
                break guard;
            }
        };
        WAITS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .0
            .retain(|&(thread, _)| thread != me);
        Some(guard)
    }
}

/// Whether thread `me` waiting for `lock` closes a cycle: its holder waits for a lock whose
/// holder waits ... for a lock `me` holds. Every thread of a cycle registered in [`WAITS`]
/// after storing its holder tokens, so the last one to join a cycle sees all of it.
fn closes_cycle(waits: &[(u64, *const SerialLock)], mut lock: &SerialLock, me: u64) -> bool {
    for _ in 0..=waits.len() {
        let holder = lock.holder.load(Ordering::Acquire);
        if holder == me {
            return true;
        }
        let Some(&(_, next)) = waits.iter().find(|&&(thread, _)| thread == holder) else {
            return false;
        };
        // SAFETY: a registered lock is borrowed by its waiting thread until that thread removes
        // the entry, which needs the mutex of `WAITS` the caller holds.
        lock = unsafe { &*next };
    }
    false
}

impl Drop for SerialGuard<'_> {
    fn drop(&mut self) {
        if let Some(guard) = self.guard.take() {
            // Cleared before the unlock, so the next holder's token is never overwritten.
            self.lock.holder.store(0, Ordering::Release);
            drop(guard);
            fence(Ordering::SeqCst);
            if self.lock.contended.load(Ordering::SeqCst) {
                let mut waiters = self
                    .lock
                    .waiters
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                self.lock.contended.store(false, Ordering::SeqCst);
                for waiter in waiters.drain(..) {
                    waiter.wake();
                }
            }
        }
    }
}
