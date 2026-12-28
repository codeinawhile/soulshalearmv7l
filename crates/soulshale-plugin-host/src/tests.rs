//! Plugin host tests: hosted plugin records, plugin listing and permissions.

use super::*;
use crate::list::PluginState;
use crate::switch::TargetKind;

fn record(name: &'static str, authors: &'static str) -> abi::hosting::HostedPlugin {
    abi::hosting::HostedPlugin {
        size: abi::size_of::<abi::hosting::HostedPlugin>(),
        enabled: 1,
        group: abi::Str::new("Bukkit"),
        name: abi::Str::new(name),
        version: abi::Str::new("1.2"),
        description: abi::Str::new("Does things"),
        authors: abi::Str::new(authors),
        website: abi::Str::EMPTY,
    }
}

fn copy(records: &[abi::hosting::HostedPlugin]) -> Option<Vec<PluginEntry>> {
    // SAFETY: the records and their strings live for the call.
    unsafe { api::hosting::copy_hosted(records) }
}

fn names(host: &PluginHost) -> Vec<String> {
    host.list().into_iter().map(|e| e.name).collect()
}

#[test]
fn hosted_plugins_are_copied_and_checked() {
    let entries = copy(&[record("Essentials", "kenzie, snowleo")]).unwrap_or_default();
    assert_eq!(
        entries,
        vec![PluginEntry {
            id: "Essentials".into(),
            kind: TargetKind::Hosted,
            state: PluginState::Running,
            group: Some("Bukkit".into()),
            name: "Essentials".into(),
            version: "1.2".into(),
            description: "Does things".into(),
            authors: vec!["kenzie".into(), "snowleo".into()],
            website: String::new(),
            enabled: true,
            reason: String::new(),
            file: String::new(),
        }]
    );
    assert_eq!(copy(&[]), Some(Vec::new()));
    assert_eq!(copy(&[record("", "")]), None);
    let long = "x".repeat(257);
    let mut too_long = record("A", "");
    too_long.name = abi::Str::new(&long);
    assert_eq!(copy(&[too_long]), None);
    let bad = [0xff_u8, 0xfe];
    let mut not_utf8 = record("A", "");
    not_utf8.version = abi::Str {
        ptr: bad.as_ptr(),
        len: bad.len(),
    };
    assert_eq!(copy(&[not_utf8]), None);
    let mut small = record("A", "");
    small.size = 8;
    assert_eq!(copy(&[small]), None);
}

#[test]
fn hosted_plugins_are_replaced_cleared_and_forgotten() {
    let host = PluginHost::empty();
    let inner = &host.inner;
    inner.set_hosted(
        0,
        copy(&[record("A", ""), record("B", "")]).unwrap_or_default(),
    );
    inner.set_hosted(1, copy(&[record("C", "")]).unwrap_or_default());
    assert_eq!(names(&host), ["A", "B", "C"]);
    // Their host disables them from the last on: a stop names the one it waits for.
    let at = |local| inner.being_disabled(local, "layer");
    assert_eq!(at(0), ("Plugin B (run by layer)".to_owned(), 2));
    assert_eq!(at(2), ("Plugin layer".to_owned(), 0));
    // Without an enabled host plugin they count as disabled.
    assert!(host.list().iter().all(|e| !e.enabled));
    inner.set_hosted(0, copy(&[record("D", "")]).unwrap_or_default());
    assert_eq!(names(&host), ["C", "D"]);
    inner.set_hosted(0, Vec::new());
    assert_eq!(names(&host), ["C"]);
    inner.forget(1);
    assert_eq!(host.list(), [] as [PluginEntry; 0]);
}

#[test]
fn nested_calls_need_the_flag_and_stop_at_the_depth_limit() {
    let a = crash::Tag::new("a", "0");
    let b = crash::Tag::new("b", "0");
    let outer = crash::enter(a, false).ok();
    assert!(outer.is_some());
    // Directly inside `a`: only a nesting handler may run.
    assert_eq!(
        crash::enter(a, false).err(),
        Some(crash::Refused::Reentered)
    );
    let mut held = vec![crash::enter(b, false).ok()];
    // Inside `a` through `b`: still a re-entry of `a`.
    assert_eq!(
        crash::enter(a, false).err(),
        Some(crash::Refused::Reentered)
    );
    held.push(crash::enter(a, true).ok());
    assert_eq!(crash::current_plugin().as_deref(), Some("a"));
    assert!(held.iter().all(Option::is_some));
    while held.len() + 2 < usize::try_from(abi::limits::MAX_CALL_DEPTH).unwrap_or(0) {
        held.push(crash::enter(a, true).ok());
    }
    held.push(crash::enter(b, true).ok());
    assert!(held.iter().all(Option::is_some));
    assert_eq!(crash::enter(b, true).err(), Some(crash::Refused::TooDeep));
    held.clear();
    assert_eq!(crash::current_plugin().as_deref(), Some("a"));
    drop(outer);
    assert_eq!(crash::current_plugin(), None);
    assert!(crash::enter(a, false).is_ok());
}

/// While the server stops, a call does not wait for ever for the lock another call keeps, and
/// the lock is taken as before when it comes free in time.
#[test]
fn the_serial_lock_is_given_up_while_the_server_stops() {
    let lock = Arc::new(SerialLock::default());
    let outer = lock.lock(&mut ());
    lock.give_up_at(soulshale_platform::time::now());
    let other = Arc::clone(&lock);
    #[allow(clippy::disallowed_methods, reason = "a test thread")]
    let thread = std::thread::spawn(move || {
        assert!(matches!(other.lock(&mut ()), serial_lock::Lock::GivenUp));
        assert!(other.lock_or_refuse(&mut ()).is_none());
        other
    });
    let other = thread.join().expect("the wait ended");
    assert!(other.given_up());
    drop(outer);
    assert!(other.lock(&mut ()).is_some());
}

/// A background task that keeps the lock for long is told once, and a later one again.
#[test]
fn a_background_task_that_keeps_the_serial_lock_is_told() {
    let lock = Arc::new(SerialLock::default());
    let held = lock.lock(&mut ());
    let marked = lock.mark_background();
    let other = Arc::clone(&lock);
    #[allow(clippy::disallowed_methods, reason = "a test thread")]
    let thread = std::thread::spawn(move || other.lock(&mut ()).is_some());
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !lock.told() {
        assert!(std::time::Instant::now() < end, "the console is told");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    drop(marked);
    drop(held);
    assert!(thread.join().expect("the wait ended"));
    assert!(!lock.told());
}

#[test]
fn a_call_that_is_given_up_leaves_the_held_lock() {
    let lock = SerialLock::default();
    let given_up = AtomicBool::new(false);
    let held = lock.lock_now().expect("free");
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| {
            lock.lock_unless(|| given_up.load(Ordering::SeqCst))
                .is_some()
        });
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(!waiting.is_finished(), "it waits");
        given_up.store(true, Ordering::SeqCst);
        assert!(!waiting.join().expect("no panic"), "the lock is still held");
        given_up.store(false, Ordering::SeqCst);
        let waiting = scope.spawn(|| lock.lock_unless(|| false).is_some());
        drop(held);
        assert!(waiting.join().expect("no panic"));
    });
}

#[test]
fn the_serial_lock_reenters_only_on_its_thread() {
    let lock = Arc::new(SerialLock::default());
    let outer = lock.lock(&mut ());
    // A nested call of the holding thread does not deadlock.
    assert!(lock.lock(&mut ()).is_some());
    let other = Arc::clone(&lock);
    let (tx, rx) = std::sync::mpsc::channel();
    #[allow(clippy::disallowed_methods, reason = "a test thread")]
    let thread = std::thread::spawn(move || {
        let held = other.lock(&mut ());
        let _ = tx.send(held.is_some());
    });
    assert!(
        rx.recv_timeout(std::time::Duration::from_millis(100))
            .is_err()
    );
    drop(outer);
    // Contention without a cycle waits; it is never refused.
    assert_eq!(
        rx.recv_timeout(std::time::Duration::from_secs(10)).ok(),
        Some(true)
    );
    assert!(thread.join().is_ok());
}

#[test]
fn bukkit_command_permissions_default_to_everyone() {
    let host = PluginHost::empty();
    assert!(host.has_permission(1, "bukkit.command.plugins", false));
    assert!(host.has_permission(1, "bukkit.command.version", false));
    assert!(!host.has_permission(1, "bukkit.command.reload", false));
    assert!(host.has_permission(1, "bukkit.command.reload", true));
}

/// What the tick loop pays for `TICK_START`/`TICK_END` without a listener: the `wants_ticks`
/// test before each pair. Run: `cargo test --profile release-fast -p soulshale-plugin-host
/// --lib tick_events_without_listeners -- --ignored --nocapture`.
#[test]
#[ignore = "microbenchmark"]
fn tick_events_without_listeners() {
    let host = PluginHost::empty();
    let rounds: u64 = 10_000_000;
    let start = std::time::Instant::now();
    let mut fired = 0u64;
    for tick in 0..rounds {
        if std::hint::black_box(&host).wants_ticks() {
            host.tick_event(false, tick, 0, 0);
            host.tick_event(true, tick, 1, 1);
            fired += 1;
        }
    }
    let per = start.elapsed().as_nanos() / u128::from(rounds);
    println!("tick start/end without listeners: {per} ns per tick");
    assert_eq!(fired, 0);
}

/// A world of the handover tests: a list of what was done to it.
struct Log;

impl soulshale_handover::Lend for Log {
    type World<'a> = Vec<&'static str>;
}

/// What a callback holds while it waits for a plugin's lock: its world.
struct Holding<'a>(&'a soulshale_handover::Slot<Log>, &'a mut Vec<&'static str>);

impl crate::context::Held for Holding<'_> {
    fn hold(&mut self, wait: &mut dyn FnMut()) {
        self.0.hold(&mut *self.1, true, wait);
    }
}

#[allow(clippy::disallowed_methods, reason = "test threads")]
fn world_thread<R: Send + 'static>(
    name: &str,
    f: impl FnOnce() -> R + Send + 'static,
) -> std::thread::JoinHandle<R> {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(f)
        .expect("spawn")
}

/// Way H with a serialized plugin's lock: world A's thread holds the lock and asks for world B
/// while B's thread waits for that lock. B's wait lends B, so A goes on and frees the lock.
#[test]
fn a_lock_wait_lends_its_world_to_the_lock_holder() {
    use soulshale_handover::{Slot, end_leases};
    let lock = Arc::new(SerialLock::default());
    let (a, b) = (
        Arc::new(Slot::<Log>::new("a")),
        Arc::new(Slot::<Log>::new("b")),
    );
    let (locked, wait_locked) = std::sync::mpsc::channel();
    let holder = {
        let (lock, a, b) = (Arc::clone(&lock), Arc::clone(&a), Arc::clone(&b));
        world_thread("world a", move || {
            let mut world = Vec::new();
            let guard = lock.lock(&mut Holding(&a, &mut world));
            let _ = locked.send(());
            // The gate holds the caller's own world while it waits for another one.
            let result = a.hold(&mut world, false, || b.call(false, |w, _| w.push("from a")));
            end_leases();
            drop(guard);
            result
        })
    };
    wait_locked.recv().expect("locked");
    let mut world = Vec::new();
    let guard = lock.lock(&mut Holding(&b, &mut world));
    assert!(guard.is_some());
    drop(guard);
    assert_eq!(holder.join().expect("world a"), Ok(()));
    assert_eq!(world, ["from a"]);
}

/// The same through a ring of three worlds: A holds the lock and asks for B, B asks for C, and
/// C waits for the lock. C's lock wait lends C to B, B's wait (or its next safe point) lends B
/// to A, A frees the lock.
#[test]
fn a_ring_of_three_worlds_through_a_plugin_lock_does_not_hang() {
    use soulshale_handover::{Slot, end_leases};
    let lock = Arc::new(SerialLock::default());
    let slots = ["a", "b", "c"].map(|name| Arc::new(Slot::<Log>::new(name)));
    let (locked, wait_locked) = std::sync::mpsc::channel();
    let a = {
        let (lock, slots) = (Arc::clone(&lock), slots.clone());
        world_thread("world a", move || {
            let mut world = Vec::new();
            let guard = lock.lock(&mut Holding(&slots[0], &mut world));
            let _ = locked.send(());
            let result = slots[0].hold(&mut world, false, || {
                slots[1].call(false, |w, _| w.push("a"))
            });
            end_leases();
            drop(guard);
            result
        })
    };
    wait_locked.recv().expect("locked");
    while !slots[1].pending() {
        std::thread::yield_now();
    }
    let b = {
        let slots = slots.clone();
        world_thread("world b", move || {
            let mut world = Vec::new();
            let result = slots[1].hold(&mut world, false, || {
                slots[2].call(false, |w, _| w.push("b"))
            });
            end_leases();
            // The world ticks on: its next safe points serve what still waits for it.
            while world.is_empty() {
                slots[1].serve(&mut world, true);
                std::thread::yield_now();
            }
            (result, world)
        })
    };
    let mut world = Vec::new();
    let guard = lock.lock(&mut Holding(&slots[2], &mut world));
    assert!(guard.is_some());
    drop(guard);
    // Got the lock without waiting (A was done): the next safe points serve B.
    while world.is_empty() {
        slots[2].serve(&mut world, true);
        std::thread::yield_now();
    }
    assert_eq!(a.join().expect("world a"), Ok(()));
    assert_eq!(b.join().expect("world b"), (Ok(()), vec!["a"]));
    assert_eq!(world, ["b"]);
}
