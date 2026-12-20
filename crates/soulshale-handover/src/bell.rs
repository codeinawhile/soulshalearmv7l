//! Each thread's doorbell, and the blocking waits of owners ([`owner_wait`]) with their
//! diagnostics.

use std::fmt::Write as _;

use crate::lend::{self, Core};
use crate::sync::{
    Arc, AtomicBool, AtomicU32, Duration, Instant, Mutex, Ordering, Sleep, lock, now,
};
use crate::{LOG_AFTER, REPORT_AFTER, Wait};

/// What wakes a thread from its waits: a request for a world it holds, a lender that hands a
/// world over, a caller that hands one back or goes idle.
#[derive(Debug)]
pub(crate) struct Doorbell {
    rung: AtomicBool,
    /// How many lends of this thread wait for their world to come back (nested): it cannot
    /// take a world offered to it meanwhile (`lend`, liveness).
    pub(crate) lending: AtomicU32,
    /// The order of the doorbells, which decides who withdraws an offer (`lend`, liveness).
    pub(crate) rank: u64,
    sleep: Sleep,
    /// The thread's name, for the wait chains.
    thread: String,
    /// What the thread waits for while it sleeps in a wait (and the token of the lock holder
    /// it waits for), for the wait chains; from the start of a wait whose target or holder is
    /// known.
    waiting: Mutex<Option<Waiting>>,
}

/// What a thread waits for, in [`Doorbell::waiting`].
#[derive(Clone, Debug)]
struct Waiting {
    wait: Wait,
    target: Option<Target>,
    /// The token of the lock holder the thread waits for.
    holder: Option<u64>,
}

/// Whom a waiting thread waits for, for the wait chains.
#[derive(Clone, Debug)]
pub(crate) enum Target {
    /// A world: next in the chain is the thread holding it.
    World(Arc<Core>),
    /// The thread its world is lent to.
    Thread(Arc<Doorbell>),
}

impl Doorbell {
    fn new() -> Doorbell {
        Doorbell {
            rung: AtomicBool::new(false),
            lending: AtomicU32::new(0),
            rank: {
                // Only distinct and in creation order; not shared state.
                static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
            },
            sleep: Sleep::default(),
            thread: std::thread::current()
                .name()
                .unwrap_or("an unnamed thread")
                .to_owned(),
            waiting: Mutex::new(None),
        }
    }

    /// Wakes the thread from its current or next wait.
    pub(crate) fn ring(&self) {
        self.rung.store(true, Ordering::Release);
        self.sleep.notify();
    }
}

#[cfg(not(loom))]
std::thread_local! {
    static BELL: Arc<Doorbell> = Arc::new(Doorbell::new());
}

#[cfg(loom)]
loom::thread_local! {
    static BELL: Arc<Doorbell> = Arc::new(Doorbell::new());
}

/// The calling thread's doorbell. A thread that is ending gets a new one nobody rings; it
/// does not wait for worlds any more.
pub(crate) fn bell() -> Arc<Doorbell> {
    BELL.try_with(Arc::clone)
        .unwrap_or_else(|_| Arc::new(Doorbell::new()))
}

/// Wakes a thread from its [`owner_wait`]: for the end of a wait that does not wake by itself
/// (a lock that is released rings the threads waiting for it).
#[derive(Clone, Debug)]
pub struct Waker(Arc<Doorbell>);

impl Waker {
    /// Wakes the thread; its wait checks its condition again.
    pub fn wake(&self) {
        self.0.ring();
    }
}

/// The [`Waker`] of the calling thread.
pub fn waker() -> Waker {
    Waker(bell())
}

/// What a wait's check found.
pub(crate) enum Check<R> {
    /// The wait is over.
    Done(R),
    /// Not yet: sleep at most this long, or until the doorbell rings.
    Sleep(Duration),
}

/// Blocks until `ready` gives a value. Every blocking wait of a thread that may own a world
/// goes through here (lint `owner_waits`): while it waits, it lends the worlds this thread
/// holds ([`crate::Slot::hold`]) to the threads that wait for them, so no wait cycle can form.
/// `ready` is checked when the doorbell rings and at least every [`Wait`] poll interval.
pub fn owner_wait<R>(wait: Wait, ready: impl FnMut() -> Option<R>) -> R {
    owner_wait_for(wait, None, ready)
}

/// [`owner_wait`] for a wait that ends only when the thread of `holder` goes on (the holder
/// of a lock): its requests for a world this thread owns but cannot lend now are declined
/// instead of waiting for this thread forever.
pub fn owner_wait_for<R>(
    wait: Wait,
    holder: Option<ThreadToken>,
    mut ready: impl FnMut() -> Option<R>,
) -> R {
    let poll = wait.poll();
    let waiting_for = holder.map(|t| t.0);
    wait_for(wait, None, waiting_for, || {
        ready().map_or(Check::Sleep(poll), Check::Done)
    })
}

/// A thread's identity for [`owner_wait_for`]: never 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreadToken(u64);

impl ThreadToken {
    /// The token as a number (never 0), to keep in an atomic.
    pub fn get(self) -> u64 {
        self.0
    }

    /// The token of a number from [`ThreadToken::get`]; `None` for 0.
    pub fn from_raw(raw: u64) -> Option<ThreadToken> {
        (raw != 0).then_some(ThreadToken(raw))
    }
}

/// The calling thread's [`ThreadToken`] (one thread-local read).
pub fn thread_token() -> ThreadToken {
    BELL.try_with(|bell| ThreadToken(bell.rank))
        .unwrap_or_else(|_| ThreadToken(bell().rank))
}

/// [`owner_wait`] with a check that says how long to sleep, and whom the thread waits for.
pub(crate) fn wait_for<R>(
    wait: Wait,
    target: Option<Target>,
    waiting_for: Option<u64>,
    mut check: impl FnMut() -> Check<R>,
) -> R {
    let mut watch = Watch::new(wait, target, waiting_for);
    let bell = Arc::clone(&watch.bell);
    loop {
        // A ring after `listen` ends the sleep below; whatever rang before it (a request, a
        // changed condition) the check and the serving after it see.
        let listener = bell.sleep.listen();
        bell.rung.store(false, Ordering::Relaxed);
        // The own condition first: a world offered to this thread is taken before it lends
        // its own (`lend`, offers).
        let timeout = match check() {
            Check::Done(result) => return result,
            Check::Sleep(timeout) => timeout,
        };
        if lend::serve_holds(wait, waiting_for) {
            continue;
        }
        watch.sleeping();
        Sleep::wait(listener, timeout.min(REPORT_AFTER));
    }
}

/// A blocking wait of an owner that sleeps on a wake-up of its own with a short timeout (a
/// channel's receive, the event of a fork-join), where [`owner_wait`] would wake later than
/// that wake-up. Call [`PollingWait::serve`] before each sleep: it serves and declines as
/// [`owner_wait`] does, within one sleep of a request, and the wait shows in the wait chains
/// and the logs alike.
#[derive(Debug)]
pub struct PollingWait(Watch);

impl PollingWait {
    /// A wait of this kind starts.
    pub fn new(wait: Wait) -> PollingWait {
        PollingWait(Watch::new(wait, None, None))
    }

    /// Before a sleep of the wait.
    pub fn serve(&mut self) {
        lend::serve_holds(self.0.wait, None);
        self.0.sleeping();
    }
}

/// The diagnostics of one blocking wait: what the thread waits for while it sleeps (for the
/// wait chains), a warning with the chain after [`REPORT_AFTER`], and a debug log of a wait
/// over [`LOG_AFTER`] when it ends.
#[derive(Debug)]
struct Watch {
    bell: Arc<Doorbell>,
    wait: Wait,
    target: Option<Target>,
    holder: Option<u64>,
    since: Option<Instant>,
    reported: bool,
    /// What the thread waited for before this wait (an outer wait this one is nested in, as a
    /// lend in a wait for a world): it shows in the wait chains again when this one ends.
    outer: Option<Waiting>,
}

impl Watch {
    /// A wait for `target` or the lock holder `holder` shows in the wait chains from its
    /// start: a request it declines because it would close a cycle ([`waited_for`]) must see
    /// it before this thread first sleeps.
    fn new(wait: Wait, target: Option<Target>, holder: Option<u64>) -> Watch {
        let bell = bell();
        let outer = lock(&bell.waiting).clone();
        if target.is_some() || holder.is_some() {
            *lock(&bell.waiting) = Some(Waiting {
                wait,
                target: target.clone(),
                holder,
            });
        }
        Watch {
            bell,
            wait,
            target,
            holder,
            since: None,
            reported: false,
            outer,
        }
    }

    /// The thread is about to sleep.
    fn sleeping(&mut self) {
        let at = now();
        let since = *self.since.get_or_insert_with(|| {
            *lock(&self.bell.waiting) = Some(Waiting {
                wait: self.wait,
                target: self.target.clone(),
                holder: self.holder,
            });
            at
        });
        if !self.reported && self.wait.reported() && at.duration_since(since) >= REPORT_AFTER {
            self.reported = true;
            log::warn!("A thread waits longer than 1 s: {}", chain(&self.bell));
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let Some(since) = self.since else {
            if self.target.is_some() || self.holder.is_some() {
                *lock(&self.bell.waiting) = self.outer.take();
            }
            return;
        };
        *lock(&self.bell.waiting) = self.outer.take();
        let waited = now().duration_since(since);
        if waited >= LOG_AFTER {
            log::debug!(
                "'{}' waited {} µs for {}{}",
                self.bell.thread,
                waited.as_micros(),
                self.wait.what(),
                self.target.as_ref().map_or(String::new(), Target::named)
            );
        }
    }
}

impl Target {
    /// The world's name, or the thread's, as it follows the kind of wait.
    fn named(&self) -> String {
        match self {
            Target::World(core) => format!(" {}", core.name),
            Target::Thread(bell) => format!(" from '{}'", bell.thread),
        }
    }
}

/// The chain of waits from `start`: whom it waits for, whom that one waits for, … until a
/// thread that runs, a wait for no known thread, or a cycle.
fn chain(start: &Arc<Doorbell>) -> String {
    let mut out = String::new();
    let mut seen: Vec<*const Doorbell> = Vec::new();
    let mut at = Arc::clone(start);
    loop {
        if seen.contains(&std::ptr::from_ref(&*at)) {
            out.push_str(" (a cycle)");
            break;
        }
        seen.push(std::ptr::from_ref(&*at));
        let waiting = lock(&at.waiting).clone();
        let Some(Waiting { wait, target, .. }) = waiting else {
            let _ = write!(out, "'{}' runs", at.thread);
            break;
        };
        let _ = write!(out, "'{}' waits for {}", at.thread, wait.what());
        let Some(target) = target else {
            break;
        };
        out.push_str(&target.named());
        at = match target {
            Target::Thread(bell) => bell,
            Target::World(core) => {
                let Some(holder) = core.holder() else {
                    out.push_str(" (its owner has not reached a safe point yet)");
                    break;
                };
                holder
            }
        };
        out.push_str(" → ");
    }
    out
}

/// The tokens of the threads the thread of `start` waits for, directly or through their own
/// waits, as far as the wait chain reaches (the holder of a lock one of them waits for ends
/// it): a request of one of these threads for a world `start` cannot lend now waits for
/// `start`'s own wait, so it would close a cycle.
pub(crate) fn waited_for(start: &Arc<Doorbell>) -> Vec<u64> {
    let mut ranks = Vec::new();
    let mut at = Arc::clone(start);
    loop {
        let Some(Waiting { target, holder, .. }) = lock(&at.waiting).clone() else {
            break;
        };
        if let Some(holder) = holder
            && !ranks.contains(&holder)
        {
            ranks.push(holder);
        }
        let next = match target {
            Some(Target::Thread(bell)) => bell,
            Some(Target::World(core)) => match core.holder() {
                Some(holder) => holder,
                None => break,
            },
            None => break,
        };
        if next.rank == start.rank || ranks.contains(&next.rank) {
            break;
        }
        ranks.push(next.rank);
        at = next;
    }
    ranks
}
