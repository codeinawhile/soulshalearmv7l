//! Batches of `BLOCK_PHYSICS` through the SDK: the handler gets the entries as single events. The
//! SDK connects one plugin per process, so each plugin linked into a test has a test binary of its
//! own.

#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a test: a failed step fails it"
)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use soulshale_plugin::abi::events::PhysicsEntry;
use soulshale_plugin::prelude::*;
use soulshale_plugin::{Concurrent, Subscription};
use soulshale_plugin_host::{NoWorlds, PluginHost};

/// The state of the changed block, and of the blocks that react.
const SOURCE: u32 = 7;
const STATE: u32 = 9;

/// What the handlers do at the block with this x.
const CANCELS: i32 = 1;
const PANICS: i32 = 2;
const WRITES: i32 = 3;

/// The handler, the x of the block, the state of the source and whether it was cancelled.
type Heard = (&'static str, i32, u32, bool);

static HEARD: Mutex<Vec<Heard>> = Mutex::new(Vec::new());
/// What the host counts writes to the world in, and what tells it of the last entry.
static CHANGED: AtomicU32 = AtomicU32::new(0);
static OWN: AtomicU32 = AtomicU32::new(0);
/// The second handler, which the test removes.
static SECOND: OnceLock<Subscription> = OnceLock::new();

fn hear(handler: &'static str, e: &event::PhysicsEvent<'_>) {
    assert_eq!(e.state(), STATE);
    let heard = (handler, e.pos().x, e.source_state(), e.is_cancelled());
    let mut all = HEARD.lock().unwrap_or_else(PoisonError::into_inner);
    all.push(heard);
}

struct Rules;

impl ConcurrentPlugin for Rules {
    fn load(load: &mut Load<Self, Concurrent>) -> Result<Self> {
        let first = load.on::<event::BlockPhysics>().batched();
        first.handle(|_, _, e| {
            hear("first", e);
            match e.pos().x {
                CANCELS => e.cancel(),
                PANICS => panic!("at this block only"),
                WRITES => CHANGED.store(1, Ordering::Relaxed),
                _ => {}
            }
            Ok(())
        })?;
        let second = load.on::<event::BlockPhysics>().priority(Priority::HIGH);
        let second = second.batched().handle(|_, _, e| {
            hear("second", e);
            Ok(())
        })?;
        SECOND.set(second).expect("loaded once");
        load.on::<event::BlockShape>().handle(|_, _, e| {
            assert_eq!((e.state(), e.new_state()), (STATE, 0));
            assert_eq!((e.source().x, e.source_state()), (-3, SOURCE));
            if e.pos().x == CANCELS {
                e.cancel();
            }
            Ok(())
        })?;
        Ok(Rules)
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Rules>>()
}

/// Fires a batch about blocks with these x: how many entries were fired, which are cancelled, and
/// what the handlers heard.
fn fire(host: &PluginHost, blocks: &[i32], own: bool) -> (usize, Vec<bool>, Vec<Heard>) {
    let mut entries: Vec<PhysicsEntry> = blocks
        .iter()
        .map(|&x| PhysicsEntry {
            pos: BlockPos { x, y: 0, z: 0 },
            state: STATE,
            source: BlockPos { x: 0, y: 1, z: 0 },
            cancelled: 0,
        })
        .collect();
    CHANGED.store(0, Ordering::Relaxed);
    OWN.store(0, Ordering::Relaxed);
    let taker = host.physics_batch_taker().expect("the only handler does");
    assert!(taker.stops() && taker.takes_own());
    let marks = (&CHANGED, own.then_some(&OWN));
    let fired = host.physics_batch(&taker, None, (0, SOURCE), marks, &mut entries);
    let cancelled = entries.iter().map(|e| e.cancelled != 0).collect();
    let heard = std::mem::take(&mut *HEARD.lock().expect("heard"));
    (fired, cancelled, heard)
}

#[test]
fn a_batch_reaches_the_handler_as_single_events() {
    let host = PluginHost::empty();
    let manifest = "id = \"rules\"\nname = \"rules\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"rules\"\nthreading = \"concurrent\"\n";
    host.load_linked(manifest, entry).expect("it loads");
    host.enable_all(&mut NoWorlds);

    // Two handlers would decide about a whole batch one after the other: they get single events.
    assert!(host.physics_batch_taker().is_none());
    let second = SECOND.get().expect("subscribed");
    second.cancel().expect("it goes");

    let (fired, cancelled, heard) = fire(&host, &[0, CANCELS], false);
    assert_eq!((fired, cancelled), (2, vec![false, true]));
    let expected = [
        ("first", 0, SOURCE, false),
        ("first", CANCELS, SOURCE, false),
    ];
    assert_eq!(heard, expected);

    // A panic cancels the event it was about, the ones after it still come.
    let (fired, cancelled, heard) = fire(&host, &[PANICS, 0], false);
    assert_eq!((fired, cancelled, heard.len()), (2, vec![true, false], 2));

    // After a write the rest waits.
    let (fired, cancelled, heard) = fire(&host, &[0, WRITES, CANCELS], false);
    assert_eq!((fired, cancelled, heard.len()), (2, vec![false; 3], 2));

    // The event of the changed block itself: the host hears of it before its handler runs.
    let (fired, _, heard) = fire(&host, &[0, 4], true);
    assert_eq!((fired, OWN.load(Ordering::Relaxed)), (2, 1));
    let expected = [("first", 0, SOURCE, false), ("first", 4, STATE, false)];
    assert_eq!(heard, expected);

    // A single block that follows its neighbour, here to air.
    for x in [0, CANCELS] {
        let mut e = soulshale_plugin_host::GameEvent {
            kind: soulshale_plugin::abi::events::event::BLOCK_SHAPE,
            pos: [x, 0, 0],
            key_state: Some(STATE),
            block_state: Some(0),
            value: i64::from(SOURCE),
            ..Default::default()
        };
        e.from.pos = [-2.5, 0.5, 0.5];
        host.game_event(None, &mut e);
        assert_eq!(e.cancelled, x == CANCELS);
    }
}
