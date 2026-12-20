//! The lending protocol under the loom model checker: every interleaving of the atomics,
//! locks and wake-ups of a lend, a lease and two owners lending to each other.
//!
//! `RUSTFLAGS="--cfg loom" cargo test -p soulshale-handover --release loom`

use loom::sync::atomic::{AtomicBool, Ordering};
use loom::sync::{Arc, Mutex};

use crate::{Lend, Slot, Wait, Waker, end_leases, owner_wait, waker};

struct Num;

impl Lend for Num {
    type World<'a> = u32;
}

fn model(f: impl Fn() + Sync + Send + 'static) {
    let mut builder = loom::model::Builder::new();
    builder.preemption_bound = Some(2);
    builder.check(f);
}

#[test]
fn loom_a_lend_hands_the_world_over_and_back() {
    model(|| {
        let slot = Arc::new(Slot::<Num>::new("a"));
        let done = Arc::new(AtomicBool::new(false));
        let owner = waker();
        let caller = {
            let (slot, done) = (Arc::clone(&slot), Arc::clone(&done));
            loom::thread::spawn(move || {
                slot.call(false, |w, _| *w += 1).expect("lent");
                slot.call(false, |w, _| *w += 1).expect("leased");
                end_leases();
                done.store(true, Ordering::Release);
                owner.wake();
            })
        };
        let mut world = 0;
        slot.hold(&mut world, true, || {
            owner_wait(Wait::Receive, || done.load(Ordering::Acquire).then_some(()));
        });
        caller.join().expect("caller");
        assert_eq!(world, 2);
    });
}

/// Owner `me` of two: holds its world, calls the other's, and keeps serving until both are
/// done; wakes the other when it is done itself.
fn owner(
    me: usize,
    slots: &[Arc<Slot<Num>>; 2],
    done: &[AtomicBool; 2],
    wakers: &Mutex<[Option<Waker>; 2]>,
) -> u32 {
    wakers.lock().expect("wakers")[me] = Some(waker());
    let mut world = 0;
    slots[me].hold(&mut world, true, || {
        slots[1 - me].call(false, |w, _| *w += 1).expect("lent");
        end_leases();
        done[me].store(true, Ordering::Release);
        if let Some(other) = wakers.lock().expect("wakers")[1 - me].clone() {
            other.wake();
        }
        owner_wait(Wait::Receive, || {
            done[1 - me].load(Ordering::Acquire).then_some(())
        });
    });
    world
}

#[test]
fn loom_two_owners_lend_to_each_other() {
    model(|| {
        let slots = Arc::new([
            Arc::new(Slot::<Num>::new("a")),
            Arc::new(Slot::<Num>::new("b")),
        ]);
        let done = Arc::new([AtomicBool::new(false), AtomicBool::new(false)]);
        let wakers = Arc::new(Mutex::new([None, None]));
        let other = {
            let (slots, done, wakers) =
                (Arc::clone(&slots), Arc::clone(&done), Arc::clone(&wakers));
            loom::thread::spawn(move || owner(1, &slots, &done, &wakers))
        };
        assert_eq!(owner(0, &slots, &done, &wakers), 1);
        assert_eq!(other.join().expect("other"), 1);
    });
}
