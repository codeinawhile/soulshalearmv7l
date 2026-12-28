//! Worlds a thread opens while it runs plugin code: who may take them, and when.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::{Log, spawn};
use crate::{Refused, Slot, Wait, end_leases, owner_wait};

/// Waits as plugin code does (a Java plugin's `awaitTermination`): without serving anything,
/// at most `limit`; whether `done` came.
fn plugin_wait(done: &AtomicBool, limit: std::time::Duration) -> bool {
    let start = std::time::Instant::now();
    while !done.load(Ordering::Acquire) {
        if start.elapsed() > limit {
            return false;
        }
        std::thread::yield_now();
    }
    true
}

#[test]
fn a_caller_takes_an_open_world_while_its_holder_blocks_in_plugin_code() {
    let slot = Arc::new(Slot::<Log>::new("a"));
    let done = Arc::new(AtomicBool::new(false));
    let caller = {
        let (slot, done) = (Arc::clone(&slot), Arc::clone(&done));
        spawn(move || {
            let result = slot.call(false, |w, _| w.push("caller"));
            done.store(true, Ordering::Release);
            result
        })
    };
    let mut world = vec!["holder"];
    let waited = slot.open(&mut world, true, || {
        crate::away(|| plugin_wait(&done, std::time::Duration::from_secs(20)))
    });
    assert!(waited, "the caller did not take the open world");
    assert_eq!(caller.join().expect("caller"), Ok(()));
    assert_eq!(world, ["holder", "caller"]);
}

/// A caller that needs all worlds of a holder at once gets them, and the holder's next host call
/// waits until it is done with the last.
#[test]
fn a_caller_takes_every_open_world_of_a_holder_together() {
    let slots = [(); 2].map(|()| Arc::new(Slot::<Log>::new("a")));
    let [held, done] = [(); 2].map(|()| Arc::new(AtomicBool::new(false)));
    let caller = {
        let ([first, second], held, done) = (slots.clone(), Arc::clone(&held), Arc::clone(&done));
        spawn(move || {
            first.call(true, |a, _| {
                let nested = second.call(true, |b, _| b.push("caller"));
                held.store(true, Ordering::Release);
                std::thread::sleep(std::time::Duration::from_millis(50));
                a.push("caller");
                done.store(true, Ordering::Release);
                nested
            })
        })
    };
    let [mut a, mut b] = [Vec::new(), Vec::new()];
    slots[0].open(&mut a, true, || {
        slots[1].open(&mut b, true, || {
            crate::away(|| {
                assert!(plugin_wait(&held, std::time::Duration::from_secs(20)));
                let _host_call = crate::back();
                assert!(
                    done.load(Ordering::Acquire),
                    "a host call while the caller has the worlds"
                );
            });
        });
    });
    assert_eq!(caller.join().expect("caller"), Ok(Ok(())));
    assert_eq!((a, b), (vec!["caller"], vec!["caller"]));
}

#[test]
fn a_host_call_takes_the_open_worlds_back() {
    let slot = Arc::new(Slot::<Log>::new("a"));
    let done = Arc::new(AtomicBool::new(false));
    let mut world = Vec::new();
    let caller = slot.open(&mut world, true, || {
        crate::away(|| {
            let host_call = crate::back();
            let caller = {
                let (slot, done) = (Arc::clone(&slot), Arc::clone(&done));
                spawn(move || {
                    let result = slot.call(false, |w, _| w.push("caller"));
                    done.store(true, Ordering::Release);
                    result
                })
            };
            assert!(
                !plugin_wait(&done, std::time::Duration::from_millis(50)),
                "a caller took the world during the holder's host call"
            );
            drop(host_call);
            assert!(plugin_wait(&done, std::time::Duration::from_secs(20)));
            caller
        })
    });
    assert_eq!(caller.join().expect("caller"), Ok(()));
    assert_eq!(world, ["caller"]);
}

/// A thread whose call on `slot` ends with `done` set; the call notes whether it got the whole
/// world and whether that is an event handler's.
fn note_what_is_lent(
    slot: &Arc<Slot<Log>>,
    done: &Arc<AtomicBool>,
) -> std::thread::JoinHandle<Result<(bool, bool), Refused>> {
    let (slot, done) = (Arc::clone(slot), Arc::clone(done));
    spawn(move || {
        let result = slot.call(false, |w, whole| {
            w.push("caller");
            (whole, crate::in_event_world())
        });
        done.store(true, Ordering::Release);
        result
    })
}

#[test]
fn a_world_opened_inside_a_hold_is_lent_as_an_event_handlers() {
    // A hold is a wait of a step (a plugin lock wait of an event), and so is a host call: a
    // handler that runs there lends the worlds it opens, but its step is not over.
    let (slot, other) = (Arc::new(Slot::<Log>::new("a")), Slot::<Log>::new("b"));
    let done = Arc::new(AtomicBool::new(false));
    let caller = note_what_is_lent(&slot, &done);
    let mut world = Vec::new();
    other.hold(&mut Vec::new(), true, || {
        slot.open(&mut world, true, || {
            crate::away(|| assert!(plugin_wait(&done, std::time::Duration::from_secs(20))));
        });
    });
    assert_eq!(caller.join().expect("caller"), Ok((false, true)));
    assert_eq!(world, ["caller"]);
}

#[test]
fn a_handler_inside_a_host_call_lends_its_world() {
    // A plugin's command makes a host call whose event runs a handler of the plugin: it waits
    // for a thread that needs the world the command opened.
    let slot = Arc::new(Slot::<Log>::new("a"));
    let done = Arc::new(AtomicBool::new(false));
    let mut world = Vec::new();
    slot.open(&mut world, true, || {
        crate::away(|| {
            let host_call = crate::back();
            let caller = note_what_is_lent(&slot, &done);
            let handled = slot.call(false, |w, whole| {
                slot.open(w, whole, || {
                    crate::away(|| {
                        assert!(plugin_wait(&done, std::time::Duration::from_secs(20)));
                        let nested = crate::back();
                        assert!(nested.was_taken() && slot.is_free_here());
                    });
                });
                w.push("host call");
            });
            assert_eq!(handled, Ok(()));
            assert_eq!(caller.join().expect("caller"), Ok((false, true)));
            assert!(!host_call.was_taken());
        });
    });
    assert_eq!(world, ["caller", "host call"]);
}

#[test]
fn a_handler_inside_a_host_call_uses_the_worlds_held_around_it() {
    // A plugin moves a player to another world: the events in the one fire while the thread
    // holds the other, which their handlers get open and read.
    let slot = Slot::<Log>::new("target");
    let mut target = Vec::new();
    slot.hold(&mut target, true, || {
        let opened = slot.call(false, |w, whole| {
            slot.open(w, whole, || {
                crate::away(|| {
                    let _host_call = crate::back();
                    assert!(slot.is_free_here());
                    let own = slot.call(true, |w, whole| {
                        w.push("handler");
                        let inner = slot.call(false, |w, _| w.push("twice"));
                        assert_eq!(inner, Err(Refused::Reentrant));
                        whole
                    });
                    assert_eq!(own, Ok(true));
                    // An event of a host call of the handler opens it once more.
                    let again = slot.open_again(|| {
                        crate::away(|| {
                            let _host_call = crate::back();
                            slot.call(true, |w, _| w.push("inner handler"))
                        })
                    });
                    assert!(matches!(again, Ok(Ok(()))));
                });
            });
            w.push("host call");
        });
        assert_eq!(opened, Ok(()));
        slot.call(true, |w, _| w.push("after")).expect("held");
    });
    assert_eq!(target, ["handler", "inner handler", "host call", "after"]);
}

#[test]
fn a_caller_gives_up_a_world_plugin_code_keeps() {
    // The handler waits for a thread whose call needs the whole world: neither goes on.
    let slot = Arc::new(Slot::<Log>::new("a"));
    let done = Arc::new(AtomicBool::new(false));
    let caller = {
        let (slot, done) = (Arc::clone(&slot), Arc::clone(&done));
        spawn(move || {
            let result = slot.call(true, |w, _| w.push("caller"));
            done.store(true, Ordering::Release);
            result
        })
    };
    let mut world = Vec::new();
    let waited = crate::as_event(|| {
        slot.open(&mut world, false, || {
            crate::away(|| plugin_wait(&done, std::time::Duration::from_secs(20)))
        })
    });
    assert!(waited, "the caller still waits");
    assert_eq!(caller.join().expect("caller"), Err(Refused::Kept));
    slot.serve(&mut world, true);
    assert!(world.is_empty(), "a call that gave up ran");
}

#[test]
fn a_host_call_uses_and_lends_the_worlds_it_opened() {
    // A console command's other worlds (sequential dimensions, a player in the Nether): the
    // command opened them and reaches them only through their slots. Its host calls use them,
    // and a plugin lock wait inside one lends them to the threads that wait for them.
    let overworld_slot = Slot::<Log>::new("overworld");
    let nether_slot = Arc::new(Slot::<Log>::new("nether"));
    let done = Arc::new(AtomicBool::new(false));
    let mut overworld = Vec::new();
    let mut nether = Vec::new();
    overworld_slot.open(&mut overworld, true, || {
        nether_slot.open(&mut nether, true, || {
            crate::away(|| {
                let _host_call = crate::back();
                nether_slot
                    .call(true, |w, _| w.push("holder"))
                    .expect("its own open world");
                let caller = {
                    let (slot, done) = (Arc::clone(&nether_slot), Arc::clone(&done));
                    spawn(move || {
                        let result = slot.call(false, |w, _| w.push("caller"));
                        end_leases();
                        done.store(true, Ordering::Release);
                        result
                    })
                };
                assert!(nether_slot.opened_here());
                nether_slot
                    .call(true, |w, whole| {
                        nether_slot.hold(w, whole, || {
                            owner_wait(Wait::PluginLock, || {
                                done.load(Ordering::Acquire).then_some(())
                            });
                        });
                    })
                    .expect("held through its slot");
                assert_eq!(caller.join().expect("caller"), Ok(()));
            });
        });
    });
    assert_eq!(nether, ["holder", "caller"]);
}

#[test]
fn a_handler_inside_a_host_call_lends_the_other_worlds_too() {
    // A task has both worlds open; its host call on the overworld fires an event whose handler
    // waits for a thread that needs the Nether.
    let overworld_slot = Slot::<Log>::new("overworld");
    let nether_slot = Arc::new(Slot::<Log>::new("nether"));
    let done = Arc::new(AtomicBool::new(false));
    let mut overworld = Vec::new();
    let mut nether = Vec::new();
    overworld_slot.open(&mut overworld, true, || {
        nether_slot.open(&mut nether, true, || {
            crate::away(|| {
                let _host_call = crate::back();
                let caller = note_what_is_lent(&nether_slot, &done);
                let handled = overworld_slot.call(false, |w, whole| {
                    overworld_slot.open(w, whole, || {
                        assert!(overworld_slot.open_again(|| ()).is_ok());
                        let waited = nether_slot.open_again(|| {
                            crate::away(|| plugin_wait(&done, std::time::Duration::from_secs(20)))
                        });
                        assert!(matches!(waited, Ok(true)), "the caller still waits");
                    });
                    assert!(
                        overworld_slot.open_again(|| ()).is_err(),
                        "the call uses it"
                    );
                });
                assert_eq!(handled, Ok(()));
                assert_eq!(caller.join().expect("caller"), Ok((false, true)));
                nether_slot
                    .call(true, |w, _| w.push("host call"))
                    .expect("open around the handler still");
            });
        });
    });
    assert_eq!(nether, ["caller", "host call"]);
}

#[test]
fn handlers_inside_host_calls_lend_every_other_open_world() {
    // One handler after another, with a handler of the Nether inside a host call of the second:
    // each has the worlds open that the thread opened around it, and the calls of the thread
    // between them have them alone.
    let slots = ["overworld", "nether", "end"].map(|name| Arc::new(Slot::<Log>::new(name)));
    let [overworld_slot, nether_slot, end_slot] = &slots;
    let (mut overworld, mut nether, mut end) = (Vec::new(), Vec::new(), Vec::new());
    let handler = || {
        for slot in &slots {
            let done = Arc::new(AtomicBool::new(false));
            let caller = note_what_is_lent(slot, &done);
            let waited = crate::away(|| plugin_wait(&done, std::time::Duration::from_secs(20)));
            assert!(waited, "the caller still waits");
            assert_eq!(caller.join().expect("caller"), Ok((false, true)));
        }
    };
    let inner_handler = || {
        let done = Arc::new(AtomicBool::new(false));
        let caller = note_what_is_lent(end_slot, &done);
        let waited = crate::away(|| plugin_wait(&done, std::time::Duration::from_secs(20)));
        assert!(waited, "the caller still waits");
        assert_eq!(caller.join().expect("caller"), Ok((false, true)));
    };
    overworld_slot.open(&mut overworld, true, || {
        nether_slot.open(&mut nether, true, || {
            end_slot.open(&mut end, true, || {
                crate::away(|| {
                    let _host_call = crate::back();
                    for whole in [true, false] {
                        let handled = overworld_slot.call(false, |w, _| {
                            assert!(overworld_slot.others_open_too());
                            overworld_slot.open(w, whole, || {
                                handler();
                                crate::away(|| {
                                    let _host_call = crate::back();
                                    let inner = nether_slot.call(false, |w, whole| {
                                        assert!(!end_slot.others_open_too());
                                        nether_slot.open(w, whole, inner_handler);
                                    });
                                    assert_eq!(inner, Ok(()));
                                });
                            });
                            w.push("host call");
                        });
                        assert_eq!(handled, Ok(()));
                        for slot in &slots {
                            assert!(slot.is_free_here());
                        }
                    }
                });
            });
        });
    });
    for slot in &slots {
        assert!(!slot.opened_here(), "still open");
    }
    assert_eq!(overworld, ["caller", "host call", "caller", "host call"]);
    assert_eq!((nether.len(), end.len()), (2, 4));
}

#[test]
fn a_handler_opens_the_world_of_its_key_inside_a_host_call() {
    // The handler's borrow of the world is what its thread's calls and other threads get, that
    // of the host call around it again afterwards; no other key and no withdrawn world opens.
    let slot = Arc::new(Slot::<Log>::with_key("a", 1));
    let done = Arc::new(AtomicBool::new(false));
    let (mut world, mut lent) = (Vec::new(), Vec::new());
    assert!(crate::open_inside::<Log, _, _>(1, &mut lent, || ()).is_err());
    slot.open(&mut world, true, || {
        crate::away(|| {
            let _host_call = crate::back();
            assert!(crate::open_inside::<Log, _, _>(2, &mut lent, || ()).is_err());
            let opened = crate::open_inside::<Log, _, _>(1, &mut lent, || {
                let caller = note_what_is_lent(&slot, &done);
                let waited = crate::away(|| plugin_wait(&done, std::time::Duration::from_secs(20)));
                assert!(waited, "the caller still waits");
                assert_eq!(caller.join().expect("caller"), Ok((false, true)));
                slot.call(false, |w, _| w.push("handler"))
                    .expect("its own open world");
            });
            assert!(opened.is_ok());
            slot.call(true, |w, _| w.push("host call"))
                .expect("the world around the handler");
            crate::withdraw();
            assert!(crate::open_inside::<Log, _, _>(1, &mut lent, || ()).is_err());
        });
    });
    assert_eq!(
        (world, lent),
        (vec!["host call"], vec!["caller", "handler"])
    );
}
