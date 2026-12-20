//! The handover with real threads: safe points, leases, and the wait cycles that must not
//! hang (A ↔ B, a chain, a lock wait, a generator join).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::{Lend, Refused, Slot, Wait, as_generator, as_part, end_leases, owner_wait, waker};

/// A world of the tests: a list of what was done to it.
struct Log;

impl Lend for Log {
    type World<'a> = Vec<&'static str>;
}

/// A world borrowed from its owner, as a hook site's view is.
struct View;

trait Push {
    fn push(&mut self, entry: &'static str);
}

impl Push for Vec<&'static str> {
    fn push(&mut self, entry: &'static str) {
        Vec::push(self, entry);
    }
}

impl Lend for View {
    type World<'a> = dyn Push + 'a;
}

fn spawn<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> std::thread::JoinHandle<R> {
    soulshale_platform::thread::named("handover test".into())
        .spawn(f)
        .expect("spawn")
}

#[test]
fn a_caller_runs_at_the_owners_safe_point() {
    let slot = Arc::new(Slot::<Log>::new("a"));
    let done = Arc::new(AtomicBool::new(false));
    let caller = {
        let (slot, done) = (Arc::clone(&slot), Arc::clone(&done));
        spawn(move || {
            let len = slot.call(false, |w, _| {
                w.push("caller");
                w.len()
            });
            end_leases();
            done.store(true, Ordering::Release);
            len
        })
    };
    let mut world = vec!["owner"];
    // The owner ticks: a safe point after every step.
    while !done.load(Ordering::Acquire) {
        slot.serve(&mut world, true);
        std::thread::yield_now();
    }
    assert_eq!(caller.join().expect("caller"), Ok(2));
    assert_eq!(world, ["owner", "caller"]);
    assert!(!slot.pending());
}

#[test]
fn a_view_is_lent_like_an_owned_world() {
    let slot = Arc::new(Slot::<View>::new("view"));
    let done = Arc::new(AtomicBool::new(false));
    let caller = {
        let (slot, done) = (Arc::clone(&slot), Arc::clone(&done));
        spawn(move || {
            let result = slot.call(false, |w, _| w.push("caller"));
            done.store(true, Ordering::Release);
            result
        })
    };
    let mut world = Vec::new();
    while !done.load(Ordering::Acquire) {
        let view: &mut dyn Push = &mut world;
        slot.serve(view, false);
    }
    assert_eq!(caller.join().expect("caller"), Ok(()));
    assert_eq!(world, ["caller"]);
}

#[test]
fn a_lease_serves_later_calls_without_a_new_request() {
    let slot = Arc::new(Slot::<Log>::new("a"));
    let done = Arc::new(AtomicBool::new(false));
    let caller = {
        let (slot, done) = (Arc::clone(&slot), Arc::clone(&done));
        spawn(move || {
            for _ in 0..100 {
                slot.call(false, |w, _| w.push("call")).expect("lent");
            }
            end_leases();
            done.store(true, Ordering::Release);
        })
    };
    let mut world = Vec::new();
    let mut lends = 0;
    while !done.load(Ordering::Acquire) {
        if slot.pending() {
            lends += 1;
        }
        slot.serve(&mut world, true);
        std::thread::yield_now();
    }
    caller.join().expect("caller");
    assert_eq!(world.len(), 100);
    // Idle timeouts may end a lease between two calls; most calls reuse it.
    assert!(lends < 50, "{lends} lends for 100 calls");
}

#[test]
fn an_idle_lease_ends_without_the_caller() {
    let slot = Arc::new(Slot::<Log>::new("a"));
    let (lent, back) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let caller = {
        let (slot, lent, back) = (Arc::clone(&slot), Arc::clone(&lent), Arc::clone(&back));
        spawn(move || {
            slot.call(false, |w, _| w.push("once")).expect("lent");
            lent.store(true, Ordering::Release);
            // No end_leases: the owner takes the world back after the idle time.
            while !back.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            // The lease is gone: a new request.
            slot.call(false, |w, _| w.push("again"))
        })
    };
    let mut world = Vec::new();
    while !lent.load(Ordering::Acquire) {
        slot.serve(&mut world, true);
    }
    back.store(true, Ordering::Release);
    let mut world_again = world.clone();
    while !caller.is_finished() {
        slot.serve(&mut world_again, true);
    }
    assert_eq!(caller.join().expect("caller"), Ok(()));
    assert_eq!(world, ["once"]);
    assert_eq!(world_again, ["once", "again"]);
}

#[test]
fn two_owners_that_wait_for_each_other_both_finish() {
    let a = Arc::new(Slot::<Log>::new("a"));
    let b = Arc::new(Slot::<Log>::new("b"));
    let done = Arc::new([AtomicBool::new(false), AtomicBool::new(false)]);
    let owner =
        |me: Arc<Slot<Log>>, other: Arc<Slot<Log>>, index: usize, done: Arc<[AtomicBool; 2]>| {
            spawn(move || {
                let mut world = Vec::new();
                me.hold(&mut world, true, || {
                    other
                        .call(false, |w, _| w.push("from the other"))
                        .expect("lent");
                    end_leases();
                    done[index].store(true, Ordering::Release);
                    owner_wait(Wait::Receive, || {
                        done.iter().all(|d| d.load(Ordering::Acquire)).then_some(())
                    });
                });
                world
            })
        };
    let ta = owner(Arc::clone(&a), Arc::clone(&b), 0, Arc::clone(&done));
    let tb = owner(b, a, 1, done);
    assert_eq!(ta.join().expect("a"), ["from the other"]);
    assert_eq!(tb.join().expect("b"), ["from the other"]);
}

#[test]
fn a_chain_of_three_owners_finishes() {
    let slots: Vec<_> = ["a", "b", "c"]
        .into_iter()
        .map(|n| Arc::new(Slot::<Log>::new(n)))
        .collect();
    let done = Arc::new([const { AtomicBool::new(false) }; 3]);
    let threads: Vec<_> = (0..3)
        .map(|i| {
            let me = Arc::clone(&slots[i]);
            let next = Arc::clone(&slots[(i + 1) % 3]);
            let done = Arc::clone(&done);
            spawn(move || {
                let mut world = Vec::new();
                me.hold(&mut world, true, || {
                    next.call(false, |w, _| w.push("from the previous"))
                        .expect("lent");
                    end_leases();
                    done[i].store(true, Ordering::Release);
                    owner_wait(Wait::Receive, || {
                        done.iter().all(|d| d.load(Ordering::Acquire)).then_some(())
                    });
                });
                world
            })
        })
        .collect();
    for thread in threads {
        assert_eq!(thread.join().expect("owner"), ["from the previous"]);
    }
}

/// Owners in a ring, each holding only the view of a step, ask the next one for its view and
/// then for its whole world, over and over: lends nest in the waits, and a request that closes
/// a cycle is declined at once, also after a nested lend ended inside the wait. No call waits
/// until the wait is reported ([`crate::REPORT_AFTER`]).
#[test]
fn a_ring_of_owners_with_views_of_a_step_never_stalls() {
    const ROUNDS: usize = 32;
    let slots: Vec<_> = ["a", "b", "c"]
        .into_iter()
        .map(|n| Arc::new(Slot::<Log>::new(n)))
        .collect();
    let done = Arc::new([const { AtomicBool::new(false) }; 3]);
    let threads: Vec<_> = (0..3)
        .map(|i| {
            let me = Arc::clone(&slots[i]);
            let next = Arc::clone(&slots[(i + 1) % 3]);
            let done = Arc::clone(&done);
            spawn(move || {
                let _owned = me.own();
                let mut world = Vec::new();
                let mut longest = std::time::Duration::ZERO;
                me.hold(&mut world, false, || {
                    for _ in 0..ROUNDS {
                        for whole in [false, true] {
                            let at = std::time::Instant::now();
                            let result = next.call(whole, |w, _| w.push("call"));
                            longest = longest.max(at.elapsed());
                            assert!(matches!(result, Ok(()) | Err(Refused::Cycle)), "{result:?}");
                        }
                    }
                    end_leases();
                });
                done[i].store(true, Ordering::Release);
                while !done.iter().all(|d| d.load(Ordering::Acquire)) {
                    me.serve(&mut world, true);
                    std::thread::yield_now();
                }
                longest
            })
        })
        .collect();
    for thread in threads {
        let longest = thread.join().expect("owner");
        assert!(
            longest < crate::REPORT_AFTER / 2,
            "a call waited {longest:?}"
        );
    }
}

/// A lock whose waiters keep serving, as the plugin lock is.
#[derive(Default)]
struct TestLock {
    held: AtomicBool,
    waiters: std::sync::Mutex<Vec<crate::Waker>>,
}

impl TestLock {
    fn lock(&self) {
        self.lock_for(None);
    }

    /// Locks it; `holder` is the thread that holds it now, if known.
    fn lock_for(&self, holder: Option<crate::ThreadToken>) {
        crate::owner_wait_for(Wait::PluginLock, holder, || {
            self.waiters.lock().expect("waiters").push(waker());
            self.held
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
                .then_some(())
        });
    }

    fn unlock(&self) {
        self.held.store(false, Ordering::Release);
        for waiter in self.waiters.lock().expect("waiters").drain(..) {
            waiter.wake();
        }
    }
}

#[test]
fn a_lock_wait_serves_the_lock_holder() {
    let world_slot = Arc::new(Slot::<Log>::new("b"));
    let lock = Arc::new(TestLock::default());
    lock.lock();
    let owner = {
        let (slot, lock) = (Arc::clone(&world_slot), Arc::clone(&lock));
        spawn(move || {
            let mut world = Vec::new();
            // The owner needs the lock the caller holds while the caller waits for its world.
            slot.hold(&mut world, true, || lock.lock());
            lock.unlock();
            world
        })
    };
    world_slot
        .call(false, |w, _| w.push("lock holder"))
        .expect("lent");
    end_leases();
    lock.unlock();
    assert_eq!(owner.join().expect("owner"), ["lock holder"]);
}

#[test]
fn a_join_serves_the_generator_it_waits_for() {
    let slot = Arc::new(Slot::<Log>::new("a"));
    let mut world = Vec::new();
    let job = {
        let slot = Arc::clone(&slot);
        spawn(move || {
            as_generator(|| {
                let result = slot.call(false, |w, _| w.push("generator"));
                end_leases();
                result
            })
        })
    };
    slot.hold(&mut world, true, || {
        owner_wait(Wait::ChunkLoad, || job.is_finished().then_some(()));
    });
    assert_eq!(job.join().expect("job"), Ok(()));
    assert_eq!(world, ["generator"]);
}

#[test]
fn a_chunk_load_that_cannot_lend_declines_its_generators() {
    let slot = Arc::new(Slot::<Log>::new("a"));
    let job = {
        let slot = Arc::clone(&slot);
        spawn(move || as_generator(|| slot.call(false, |w, _| w.push("generator"))))
    };
    let owned = slot.own();
    owner_wait(Wait::ChunkLoad, || job.is_finished().then_some(()));
    drop(owned);
    assert_eq!(job.join().expect("job"), Err(Refused::Generator));
}

#[test]
fn calls_inside_a_use_of_the_world_are_refused() {
    let slot = Slot::<Log>::new("a");
    let mut world = Vec::new();
    slot.hold(&mut world, true, || {
        let inner = slot.call(false, |w, _| {
            w.push("held");
            slot.call(false, |w, _| w.push("nested"))
        });
        assert_eq!(inner, Ok(Err(Refused::Reentrant)));
    });
    assert_eq!(world, ["held"]);
    let _owned = slot.own();
    assert_eq!(
        slot.call(false, |w, _| w.push("own")),
        Err(Refused::Reentrant)
    );
}

#[test]
fn closing_the_slot_refuses_its_waiting_callers() {
    let slot = Arc::new(Slot::<Log>::new("a"));
    let caller = {
        let slot = Arc::clone(&slot);
        spawn(move || slot.call(false, |w, _| w.push("never")))
    };
    while !slot.pending() {
        std::thread::yield_now();
    }
    slot.close();
    assert_eq!(caller.join().expect("caller"), Err(Refused::Closed));
    assert_eq!(
        slot.call(false, |w, _| w.push("late")),
        Err(Refused::Closed)
    );
}

#[test]
fn a_panicking_call_hands_the_world_back() {
    let slot = Arc::new(Slot::<Log>::new("a"));
    let caller = {
        let slot = Arc::clone(&slot);
        spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                slot.call(false, |w, _| {
                    w.push("before");
                    panic!("plugin call panics");
                })
            }));
            end_leases();
            result.is_err()
        })
    };
    let mut world = Vec::new();
    while !caller.is_finished() {
        slot.serve(&mut world, true);
    }
    assert!(caller.join().expect("caller"));
    assert_eq!(world, ["before"]);
}

#[test]
fn a_view_of_a_step_does_not_serve_a_call_for_the_whole_world() {
    let slot = Arc::new(Slot::<Log>::new("a"));
    let caller = {
        let slot = Arc::clone(&slot);
        spawn(move || {
            let result = slot.call(true, |w, whole| {
                assert!(whole);
                w.push("whole");
            });
            end_leases();
            result
        })
    };
    let mut world = Vec::new();
    while !slot.pending() {
        std::thread::yield_now();
    }
    // A step's view leaves it waiting; the next point with the whole world serves it.
    slot.serve(&mut world, false);
    assert!(world.is_empty() && slot.pending());
    while !caller.is_finished() {
        slot.serve(&mut world, true);
    }
    assert_eq!(caller.join().expect("caller"), Ok(()));
    assert_eq!(world, ["whole"]);
}

#[test]
fn a_lock_wait_declines_the_holder_when_it_cannot_lend() {
    let slot = Arc::new(Slot::<Log>::new("a"));
    let lock = Arc::new(TestLock::default());
    let holder = Arc::new(std::sync::Mutex::new(None));
    let caller = {
        let (slot, lock, holder) = (Arc::clone(&slot), Arc::clone(&lock), Arc::clone(&holder));
        spawn(move || {
            lock.lock();
            *holder.lock().expect("holder") = Some(crate::thread_token());
            let result = slot.call(false, |w, _| w.push("never"));
            lock.unlock();
            result
        })
    };
    let token = loop {
        if let Some(token) = *holder.lock().expect("holder") {
            break token;
        }
        std::thread::yield_now();
    };
    // The owner has its world, but not at a point where it may lend it.
    let owned = slot.own();
    lock.lock_for(Some(token));
    drop(owned);
    assert_eq!(caller.join().expect("caller"), Err(Refused::LockHolder));
}

#[test]
fn the_waker_wakes_the_owner_for_a_request_no_hold_serves() {
    let slot = Arc::new(Slot::<Log>::new("a"));
    let (wake, woken) = std::sync::mpsc::channel();
    let wake = std::sync::Mutex::new(wake);
    slot.wake_with(move || {
        let _ = wake.lock().expect("waker").send(());
    });
    let caller = {
        let slot = Arc::clone(&slot);
        spawn(move || {
            let result = slot.call(false, |w, _| w.push("woken"));
            end_leases();
            result
        })
    };
    // Between ticks the owner serves when its waker wakes it.
    woken.recv().expect("woken");
    let mut world = Vec::new();
    while !caller.is_finished() {
        slot.serve(&mut world, true);
    }
    assert_eq!(caller.join().expect("caller"), Ok(()));
    // A hold that ends before it served hands its request to the waker.
    let caller = {
        let slot = Arc::clone(&slot);
        spawn(move || {
            let result = slot.call(false, |w, _| w.push("left"));
            end_leases();
            result
        })
    };
    slot.hold(&mut world, true, || {
        while !slot.pending() {
            std::thread::yield_now();
        }
    });
    woken.recv().expect("woken");
    while !caller.is_finished() {
        slot.serve(&mut world, true);
    }
    assert_eq!(caller.join().expect("caller"), Ok(()));
    assert_eq!(world, ["woken", "left"]);
}

#[test]
#[cfg_attr(
    debug_assertions,
    should_panic(expected = "a part of a parallel tick phase asks for a")
)]
fn a_part_of_a_parallel_phase_never_waits_for_a_world() {
    let slot = Slot::<Log>::new("a");
    assert_eq!(
        as_part(|| slot.call(false, |w, _| w.push("never"))),
        Err(Refused::Reentrant)
    );
}

#[test]
fn a_world_being_built_serves_its_builders_calls_at_once() {
    // The thread that builds a world holds it whole while the world's load callbacks run:
    // their calls on it run at once, without waiting for a safe point.
    let slot = Slot::<Log>::new("new");
    let mut world = Vec::new();
    let result = slot.hold(&mut world, true, || {
        slot.call(true, |w, whole| {
            w.push("init");
            whole
        })
    });
    assert_eq!(result, Ok(true));
    assert_eq!(world, ["init"]);
}

/// A world thread waits for its lent world as long as the borrower's plugin code runs (an
/// `onEnable` at the start): no warning, unlike the waits that can be part of a stall.
#[test]
fn only_waits_that_can_stall_are_reported() {
    assert!(!Wait::Lent.reported());
    for wait in [
        Wait::Handover,
        Wait::PluginLock,
        Wait::Join,
        Wait::ChunkLoad,
        Wait::Barrier,
        Wait::Receive,
    ] {
        assert!(wait.reported(), "{wait:?}");
    }
}
