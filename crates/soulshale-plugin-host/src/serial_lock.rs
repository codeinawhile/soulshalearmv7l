//! The re-entrant lock of a serialized plugin, whose wait never closes a cycle.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering, fence};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use soulshale_handover::{
    LockWait, ThreadToken, Wait, Waker, offer_help, owner_wait_for, owner_wait_or_help,
    owner_wait_or_refuse, waker,
};
use soulshale_platform::time::{Duration, Instant, now};

use crate::{crash, scheduler};

/// How long the server waits for a plugin's lock before the console names what keeps it.
const REPORT_AFTER: Duration = Duration::from_secs(5);

/// How long a call waits for the lock of a plugin in its `disable` ([`SerialLock::mark_last`]).
/// What `disable` waits for in the host is served within milliseconds.
const LAST_WAIT: Duration = Duration::from_secs(1);

/// A token of the current thread, never 0 and unique among threads (for [`SerialLock`]).
fn thread_token() -> u64 {
    soulshale_handover::thread_token().get()
}

/// The lock of a serialized plugin, re-entrant for the thread holding it (nested calls).
///
/// A thread that waits for the lock waits as a world owner
/// ([`soulshale_handover::owner_wait_or_help`] the holder): it lends what the call holds
/// ([`crate::context::Held`]), so a holder that waits for that world goes on. When the holder
/// waits for this thread and it cannot serve the holder (plugin A on one thread calls into B
/// while B on another thread calls into A), the call is handed to the holder ([`Lock::Help`]),
/// which runs it nested in its own call, as Paper nests events in a call. The unlock wakes the
/// waiters.
///
/// A call that cannot run on the holder may be refused instead ([`SerialLock::lock_or_refuse`]).
/// The refused thread often comes back at once with its next call, before a waiter it made way
/// for runs: the same cycle closes again, and every call of both would end refused. So the
/// unlock hands the lock over to such a waiter ([`Waiters::next`]).
#[derive(Debug, Default)]
pub(crate) struct SerialLock {
    /// [`thread_token`] of the holding thread, 0 when free: a thread takes the lock by storing
    /// its token, or gets it stored by the thread that hands it over.
    holder: AtomicU64,
    /// Whether threads may wait: the unlock then wakes them.
    contended: AtomicBool,
    waiters: Mutex<Waiters>,
    /// From when on nobody waits for it any more ([`SerialLock::give_up_at`]).
    give_up: OnceLock<Instant>,
    /// Whether a wait ended without the lock because of that.
    given_up: AtomicBool,
    /// The plugin, for the console.
    tag: Option<&'static crash::Tag>,
    /// [`thread_token`] of the thread that holds it for a background task, else 0.
    background: AtomicU64,
    /// Whether the call that holds it is the plugin's `disable`.
    last: AtomicBool,
    /// Whether the console was told of the call that keeps it ([`LongWait`]).
    told: AtomicBool,
}

/// The threads waiting for a [`SerialLock`].
#[derive(Debug, Default)]
struct Waiters {
    /// Those the next unlock wakes.
    asleep: Vec<Waker>,
    /// Those in [`SerialLock::lock_or_refuse`], in the order they came: the lock is handed to
    /// the first one.
    next: Vec<Waker>,
}

/// A held [`SerialLock`].
pub(crate) struct SerialGuard<'a> {
    lock: &'a SerialLock,
    got: Got,
}

/// How a call got the lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Got {
    /// Its thread held it: a nested call.
    Nested,
    /// It was free.
    Free,
    /// The last holder handed it over. Its unlock hands it on to nobody, so waiters for functions
    /// do not pass it around among themselves while event handlers wait.
    Handed,
}

/// What [`SerialLock::lock`] got.
pub(crate) enum Lock<'a> {
    /// The lock.
    Held(SerialGuard<'a>),
    /// The holder waits for this thread: hand the call to it ([`SerialLock::help`]).
    Help(Waker),
    /// The holder keeps it past [`SerialLock::give_up_at`], or it is the plugin's `disable`: the
    /// call does not run.
    GivenUp,
}

#[cfg(test)]
impl Lock<'_> {
    /// Whether it got the lock.
    pub(crate) fn is_some(&self) -> bool {
        matches!(self, Lock::Held(_))
    }
}

/// What [`SerialLock::help`] ended with.
pub(crate) enum Helped<'a> {
    /// The holder ran the call.
    Ran,
    /// The lock came free first: the call runs here.
    Held(SerialGuard<'a>),
    /// The holder no longer held the lock when it took the call: wait again.
    Again,
}

impl SerialLock {
    /// The lock of the plugin of `tag`.
    pub(crate) fn of(tag: &'static crash::Tag) -> SerialLock {
        SerialLock {
            tag: Some(tag),
            ..SerialLock::default()
        }
    }

    /// This thread, which holds the lock, runs a background task until the value drops.
    pub(crate) fn mark_background(&self) -> BackgroundTask<'_> {
        self.background.store(thread_token(), Ordering::Release);
        BackgroundTask(self)
    }

    /// This thread, which holds the lock, runs the plugin's `disable` until the value drops. That
    /// may join a thread of the plugin whose call waits for the lock, which the host cannot see:
    /// waits end without the lock after [`LAST_WAIT`], as the plugin takes no calls after it.
    pub(crate) fn mark_last(&self) -> LastCall<'_> {
        self.last.store(true, Ordering::Release);
        LastCall(self)
    }

    /// Whether the console was told of the call that keeps it.
    #[cfg(test)]
    pub(crate) fn told(&self) -> bool {
        self.told.load(Ordering::Acquire)
    }

    /// Locks it for this thread. A wait lends what `held` has.
    pub(crate) fn lock(&self, held: &mut impl crate::context::Held) -> Lock<'_> {
        if let Some(guard) = self.lock_now() {
            return Lock::Held(guard);
        }
        let mut waited = None;
        held.hold(&mut || waited = Some(self.wait()));
        match waited.unwrap_or_else(|| self.wait()) {
            Waited::Locked(guard) => Lock::Held(guard),
            Waited::Help(holder) => Lock::Help(holder),
            Waited::GivenUp => Lock::GivenUp,
        }
    }

    /// Lets waits end without the lock at `at` (within the second after it) while its holder
    /// keeps it: the server stops, and a plugin's call may never return. Only the first call
    /// counts.
    pub(crate) fn give_up_at(&self, at: Instant) {
        let _ = self.give_up.set(at);
    }

    /// Whether a call did not run because the lock did not come free in time.
    pub(crate) fn given_up(&self) -> bool {
        self.given_up.load(Ordering::Acquire)
    }

    /// [`SerialLock::lock`] for a call that cannot run on the holder: `None` when the lock never
    /// comes free while this thread waits, because its holder waits for this thread, directly
    /// or through other threads, and this thread's call is the one of the cycle to be refused.
    /// Also when another thread holds it and this one must not wait ([`crate::no_wait`]).
    pub(crate) fn lock_or_refuse(
        &self,
        held: &mut impl crate::context::Held,
    ) -> Option<SerialGuard<'_>> {
        if let Some(guard) = self.lock_now() {
            return Some(guard);
        }
        if crate::no_wait::active() {
            return None;
        }
        let mut waited = None;
        held.hold(&mut || waited = self.wait_or_refuse());
        waited
    }

    /// Locks it for a call that is dropped once `given_up` says so: `None` then, however long
    /// another thread holds the lock.
    pub(crate) fn lock_unless(&self, given_up: impl Fn() -> bool) -> Option<SerialGuard<'_>> {
        loop {
            if given_up() {
                return None;
            }
            if let Some(guard) = self.lock_now() {
                return Some(guard);
            }
            let holder = self.holder.load(Ordering::Acquire);
            let ready = || {
                if given_up() {
                    return Some(None);
                }
                self.try_take(holder).map(Some)
            };
            let by = ThreadToken::from_raw(holder);
            if let Try::Got(guard) = owner_wait_for(Wait::PluginLock, by, ready)? {
                return Some(guard);
            }
        }
    }

    /// Locks it if this thread holds it already or it is free.
    pub(crate) fn lock_now(&self) -> Option<SerialGuard<'_>> {
        let me = thread_token();
        // Only this thread takes the lock for itself, and one that is handed to it stays its
        // own until it unlocks, so equality cannot race.
        let got = match self.take(me) {
            Ok(()) => Got::Free,
            Err(holder) if holder == me => Got::Nested,
            Err(_) => return None,
        };
        Some(SerialGuard { lock: self, got })
    }

    /// Takes the lock for the thread `me` if it is free; `Err` with its holder otherwise.
    fn take(&self, me: u64) -> Result<(), u64> {
        self.holder
            .compare_exchange(0, me, Ordering::Acquire, Ordering::Acquire)
            .map(drop)
    }

    fn waiters(&self) -> MutexGuard<'_, Waiters> {
        self.waiters.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Blocks until this thread has the lock; `None` as [`SerialLock::lock_or_refuse`] says.
    fn wait_or_refuse(&self) -> Option<SerialGuard<'_>> {
        let next = Next::new(self);
        loop {
            let holder = self.holder.load(Ordering::Acquire);
            let mut long = LongWait::new(self, holder);
            let ready = || long.try_take();
            let tried = match crate::crash::waker_of(holder) {
                Some(by) => owner_wait_or_refuse(Wait::PluginLock, &by, ready),
                None => Some(owner_wait_for(
                    Wait::PluginLock,
                    ThreadToken::from_raw(holder),
                    ready,
                )),
            };
            match tried {
                Some(Try::Got(guard)) => return Some(guard),
                Some(Try::Moved) => {}
                // It may have been handed to this thread at the last moment.
                Some(Try::GivenUp) | None => return next.end(),
            }
        }
    }

    /// Whether this thread holds the lock (the holder a waiter handed its call to).
    pub(crate) fn held_here(&self) -> bool {
        self.holder.load(Ordering::Acquire) == thread_token()
    }

    /// Hands the call `run` to `holder` after [`Lock::Help`] ([`soulshale_handover::offer_help`]).
    pub(crate) fn help(&self, holder: &Waker, run: &mut dyn FnMut() -> bool) -> Helped<'_> {
        let held = holder.token().get();
        // A new holder ends the offer too: the wait starts anew for it.
        let helped = offer_help(holder, || self.try_take(held), run);
        let guard = match helped.ready {
            Some(Try::Got(guard)) => Some(guard),
            Some(Try::Moved | Try::GivenUp) | None => None,
        };
        match (helped.ran, guard) {
            // Released at once (waking the waiters): the call ran on the holder.
            (true, _) => Helped::Ran,
            (false, Some(guard)) => Helped::Held(guard),
            (false, None) => Helped::Again,
        }
    }

    /// Blocks until the lock is free or the holder waits for this thread ([`Waited::Help`]).
    fn wait(&self) -> Waited<'_> {
        loop {
            // A new holder starts the wait anew.
            let holder = self.holder.load(Ordering::Acquire);
            let mut long = LongWait::new(self, holder);
            let locked = match crate::crash::waker_of(holder) {
                Some(helper) => {
                    match owner_wait_or_help(Wait::PluginLock, &helper, || long.try_take()) {
                        LockWait::Ready(locked) => locked,
                        LockWait::Help => return Waited::Help(helper),
                    }
                }
                // The wait declines the holder's requests it cannot serve.
                None => owner_wait_for(Wait::PluginLock, ThreadToken::from_raw(holder), || {
                    long.try_take()
                }),
            };
            match locked {
                Try::Got(guard) => return Waited::Locked(guard),
                Try::GivenUp => return Waited::GivenUp,
                Try::Moved => {}
            }
        }
    }

    /// Takes the lock if it is free or was handed to this thread; `None` while `holder` holds it
    /// (this thread's waker is then woken by the unlock).
    fn try_take(&self, holder: u64) -> Option<Try<'_>> {
        let me = thread_token();
        let mut waiters = self.waiters();
        // Dekker with the unlock: either this try sees it free, or the unlock sees
        // `contended` and wakes the waker pushed before it takes `waiters`.
        self.contended.store(true, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        let got = match self.take(me) {
            Ok(()) => Got::Free,
            Err(now) if now == me => Got::Handed,
            Err(_) if self.is_late() => {
                self.given_up.store(true, Ordering::Release);
                return Some(Try::GivenUp);
            }
            Err(now) if now != holder => return Some(Try::Moved),
            Err(_) => {
                waiters.asleep.push(waker());
                return None;
            }
        };
        Some(Try::Got(SerialGuard { lock: self, got }))
    }

    /// Whether the time to wait for it is over ([`SerialLock::give_up_at`]).
    fn is_late(&self) -> bool {
        self.give_up.get().is_some_and(|at| now() >= *at)
    }

    /// Unlocks it: hands it to the first of [`Waiters::next`] if it may (`hands`), and wakes the
    /// waiters.
    fn unlock(&self, hands: bool) {
        // A waiter that comes after this look is only woken below.
        if hands && self.contended.load(Ordering::Acquire) {
            let mut waiters = self.waiters();
            if let Some(next) = waiters.next.first() {
                self.holder.store(next.token().get(), Ordering::Release);
                next.wake();
                self.wake(&mut waiters);
                return;
            }
        }
        self.holder.store(0, Ordering::Release);
        fence(Ordering::SeqCst);
        if self.contended.load(Ordering::SeqCst) {
            self.wake(&mut self.waiters());
        }
    }

    /// Wakes every waiter; those that go on waiting say so again.
    fn wake(&self, waiters: &mut Waiters) {
        self.contended
            .store(!waiters.next.is_empty(), Ordering::SeqCst);
        for waiter in waiters.asleep.drain(..) {
            waiter.wake();
        }
    }
}

/// See [`SerialLock::mark_background`].
pub(crate) struct BackgroundTask<'a>(&'a SerialLock);

impl Drop for BackgroundTask<'_> {
    fn drop(&mut self) {
        self.0.background.store(0, Ordering::Release);
    }
}

/// See [`SerialLock::mark_last`].
pub(crate) struct LastCall<'a>(&'a SerialLock);

impl Drop for LastCall<'_> {
    fn drop(&mut self) {
        self.0.last.store(false, Ordering::Release);
    }
}

/// A wait for the call of the thread `holder`. The first one over [`REPORT_AFTER`] tells the
/// console, unless a background task waits, which holds up nobody.
struct LongWait<'a> {
    lock: &'a SerialLock,
    holder: u64,
    since: Instant,
    told: bool,
}

impl<'a> LongWait<'a> {
    fn new(lock: &'a SerialLock, holder: u64) -> LongWait<'a> {
        LongWait {
            lock,
            holder,
            since: now(),
            told: scheduler::in_background(),
        }
    }

    /// [`SerialLock::try_take`], which the wait asks at least every second.
    fn try_take(&mut self) -> Option<Try<'a>> {
        let tried = self.lock.try_take(self.holder);
        if tried.is_none()
            && self.lock.last.load(Ordering::Acquire)
            && self.since.elapsed() >= LAST_WAIT
        {
            return Some(Try::GivenUp);
        }
        if tried.is_none() && !self.told && self.since.elapsed() >= REPORT_AFTER {
            self.told = true;
            if !self.lock.told.swap(true, Ordering::AcqRel) {
                self.tell();
            }
        }
        tried
    }

    fn tell(&self) {
        let plugin = self.lock.tag.map_or("unknown", |tag| tag.id.as_str());
        let task = self.lock.background.load(Ordering::Acquire) == self.holder;
        let what = if task { "a background task" } else { "a call" };
        let holder = crash::thread_of(self.holder).unwrap_or("unnamed");
        let here = std::thread::current();
        log::warn!(
            "Plugin {plugin} holds up the server: {} has waited {} s for {what} of the plugin to \
             return (on {holder}). The plugin is `serialized`, so its events and commands wait \
             until then{}",
            here.name().unwrap_or("a thread"),
            self.since.elapsed().as_secs(),
            if task {
                ". Its author can let such tasks run beside them: \
                 docs/plugins-scheduler.md#background-tasks"
            } else {
                ""
            }
        );
    }
}

impl Drop for LongWait<'_> {
    fn drop(&mut self) {
        // The holder returned, or this wait ends otherwise: a further long wait is told again.
        if self.told {
            self.lock.told.store(false, Ordering::Release);
        }
    }
}

/// This thread among the waiters the lock is handed to ([`Waiters::next`]) until dropped.
struct Next<'a>(&'a SerialLock);

impl<'a> Next<'a> {
    fn new(lock: &'a SerialLock) -> Next<'a> {
        lock.waiters().next.push(waker());
        Next(lock)
    }

    /// Ends a wait that was refused: the lock, if it was handed to this thread meanwhile.
    fn end(self) -> Option<SerialGuard<'a>> {
        let lock = self.0;
        drop(self);
        // Nobody hands it over any more.
        (lock.holder.load(Ordering::Acquire) == thread_token()).then_some(SerialGuard {
            lock,
            got: Got::Handed,
        })
    }
}

impl Drop for Next<'_> {
    fn drop(&mut self) {
        let me = thread_token();
        let mut waiters = self.0.waiters();
        // The last one: a wait nested in another one's serving ends first.
        if let Some(at) = waiters.next.iter().rposition(|w| w.token().get() == me) {
            waiters.next.remove(at);
        }
    }
}

/// A try of [`SerialLock::try_take`] that did not find `holder` holding the lock.
enum Try<'a> {
    /// This thread has the lock now.
    Got(SerialGuard<'a>),
    /// Another thread holds it now: the wait starts anew.
    Moved,
    /// See [`Lock::GivenUp`].
    GivenUp,
}

/// What [`SerialLock::wait`] ended with.
enum Waited<'a> {
    Locked(SerialGuard<'a>),
    Help(Waker),
    GivenUp,
}

impl Drop for SerialGuard<'_> {
    fn drop(&mut self) {
        if self.got != Got::Nested {
            self.lock.unlock(self.got == Got::Free);
        }
    }
}
