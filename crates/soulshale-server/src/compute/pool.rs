//! The built-in compute pool ([`ComputePool`]).
//!
//! Priority inversion: the workers run at a lowered OS priority (with `compute-idle` in the
//! idle class, `SCHED_IDLE`), where a preempted thread may wait seconds for the core on a busy
//! host. So no lock a tick thread (or a tick helper) takes is ever taken by a worker:
//! - background and plugin jobs are queued into a lock-free [`Inbox`]; only the threads that
//!   run them lock the sorted queue ([`Queue`]): the workers theirs, the plugin threads theirs;
//! - workers and plugin threads sleep on an [`Event`], which a queuing thread signals without
//!   a lock;
//! - the urgent queue's lock is taken at the tick threads' priority only (tick threads, tick
//!   helpers), by workers only in a pool without helpers, where they run the urgent jobs
//!   themselves (a debug assertion guards that, [`Shared::lock_urgent`]);
//! - stop and worker generations are atomics.

use std::cell::Cell;
use std::cmp;
use std::collections::{BinaryHeap, VecDeque};
use std::fmt;
use std::io;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, TryLockError};
use std::thread::JoinHandle;
use std::time::Duration;

use soulshale_platform::thread::{Event, Inbox, Listener};
use soulshale_platform::time::now;

use super::{Job, Scheduler};
use crate::budget::Budget;

/// The built-in compute pool: a fixed set of workers and tick helpers over one urgent FIFO and
/// one background priority queue.
pub struct ComputePool {
    shared: Arc<Shared>,
    threads: Mutex<Threads>,
    count: usize,
}

/// The pool's threads, for the shutdown, and the last worker generation started.
#[derive(Default)]
struct Threads {
    handles: Vec<PoolThread>,
    last_generation: u64,
}

/// A thread of the pool.
struct PoolThread {
    role: Role,
    handle: JoinHandle<()>,
    /// Whether the job it runs is plugin code, which may never return ([`Shared::run`]).
    in_plugin: Arc<AtomicBool>,
}

/// What a pool thread runs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    /// Background jobs, at the workers' priority; urgent jobs too in a pool without helpers.
    Worker,
    /// Urgent jobs only, at the priority the pool was started with.
    Helper,
    /// Jobs of [`Scheduler::spawn_plugin`] only, at the priority the pool was started with.
    Plugin,
}

impl ComputePool {
    /// Starts the plugin threads unless they run: false if they cannot, or not yet (asked
    /// from a thread at the workers' lowered priority, which they would inherit; the job
    /// runs as a background job then).
    fn start_plugin_threads(&self) -> bool {
        match self.shared.plugin_state.load(Ordering::Acquire) {
            PLUGIN_THREADS_RUNNING => return true,
            PLUGIN_THREADS_FAILED => return false,
            _ if LOWERED.get() => {
                // The next thread at the normal priority that queues a job starts them.
                self.shared.plugin_wanted.store(true, Ordering::Relaxed);
                return false;
            }
            _ => {}
        }
        let mut threads = self.threads.lock().unwrap_or_else(PoisonError::into_inner);
        let state = self.shared.plugin_state.load(Ordering::Acquire);
        if state != PLUGIN_THREADS_IDLE {
            return state == PLUGIN_THREADS_RUNNING;
        }
        let mut started = 0;
        for index in 0..self.shared.plugin_threads {
            // They outlive the worker generations of `release_memory`.
            match spawn_thread(&self.shared, Role::Plugin, index, 0) {
                Ok(thread) => {
                    threads.handles.push(thread);
                    started += 1;
                }
                Err(e) => {
                    log::warn!("Cannot start the plugin compute threads: {e}");
                    break;
                }
            }
        }
        let state = if started > 0 {
            PLUGIN_THREADS_RUNNING
        } else {
            PLUGIN_THREADS_FAILED
        };
        self.shared.plugin_state.store(state, Ordering::Release);
        started > 0
    }

    /// Queues a job for the plugin threads, or for the workers without them.
    fn spawn_normal(&self, priority: u32, plugin: bool, job: Job) {
        let own_threads = self.shared.plugin_threads > 0 && self.start_plugin_threads();
        let job = self.shared.background_job(priority, plugin, job);
        if own_threads {
            self.shared.plugin.push(job);
        } else {
            self.shared.background.push(job);
        }
    }

    /// Stops the threads after the queued jobs. A thread that is in plugin code after
    /// `plugin_wait` is left behind, and the plugin jobs still queued then are dropped; the
    /// server's own jobs all run to their end, but for those of workers at the lowered priority
    /// ([`WORKER_WAIT`]). Returns the names of the threads left behind.
    fn stop_threads(&self, plugin_wait: Duration) -> Vec<String> {
        let shared = &self.shared;
        shared.stopping.store(true, Ordering::SeqCst);
        shared.wake_all();
        let threads = std::mem::take(
            &mut self
                .threads
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .handles,
        );
        // Workers at the lowered priority may not get a core for minutes on a busy host: where
        // the system lets them, they leave the idle class. Else this thread runs what is
        // queued, and does not wait for ever for what they run. By now the worlds are saved;
        // such a job ends with the process.
        let lowered = (shared.budget.as_ref()).is_some_and(|budget| budget.lowers_workers());
        for worker in threads
            .iter()
            .filter(|thread| lowered && thread.role == Role::Worker)
        {
            soulshale_platform::thread::leave_idle(&worker.handle);
        }
        let started = now();
        let (deadline, plugin_deadline) = (started + WORKER_WAIT, started + plugin_wait);
        while lowered && now() < deadline {
            match shared.background.try_next_own() {
                Some(Next::Job { job, .. }) => run_job(job),
                Some(Next::Empty) => break,
                Some(Next::Wait(_)) | None => {
                    soulshale_platform::thread::sleep(Duration::from_millis(1));
                }
            }
        }
        let mut left = Vec::new();
        for thread in threads {
            loop {
                if thread.handle.is_finished() {
                    let _ = thread.handle.join();
                    break;
                }
                let late = now() >= plugin_deadline;
                if late {
                    // It takes no further plugin job.
                    shared.closed_to_plugins.store(true, Ordering::SeqCst);
                }
                let in_plugin = thread.in_plugin.load(Ordering::SeqCst);
                if late && in_plugin {
                    let name = thread.handle.thread().name().unwrap_or_default();
                    left.push(name.to_owned());
                    break;
                }
                if lowered && thread.role == Role::Worker && !in_plugin && now() >= deadline {
                    break;
                }
                soulshale_platform::thread::sleep(Duration::from_millis(1));
            }
        }
        if shared.closed_to_plugins.load(Ordering::SeqCst) {
            // The server's own jobs that waited behind the plugins'. Not from the queue whose
            // lock a worker at the lowered priority may hold.
            let queues = [
                Some(&shared.plugin),
                (!lowered).then_some(&shared.background),
            ];
            for queue in queues.into_iter().flatten() {
                while let Next::Job { job, .. } = queue.next(shared, None) {
                    run_job(job);
                }
            }
        }
        left
    }
}

/// The console's line about the threads a shutdown `left` in plugin code, with the plugins they
/// are in (`active`: thread, plugin).
fn left_behind(left: &[String], active: &[(String, String)]) -> Option<String> {
    if left.is_empty() {
        return None;
    }
    let mut plugins: Vec<&str> = active
        .iter()
        .filter(|(thread, _)| left.contains(thread))
        .map(|(_, plugin)| plugin.as_str())
        .collect();
    plugins.sort_unstable();
    plugins.dedup();
    let who = match plugins.as_slice() {
        [] => "A plugin".to_owned(),
        [one] => format!("Plugin {one}"),
        many => format!("Plugins {}", many.join(", ")),
    };
    Some(format!(
        "{who}: a background task still runs after {} s, the server ends without waiting for it",
        PLUGIN_WAIT.as_secs()
    ))
}

impl fmt::Debug for ComputePool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ComputePool")
            .field("workers", &self.count)
            .field("helpers", &self.shared.helpers)
            .finish_non_exhaustive()
    }
}

struct Shared {
    /// Urgent and gang jobs; see [`Shared::lock_urgent`] for who may lock it.
    urgent: Mutex<Urgent>,
    /// Wakes tick helpers (urgent jobs).
    urgent_ready: Condvar,
    /// Background jobs; its event also wakes workers for urgent jobs in a pool without helpers.
    background: Queue,
    /// Jobs of [`Scheduler::spawn_plugin`] while the pool has plugin threads.
    plugin: Queue,
    /// Submission order of background and plugin jobs (equal priorities run in this order).
    next_seq: AtomicU64,
    stopping: AtomicBool,
    /// The shutdown waits for plugins no longer: their queued jobs are dropped.
    closed_to_plugins: AtomicBool,
    /// Workers of an older generation end after their job ([`Scheduler::release_memory`]).
    generation: AtomicU64,
    /// The last generation whose start failed: those of its workers that did start end at once.
    failed_generation: AtomicU64,
    /// Jobs taken since the current generation began.
    jobs_taken: AtomicU64,
    /// Plugin threads; 0 = plugin jobs are background jobs (the workers keep the normal
    /// priority, or a pool without a budget).
    plugin_threads: usize,
    /// Whether the plugin threads run: started with the first plugin job, so a server without
    /// plugin code has none ([`PLUGIN_THREADS_IDLE`] and the others).
    plugin_state: AtomicU8,
    /// Whether a thread that cannot start them asked for the plugin threads.
    plugin_wanted: AtomicBool,
    /// Tick helpers; 0 = the workers take the urgent jobs.
    helpers: usize,
    /// Decides when background jobs may start ([`Budget::background_wait`]).
    budget: Option<Arc<Budget>>,
}

#[derive(Default)]
struct Urgent {
    jobs: VecDeque<Job>,
    /// Jobs of a gang: tick helpers take them before any other ([`Scheduler::spawn_gang`]).
    gang: VecDeque<Job>,
    /// Tick helpers waiting for work.
    idle_helpers: usize,
    /// Idle tick helpers promised to a gang (they take no urgent job meanwhile).
    reserved: usize,
}

/// A priority queue that any thread fills without a lock; only the threads that run its jobs
/// (all at one priority) lock the sorted part.
#[derive(Default)]
struct Queue {
    inbox: Inbox<BackgroundJob>,
    sorted: Mutex<BinaryHeap<BackgroundJob>>,
    /// Signalled for every queued job.
    ready: Event,
    /// Jobs queued and not taken yet.
    waiting: AtomicUsize,
}

/// What a consumer of a [`Queue`] gets.
enum Next {
    Job {
        job: Job,
        /// Whether it is plugin code.
        plugin: bool,
    },
    /// Jobs wait, but the budget holds them back this long at most.
    Wait(Duration),
    Empty,
}

impl Queue {
    fn push(&self, job: BackgroundJob) {
        self.waiting.fetch_add(1, Ordering::Relaxed);
        self.inbox.push(job);
        self.ready.notify_one();
    }

    fn next(&self, shared: &Shared, budget: Option<&Budget>) -> Next {
        let mut sorted = self.sorted.lock().unwrap_or_else(PoisonError::into_inner);
        self.inbox.drain(|job| sorted.push(job));
        if shared.closed_to_plugins.load(Ordering::SeqCst) {
            let queued = sorted.len();
            sorted.retain(|job| !job.plugin);
            let dropped = queued - sorted.len();
            self.waiting.fetch_sub(dropped, Ordering::Relaxed);
        }
        self.next_of(sorted, budget)
    }

    /// The next job, whatever the budget, for a thread that must not run plugin code: it waits
    /// while a plugin job is next. `None` while another thread holds the queue.
    fn try_next_own(&self) -> Option<Next> {
        let mut sorted = match self.sorted.try_lock() {
            Ok(sorted) => sorted,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        self.inbox.drain(|job| sorted.push(job));
        if sorted.peek().is_some_and(|job| job.plugin) {
            return Some(Next::Wait(Duration::ZERO));
        }
        Some(self.next_of(sorted, None))
    }

    fn next_of(
        &self,
        mut sorted: MutexGuard<'_, BinaryHeap<BackgroundJob>>,
        budget: Option<&Budget>,
    ) -> Next {
        if sorted.is_empty() {
            return Next::Empty;
        }
        if let Some(wait) = budget.and_then(Budget::background_wait) {
            return Next::Wait(wait);
        }
        sorted.pop().map_or(Next::Empty, |job| {
            self.waiting.fetch_sub(1, Ordering::Relaxed);
            Next::Job {
                job: job.job,
                plugin: job.plugin,
            }
        })
    }
}

struct BackgroundJob {
    priority: u32,
    seq: u64,
    /// Whether it is plugin code, which may never return.
    plugin: bool,
    job: Job,
}

impl PartialEq for BackgroundJob {
    fn eq(&self, other: &Self) -> bool {
        (self.priority, self.seq) == (other.priority, other.seq)
    }
}
impl Eq for BackgroundJob {}
impl PartialOrd for BackgroundJob {
    fn partial_cmp(&self, other: &Self) -> Option<cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for BackgroundJob {
    /// `BinaryHeap` is a max-heap: the lowest priority number and then the oldest job is
    /// the greatest.
    fn cmp(&self, other: &Self) -> cmp::Ordering {
        (other.priority, other.seq).cmp(&(self.priority, self.seq))
    }
}

impl Shared {
    /// The urgent queue: locked by tick threads and tick helpers, at the tick threads'
    /// priority. A thread at the workers' lowered priority takes it only in a pool without
    /// helpers (it runs the urgent jobs then): a background job that starts a tick phase
    /// ([`super::Compute::scope`]) would hold up the tick threads whenever it is preempted.
    fn lock_urgent(&self) -> MutexGuard<'_, Urgent> {
        debug_assert!(
            self.helpers == 0 || !LOWERED.get(),
            "a compute worker at the lowered priority took the urgent queue's lock: \
             background jobs must not start tick phases (priority inversion)"
        );
        self.urgent.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn background_job(&self, priority: u32, plugin: bool, job: Job) -> BackgroundJob {
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
        BackgroundJob {
            priority,
            seq,
            plugin,
            job,
        }
    }

    /// Runs a job a thread took; `in_plugin` is set while it is plugin code.
    fn run(&self, job: Job, plugin: bool, in_plugin: &AtomicBool) {
        self.jobs_taken.fetch_add(1, Ordering::Relaxed);
        if plugin {
            in_plugin.store(true, Ordering::SeqCst);
        }
        run_job(job);
        if plugin {
            in_plugin.store(false, Ordering::SeqCst);
        }
    }

    /// Whether a worker of `generation` should end.
    fn retired(&self, generation: u64) -> bool {
        let current = self.generation.load(Ordering::SeqCst);
        current > generation
            || (generation > current && self.failed_generation.load(Ordering::SeqCst) >= generation)
    }

    /// Wakes every sleeping pool thread (after a change of `stopping` or `generation`).
    fn wake_all(&self) {
        self.background.ready.notify_all();
        self.plugin.ready.notify_all();
        // Taken once after the change: a helper that checked under the lock waits already.
        drop(self.urgent.lock().unwrap_or_else(PoisonError::into_inner));
        self.urgent_ready.notify_all();
    }

    /// Wakes a thread for a new urgent job.
    fn wake_urgent(&self) {
        if self.helpers == 0 {
            self.background.ready.notify_one();
        } else {
            self.urgent_ready.notify_one();
        }
    }
}

impl ComputePool {
    /// Starts a pool with `workers` threads (at least one) that also run the urgent jobs.
    pub fn new(workers: usize) -> io::Result<ComputePool> {
        Self::start(workers, 0, None)
    }

    /// Starts a pool whose background jobs wait for `budget` ([`Budget::background_wait`]) and
    /// run at its worker priority, with `helpers` tick helpers for the urgent jobs (0 = the
    /// workers run them).
    pub fn with_budget(
        workers: usize,
        helpers: usize,
        budget: Arc<Budget>,
    ) -> io::Result<ComputePool> {
        Self::start(workers, helpers, Some(budget))
    }

    fn start(
        workers: usize,
        helpers: usize,
        budget: Option<Arc<Budget>>,
    ) -> io::Result<ComputePool> {
        let count = workers.max(1);
        // As many plugin threads as workers, at the normal priority (see
        // `start_plugin_threads`).
        let plugin_threads = if budget.as_ref().is_some_and(|b| b.lowers_workers()) {
            count
        } else {
            0
        };
        let shared = Arc::new(Shared {
            urgent: Mutex::new(Urgent::default()),
            urgent_ready: Condvar::new(),
            background: Queue::default(),
            plugin: Queue::default(),
            next_seq: AtomicU64::new(0),
            stopping: AtomicBool::new(false),
            closed_to_plugins: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            failed_generation: AtomicU64::new(0),
            jobs_taken: AtomicU64::new(0),
            plugin_threads,
            plugin_state: AtomicU8::new(PLUGIN_THREADS_IDLE),
            plugin_wanted: AtomicBool::new(false),
            helpers,
            budget,
        });
        if let Some(budget) = &shared.budget {
            let weak = Arc::downgrade(&shared);
            budget.set_wake(Box::new(move || {
                if let Some(shared) = weak.upgrade() {
                    shared.background.ready.notify_all();
                    shared.plugin.ready.notify_all();
                }
            }));
            let weak = Arc::downgrade(&shared);
            budget.add_idle_waker(Box::new(move || {
                if let Some(shared) = weak.upgrade() {
                    shared.wake_all();
                }
            }));
        }
        let handles = spawn_threads(&shared, count, 0).inspect_err(|_| {
            shared.stopping.store(true, Ordering::SeqCst);
            shared.wake_all();
        })?;
        Ok(ComputePool {
            shared,
            threads: Mutex::new(Threads {
                handles,
                last_generation: 0,
            }),
            count,
        })
    }
}

/// How long a shutdown waits for the jobs that workers at the lowered priority run.
const WORKER_WAIT: Duration = Duration::from_secs(1);

/// How long a shutdown waits for plugin code, which may never return.
const PLUGIN_WAIT: Duration = Duration::from_secs(10);

/// No plugin job came yet: the plugin threads are not started.
const PLUGIN_THREADS_IDLE: u8 = 0;
/// The plugin threads run.
const PLUGIN_THREADS_RUNNING: u8 = 1;
/// The plugin threads could not start: plugin jobs are background jobs.
const PLUGIN_THREADS_FAILED: u8 = 2;

thread_local! {
    /// Whether this thread runs at the workers' lowered priority: threads it starts would
    /// inherit it, and it must not take the tick threads' locks.
    static LOWERED: Cell<bool> = const { Cell::new(false) };
    /// Whether this thread is a tick helper of the pool.
    static TICK_HELPER: Cell<bool> = const { Cell::new(false) };
}

/// Whether the calling thread is a tick helper (at the tick threads' OS priority).
pub(crate) fn on_tick_helper() -> bool {
    TICK_HELPER.get()
}

/// Whether the calling thread is a compute worker at the lowered priority.
pub(crate) fn on_lowered_worker() -> bool {
    LOWERED.get()
}

/// Starts the `workers` workers and the tick helpers of `generation`.
fn spawn_threads(
    shared: &Arc<Shared>,
    workers: usize,
    generation: u64,
) -> io::Result<Vec<PoolThread>> {
    let roles = (0..workers)
        .map(|index| (Role::Worker, index))
        .chain((0..shared.helpers).map(|index| (Role::Helper, index)));
    roles
        .map(|(role, index)| spawn_thread(shared, role, index, generation))
        .collect()
}

/// Starts thread `index` of `role` and `generation`.
fn spawn_thread(
    shared: &Arc<Shared>,
    role: Role,
    index: usize,
    generation: u64,
) -> io::Result<PoolThread> {
    let shared = Arc::clone(shared);
    let in_plugin = Arc::new(AtomicBool::new(false));
    let busy = Arc::clone(&in_plugin);
    let name = match role {
        Role::Worker => format!("Compute #{index}"),
        Role::Helper => format!("Tick helper #{index}"),
        Role::Plugin => format!("Plugin compute #{index}"),
    };
    let handle = soulshale_platform::thread::named(name).spawn(move || match role {
        Role::Worker => {
            if let Some(budget) = &shared.budget {
                budget.worker_started();
                LOWERED.set(budget.lowers_workers());
            }
            worker(&shared, generation, &busy);
        }
        Role::Helper => {
            TICK_HELPER.set(true);
            helper(&shared, generation);
        }
        Role::Plugin => plugin_worker(&shared, &busy),
    })?;
    Ok(PoolThread {
        role,
        handle,
        in_plugin,
    })
}

/// A tick helper: runs gang jobs and urgent jobs as they come. While helpers are reserved
/// for a gang, it takes urgent jobs only if enough other helpers stay idle for the gang.
fn helper(shared: &Shared, generation: u64) {
    let mut urgent = shared.lock_urgent();
    loop {
        if shared.retired(generation) {
            return;
        }
        let job = match urgent.gang.pop_front() {
            Some(job) => Some(job),
            None if urgent.idle_helpers >= urgent.reserved => urgent.jobs.pop_front(),
            None => None,
        };
        match job {
            Some(job) => {
                drop(urgent);
                shared.jobs_taken.fetch_add(1, Ordering::Relaxed);
                run_job(job);
                urgent = shared.lock_urgent();
            }
            None if shared.stopping.load(Ordering::SeqCst) => return,
            None if release_due(shared) => {
                drop(urgent);
                release_thread_memory(shared);
                urgent = shared.lock_urgent();
            }
            None => {
                urgent.idle_helpers += 1;
                urgent = shared
                    .urgent_ready
                    .wait(urgent)
                    .unwrap_or_else(PoisonError::into_inner);
                urgent.idle_helpers -= 1;
            }
        }
    }
}

/// A worker: background jobs by priority (and urgent jobs first in a pool without helpers).
fn worker(shared: &Shared, generation: u64, in_plugin: &AtomicBool) {
    let mut listening = None;
    loop {
        if shared.retired(generation) {
            // Replaced by a fresh thread: ending this one frees what it kept.
            return;
        }
        let urgent = if shared.helpers == 0 {
            shared.lock_urgent().jobs.pop_front()
        } else {
            None
        };
        let next = match urgent {
            Some(job) => Next::Job { job, plugin: false },
            None => shared.background.next(shared, shared.budget.as_deref()),
        };
        let ready = &shared.background.ready;
        if !take(shared, next, in_plugin, ready, &mut listening) {
            return;
        }
    }
}

/// A plugin thread: runs the jobs of [`Scheduler::spawn_plugin`] when the budget lets
/// background jobs start, like a worker but at the normal priority.
fn plugin_worker(shared: &Shared, in_plugin: &AtomicBool) {
    let mut listening = None;
    loop {
        let next = shared.plugin.next(shared, shared.budget.as_deref());
        let ready = &shared.plugin.ready;
        if !take(shared, next, in_plugin, ready, &mut listening) {
            return;
        }
    }
}

/// One step of a worker or plugin thread with what its queue gave: runs the job, or sleeps on
/// `ready`. A thread sleeps only after it registered (`listening`) and then found nothing, so
/// no job queued in between is missed. False when the thread should end.
fn take<'a>(
    shared: &Shared,
    next: Next,
    in_plugin: &AtomicBool,
    ready: &'a Event,
    listening: &mut Option<Listener<'a>>,
) -> bool {
    let sleep = match next {
        Next::Job { job, plugin } => {
            drop(listening.take());
            shared.run(job, plugin, in_plugin);
            return true;
        }
        Next::Wait(wait) => Some(wait),
        Next::Empty if shared.stopping.load(Ordering::SeqCst) => return false,
        Next::Empty if release_due(shared) => {
            drop(listening.take());
            release_thread_memory(shared);
            return true;
        }
        Next::Empty => None,
    };
    match listening.take() {
        Some(listener) => listener.wait(sleep),
        None => *listening = Some(ready.listen()),
    }
    true
}

/// Whether this thread, out of work, should first hand back what its allocator heap keeps
/// ([`Budget::release_thread_memory`]).
fn release_due(shared: &Shared) -> bool {
    shared
        .budget
        .as_ref()
        .is_some_and(|budget| budget.thread_release_due())
}

/// See [`release_due`]; runs without any queue lock.
fn release_thread_memory(shared: &Shared) {
    if let Some(budget) = &shared.budget {
        budget.release_thread_memory();
    }
}

fn run_job(job: Job) {
    if panic::catch_unwind(AssertUnwindSafe(job)).is_err() {
        log::error!("A compute job panicked; the job was dropped");
    }
}

impl Scheduler for ComputePool {
    fn workers(&self) -> usize {
        self.count
    }

    fn phase_helpers(&self) -> usize {
        match self.shared.helpers {
            0 => self.count,
            helpers => helpers,
        }
    }

    fn spawn_urgent(&self, job: Job) {
        self.shared.lock_urgent().jobs.push_back(job);
        self.shared.wake_urgent();
    }

    fn try_spawn_urgent(&self, job: Job) -> Result<(), Job> {
        debug_assert!(
            self.shared.helpers == 0 || !LOWERED.get(),
            "a compute worker at the lowered priority queued an urgent job"
        );
        match self.shared.urgent.try_lock() {
            Ok(mut urgent) => urgent.jobs.push_back(job),
            Err(TryLockError::Poisoned(poisoned)) => {
                poisoned.into_inner().jobs.push_back(job);
            }
            Err(TryLockError::WouldBlock) => return Err(job),
        }
        self.shared.wake_urgent();
        Ok(())
    }

    fn spawn_background(&self, priority: u32, job: Job) {
        if self.shared.plugin_wanted.load(Ordering::Relaxed) && !LOWERED.get() {
            self.shared.plugin_wanted.store(false, Ordering::Relaxed);
            self.start_plugin_threads();
        }
        let job = self.shared.background_job(priority, false, job);
        self.shared.background.push(job);
    }

    fn background_waits(&self) -> bool {
        self.shared.background.waiting.load(Ordering::Relaxed) > 0
    }

    fn has_normal_threads(&self) -> bool {
        self.shared.plugin_threads > 0 && self.start_plugin_threads()
    }

    fn spawn_plugin(&self, priority: u32, job: Job) {
        self.spawn_normal(priority, true, job);
    }

    fn spawn_beside_plugins(&self, priority: u32, job: Job) {
        self.spawn_normal(priority, false, job);
    }

    fn reserve_gang(&self, want: usize) -> usize {
        if self.shared.helpers == 0 {
            return 0;
        }
        let mut urgent = self.shared.lock_urgent();
        let free = urgent
            .idle_helpers
            .saturating_sub(urgent.reserved + urgent.gang.len());
        let granted = want.min(free);
        urgent.reserved += granted;
        granted
    }

    fn spawn_gang(&self, jobs: Vec<Job>, reserved: usize) {
        let mut urgent = self.shared.lock_urgent();
        urgent.reserved = urgent.reserved.saturating_sub(reserved);
        let mut overflow = Vec::new();
        for (i, job) in jobs.into_iter().enumerate() {
            if i < reserved {
                urgent.gang.push_back(job);
            } else {
                overflow.push(job);
            }
        }
        let overflowed = !overflow.is_empty();
        urgent.jobs.extend(overflow);
        drop(urgent);
        self.shared.urgent_ready.notify_all();
        if overflowed && self.shared.helpers == 0 {
            self.shared.background.ready.notify_all();
        }
    }

    fn help(&self) -> bool {
        let job = self.shared.lock_urgent().jobs.pop_front();
        match job {
            Some(job) => {
                // Scope jobs catch their own panics; this only guards foreign urgent jobs.
                run_job(job);
                true
            }
            None => false,
        }
    }

    fn spawn_thread(&self, name: String, body: Job) -> io::Result<JoinHandle<()>> {
        soulshale_platform::thread::named(name).spawn(body)
    }

    fn release_memory(&self) {
        let mut threads = self.threads.lock().unwrap_or_else(PoisonError::into_inner);
        let shared = &self.shared;
        if shared.jobs_taken.load(Ordering::Relaxed) == 0 || shared.stopping.load(Ordering::SeqCst)
        {
            // Fresh threads keep nothing.
            return;
        }
        // Fresh workers first (they run alongside until the generation changes); the old
        // ones are only retired once all of them exist, and end after the job they run.
        threads.last_generation += 1;
        let generation = threads.last_generation;
        match spawn_threads(shared, self.count, generation) {
            Ok(fresh) => {
                shared.jobs_taken.store(0, Ordering::Relaxed);
                shared.generation.store(generation, Ordering::SeqCst);
                threads
                    .handles
                    .retain(|thread| !thread.handle.is_finished());
                threads.handles.extend(fresh);
            }
            Err(e) => {
                // Those that did start end at once.
                shared.failed_generation.store(generation, Ordering::SeqCst);
                log::warn!("Cannot replace the compute workers: {e}");
            }
        }
        drop(threads);
        shared.wake_all();
    }

    fn shutdown(&self) {
        let left = self.stop_threads(PLUGIN_WAIT);
        if let Some(line) = left_behind(&left, &soulshale_plugin_host::crash::active_plugins()) {
            log::warn!("{line}");
        }
    }
}

#[cfg(test)]
#[path = "pool_tests.rs"]
mod tests;
