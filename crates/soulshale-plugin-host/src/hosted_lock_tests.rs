//! The waits for the lock of a hosting plugin against the locks of serialized plugins.

use core::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Barrier};

use soulshale_abi::hosting::{HostedLock, lock_wait};
use soulshale_abi::{Bool, status};

use crate::api::route::tests::plugin_named;
use crate::serial_lock::SerialLock;
use crate::{Plugin, PluginHost};

/// A lock as a hosting plugin has it: its holder's token.
#[derive(Default)]
struct Hosted(AtomicU64);

/// A call that needs a [`Hosted`].
struct Call<'a> {
    lock: &'a Hosted,
    /// The threads it ran on.
    ran: &'a AtomicU32,
}

fn token() -> u64 {
    soulshale_handover::thread_token().get()
}

unsafe extern "C" fn try_lock(user: *mut c_void) -> Bool {
    // SAFETY: the call of `Hosted::run`.
    let call = unsafe { &*user.cast::<Call<'_>>() };
    let free = call
        .lock
        .0
        .compare_exchange(0, token(), Ordering::SeqCst, Ordering::Relaxed);
    Bool::from(free.is_ok())
}

unsafe extern "C" fn run_here(user: *mut c_void) -> Bool {
    // SAFETY: as above.
    let call = unsafe { &*user.cast::<Call<'_>>() };
    assert_eq!(call.lock.0.load(Ordering::SeqCst), token(), "on the holder");
    call.ran.fetch_add(1, Ordering::Relaxed);
    1
}

impl Hosted {
    fn unlock(&self) {
        self.0.store(0, Ordering::SeqCst);
        super::wake(std::ptr::from_ref(&self.0).addr());
    }

    /// Makes a call that needs the lock, which counts in `ran`; `nests`: it can run on the
    /// thread that holds it.
    fn run(&self, plugin: &Plugin, ran: &AtomicU32, nests: bool) -> u32 {
        let call = Call { lock: self, ran };
        let user = std::ptr::from_ref(&call).cast_mut().cast::<c_void>();
        // SAFETY: the record and the call live during the wait.
        if unsafe { try_lock(user) } == 0 {
            let lock = HostedLock {
                size: soulshale_abi::size_of::<HostedLock>(),
                ctx: std::ptr::null_mut(),
                holder: std::ptr::from_ref(&self.0).cast(),
                try_lock,
                call: nests.then_some(run_here),
                user,
            };
            // SAFETY: as above.
            let ended = unsafe { super::wait(plugin, &lock) }.expect("a valid lock");
            if ended != lock_wait::TAKEN {
                return ended;
            }
        }
        ran.fetch_add(1, Ordering::Relaxed);
        self.unlock();
        lock_wait::TAKEN
    }
}

fn two_plugins(second: Option<SerialLock>) -> (PluginHost, Arc<Plugin>, Arc<Plugin>) {
    let host = PluginHost::empty();
    let first = plugin_named(&host, "first", Some(SerialLock::default()));
    let second = plugin_named(&host, "second", second);
    (host, first, second)
}

/// A serialized plugin's handler on one thread calls into a hosted plugin while that one calls
/// into the serialized plugin on another thread: both calls run, whichever thread waits last
/// and whether the hosted plugin's call can run on the other thread or not.
#[test]
fn a_serialized_and_a_hosted_plugin_calling_each_other_both_run() {
    for nests in [true, false] {
        for _ in 0..if cfg!(miri) { 2 } else { 50 } {
            let (_host, serial, hosting) = two_plugins(None);
            let (lock, inside) = (Hosted::default(), Barrier::new(2));
            let (into_hosted, into_serial) = (AtomicU32::new(0), AtomicU32::new(0));
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    let ran = serial.call("a handler", || {
                        inside.wait();
                        let ended = lock.run(&hosting, &into_hosted, nests);
                        assert_ne!(ended, lock_wait::REFUSED);
                        status::OK
                    });
                    assert_eq!(ran, status::OK);
                });
                scope.spawn(|| {
                    // The server called the hosted plugin, which took its lock.
                    let ran = hosting.call("a hosted handler", || {
                        lock.0.store(token(), Ordering::SeqCst);
                        inside.wait();
                        let ran = serial.call("a nested handler", || {
                            into_serial.fetch_add(1, Ordering::Relaxed);
                            status::OK
                        });
                        lock.unlock();
                        ran
                    });
                    assert_eq!(ran, status::OK);
                });
            });
            assert_eq!(into_hosted.load(Ordering::Relaxed), 1);
            assert_eq!(into_serial.load(Ordering::Relaxed), 1);
        }
    }
}

/// Serialized plugin A on the overworld thread calls into B while B on the nether thread calls
/// into A: both calls run and neither thread hangs.
#[test]
fn two_serialized_plugins_calling_each_other_on_two_threads_both_run() {
    for _ in 0..if cfg!(miri) { 2 } else { 50 } {
        let (_host, a, b) = two_plugins(Some(SerialLock::default()));
        let (inside, ran) = (Barrier::new(2), AtomicU32::new(0));
        std::thread::scope(|scope| {
            for (own, other) in [(&a, &b), (&b, &a)] {
                let (inside, ran) = (&inside, &ran);
                scope.spawn(move || {
                    let status = own.call("a handler", || {
                        inside.wait();
                        other.call("a nested handler", || {
                            ran.fetch_add(1, Ordering::Relaxed);
                            status::OK
                        })
                    });
                    assert_eq!(status, status::OK);
                });
            }
        });
        assert_eq!(ran.load(Ordering::Relaxed), 2);
    }
}

/// The same with plugins that cannot run nested in their own call (the state of the SDK's
/// serialized plugins is in use then): an event no handler could decide ends cancelled.
#[test]
fn an_event_a_plugin_in_use_cannot_decide_fails_closed() {
    let kind = soulshale_abi::events::event::BLOCK_BREAK;
    for _ in 0..if cfg!(miri) { 2 } else { 50 } {
        let (_host, a, b) = two_plugins(Some(SerialLock::default()));
        let (inside, decided) = (Barrier::new(2), AtomicU32::new(0));
        let in_use = [AtomicU32::new(0), AtomicU32::new(0)];
        std::thread::scope(|scope| {
            for (own, other, mine, its) in [
                (&a, &b, &in_use[0], &in_use[1]),
                (&b, &a, &in_use[1], &in_use[0]),
            ] {
                let (inside, decided) = (&inside, &decided);
                scope.spawn(move || {
                    let ran = own.call("a handler", || {
                        mine.store(1, Ordering::Relaxed);
                        inside.wait();
                        let event = Some((kind, false));
                        let answer = other.enter("an event handler", event, true, (), |()| {
                            if its.load(Ordering::Relaxed) != 0 {
                                return status::WRONG_PHASE;
                            }
                            decided.fetch_add(1, Ordering::Relaxed);
                            status::OK
                        });
                        mine.store(0, Ordering::Relaxed);
                        assert!(answer == status::OK || other.fails_closed(answer, kind));
                        status::OK
                    });
                    assert_eq!(ran, status::OK);
                });
            }
        });
        assert!(
            decided.load(Ordering::Relaxed) <= 1,
            "one waits for the other"
        );
    }
}

/// The state of a serialized plugin: whether a call of it runs, and whether an event found it so.
static IN_USE: AtomicU32 = AtomicU32::new(0);
static ASKED_IN_USE: AtomicU32 = AtomicU32::new(0);

/// A handler as the SDK's: it answers `WRONG_PHASE` while the plugin's state is in use.
extern "C" fn takes_batches(
    _: *mut c_void,
    _: soulshale_abi::Ctx,
    _: *mut soulshale_abi::EventHeader,
) -> soulshale_abi::Status {
    if IN_USE.load(Ordering::SeqCst) == 0 {
        return status::OK;
    }
    ASKED_IN_USE.fetch_add(1, Ordering::SeqCst);
    status::WRONG_PHASE
}

/// [`an_event_a_plugin_in_use_cannot_decide_fails_closed`] for a batch: every event of it.
#[test]
fn a_batch_a_plugin_in_use_cannot_decide_fails_closed() {
    use soulshale_abi::events::{PhysicsEntry, SubscribeSpec, event, subscribe_flag};
    let pos = soulshale_abi::BlockPos { x: 0, y: 0, z: 0 };
    let entry = PhysicsEntry {
        pos,
        state: 1,
        source: pos,
        cancelled: 0,
    };
    // Which of the two threads waits last, and so whose call the other runs, is up to them.
    for _ in 0..1000 {
        let (host, a, b) = two_plugins(Some(SerialLock::default()));
        let spec = SubscribeSpec {
            size: soulshale_abi::size_of::<SubscribeSpec>(),
            kind: event::BLOCK_PHYSICS,
            priority: 0,
            flags: subscribe_flag::BATCH,
            run: takes_batches,
            drop: None,
            user: std::ptr::null_mut(),
        };
        assert!(host.inner.events.add(&b, &spec).is_ok());
        let (inside, before) = (Barrier::new(2), ASKED_IN_USE.load(Ordering::SeqCst));
        let mut entries = [entry; 2];
        std::thread::scope(|scope| {
            scope.spawn(|| {
                b.call("a handler", || {
                    IN_USE.store(1, Ordering::SeqCst);
                    inside.wait();
                    a.call("a nested handler", || status::OK);
                    IN_USE.store(0, Ordering::SeqCst);
                    status::OK
                })
            });
            a.call("a handler", || {
                inside.wait();
                std::thread::sleep(std::time::Duration::from_millis(1));
                let taker = host.physics_batch_taker().expect("it takes batches");
                let changed = AtomicU32::new(0);
                host.physics_batch(&taker, None, (0, 2), (&changed, None), &mut entries);
                status::OK
            });
        });
        let undecided = ASKED_IN_USE.load(Ordering::SeqCst) != before;
        assert_eq!(entries.map(|e| e.cancelled != 0), [undecided; 2]);
        if undecided {
            return;
        }
    }
    panic!("the handler never ran while its plugin was in use");
}

/// `wait_lock` refuses a record it cannot use.
#[test]
fn a_lock_without_a_holder_is_refused() {
    let (_host, _, hosting) = two_plugins(None);
    let mut lock = HostedLock {
        size: soulshale_abi::size_of::<HostedLock>(),
        ctx: std::ptr::null_mut(),
        holder: std::ptr::null(),
        try_lock,
        call: None,
        user: std::ptr::null_mut(),
    };
    // SAFETY: refused before its functions run.
    assert!(unsafe { super::wait(&hosting, &lock) }.is_err());
    lock.size = 4;
    // SAFETY: as above.
    assert!(unsafe { super::wait(&hosting, &lock) }.is_err());
}

/// In a call that must not wait, a lock another thread has is refused at once, also when the call
/// could run there; a free one is taken.
#[test]
fn a_call_that_must_not_wait_is_refused() {
    let host = PluginHost::empty();
    let layer = plugin_named(&host, "layer", None);
    let (lock, ran) = (Hosted(AtomicU64::new(u64::MAX)), AtomicU32::new(0));
    let _no_wait = crate::no_wait::set(true);
    assert_eq!(lock.run(&layer, &ran, true), lock_wait::REFUSED);
    assert_eq!(ran.load(Ordering::Relaxed), 0);
    lock.unlock();
    assert_eq!(lock.run(&layer, &ran, true), lock_wait::TAKEN);
}

/// A chunk job needs a hosted plugin that cannot run nested, while the holder of its lock waits
/// for the chunk: the call is refused instead of both waiting for each other.
#[test]
fn a_chunk_job_is_refused_by_a_hosted_plugin_that_waits_for_the_chunk() {
    use soulshale_handover::{Wait, as_job, owner_wait};
    let (_host, _, hosting) = two_plugins(None);
    let (lock, ran) = (Hosted::default(), AtomicU32::new(0));
    let (send, done) = std::sync::mpsc::channel();
    let ended = std::thread::scope(|scope| {
        hosting.call("a hosted handler", || {
            lock.0.store(token(), Ordering::SeqCst);
            scope.spawn(|| send.send(as_job(1, || lock.run(&hosting, &ran, false))));
            let ended = owner_wait(Wait::ChunkLoad, || done.try_recv().ok());
            lock.unlock();
            assert_eq!(ended, lock_wait::REFUSED);
            status::OK
        })
    });
    assert_eq!(ended, status::OK);
    assert_eq!(ran.load(Ordering::Relaxed), 0);
}
