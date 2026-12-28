//! The handles, limits and endings of areas, with a mock generator whose steps wait for the test.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;

use soulshale_abi::worldgen::{AreaSpec, area_flag, area_limits, area_status};
use soulshale_abi::{self as abi, WorldHandle, status};

use super::*;
use crate::api::route::tests::{WORLD, host, plugin_named};

/// The steps of an [`Area`] of the mock.
const STEPS: u32 = 3;
/// The seed of the mock's world.
const SEED: i64 = 7;

/// What the step after [`Mock::gate`] opened does.
#[derive(Clone, Copy)]
enum Then {
    Work,
    Fail,
    Panic,
}

/// A generator that counts its areas.
#[derive(Default)]
struct Mock {
    calls_plugins: bool,
    own_tables: bool,
    /// Areas that exist now.
    alive: Arc<AtomicU32>,
    closed: AtomicU32,
    /// The gate of the next area opened: its first step says it began, then waits.
    gate: CheckedMutex<Option<(Sender<()>, Receiver<Then>)>>,
}

struct MockArea {
    done: u32,
    gate: Option<CheckedMutex<(Sender<()>, Receiver<Then>)>>,
    alive: Arc<AtomicU32>,
}

/// What the mock lays out: it counts as an area.
struct MockStart(Arc<AtomicU32>);

impl Drop for MockStart {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Drop for MockArea {
    fn drop(&mut self) {
        self.alive.fetch_sub(1, Ordering::SeqCst);
    }
}

impl AreaSource for Mock {
    fn seed(&self) -> i64 {
        SEED
    }

    fn calls_plugins(&self) -> bool {
        self.calls_plugins
    }

    fn own_tables(&self) -> bool {
        self.own_tables
    }

    fn open(&self, request: &AreaRequest<'_>) -> Result<Box<dyn Area>> {
        if !request.structures {
            return Err(Error::new(
                area_status::WORLD_UNSUPPORTED,
                "no areas like this",
            ));
        }
        self.alive.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(MockArea {
            done: 0,
            gate: self
                .gate
                .lock()
                .expect("gate")
                .take()
                .map(|gate| CheckedMutex::new("gate", gate)),
            alive: Arc::clone(&self.alive),
        }))
    }

    /// It waits for the gate as an area's step.
    fn lay_out(&self, _: &StructureRequest<'_>) -> Result<(Layout, LaidOut)> {
        self.alive.fetch_add(1, Ordering::SeqCst);
        let start = MockStart(Arc::clone(&self.alive));
        let gate = self.gate.lock().expect("gate").take();
        if let Some((began, open)) = gate {
            began.send(()).expect("the test listens");
            match open.recv().expect("the test opens the gate") {
                Then::Work => {}
                Then::Fail => return Err(Error::new(status::ERROR, "no such luck")),
                Then::Panic => panic!("a layout's bug"),
            }
        }
        let layout = Layout {
            pieces: 1,
            settles: false,
            min: BlockPos { x: 0, y: 0, z: 0 },
            max: BlockPos { x: 9, y: 9, z: 9 },
        };
        Ok((layout, Box::new(start)))
    }

    fn all_closed(&self) {
        self.closed.fetch_add(1, Ordering::SeqCst);
    }
}

impl Area for MockArea {
    fn advance(&mut self) -> Result<()> {
        if let Some(mut gate) = self.gate.take() {
            let (began, open) = gate.get_mut();
            began.send(()).expect("the test listens");
            match open.recv().expect("the test opens the gate") {
                Then::Work => {}
                Then::Fail => return Err(Error::new(status::ERROR, "no such luck")),
                Then::Panic => panic!("a step's bug"),
            }
        }
        self.done += 1;
        Ok(())
    }

    fn progress(&self) -> (u32, u32) {
        (self.done, STEPS)
    }

    fn read(&self, _: &mut ChunkRead<'_>) -> Result<()> {
        Ok(())
    }

    fn updates(&self, _: i32, _: i32) -> Result<[Vec<BlockPos>; 3]> {
        Ok([Vec::new(), Vec::new(), Vec::new()])
    }

    fn entities(&self, _: i32, _: i32) -> Result<Vec<u8>> {
        Ok(Vec::new())
    }

    /// One block at the origin.
    fn feature(&mut self, request: &FeatureRequest<'_>) -> Result<FeatureResult> {
        self.advance()?;
        Ok(FeatureResult {
            blocks: vec![(request.origin, 1)],
            ..FeatureResult::default()
        })
    }

    fn structure(&mut self, laid: LaidOut, _: &StructurePlacing) -> Result<FeatureResult> {
        assert!(laid.is::<MockStart>(), "the source's own");
        self.advance()?;
        Ok(FeatureResult::default())
    }
}

/// A host with the mock as the generator of [`WORLD`], and a plugin.
struct Test {
    host: PluginHost,
    plugin: Arc<Plugin>,
    mock: Arc<Mock>,
}

/// The test's side of a [`Mock::gate`].
struct Gate {
    began: Receiver<()>,
    open: Sender<Then>,
}

impl Test {
    fn new() -> Test {
        Self::with(Mock::default())
    }

    fn with(mock: Mock) -> Test {
        let (host, plugin, _) = host();
        let mock = Arc::new(mock);
        host.set_area_source(WORLD.index, Arc::clone(&mock) as Arc<dyn AreaSource>);
        Test { host, plugin, mock }
    }

    fn areas(&self) -> &Areas {
        &self.host.inner.areas
    }

    fn open_as(&self, plugin: &Plugin, spec: &AreaSpec) -> Result<u64> {
        self.areas().open(&self.host.inner, plugin, WORLD, spec)
    }

    fn open(&self, spec: &AreaSpec) -> std::result::Result<u64, abi::Status> {
        self.open_as(&self.plugin, spec).map_err(|e| e.code)
    }

    fn generate(&self, area: u64, max_ms: u32) -> std::result::Result<u32, abi::Status> {
        let made = self.areas().generate(self.plugin.abi_id, area, max_ms);
        made.map(|progress| progress.done).map_err(|e| e.code)
    }

    /// The gate of the area opened next.
    fn gate(&self) -> Gate {
        let (began, begins) = channel();
        let (open, opens) = channel();
        *self.mock.gate.lock().expect("gate") = Some((began, opens));
        Gate {
            began: begins,
            open,
        }
    }

    /// An area whose first step waits for the gate.
    fn gated(&self) -> (u64, Gate) {
        let gate = self.gate();
        (self.open(&chunks(1, 1)).expect("an area"), gate)
    }

    /// A copy whose first feature waits for the gate.
    fn gated_copy(&self) -> (u64, Gate) {
        let gate = self.gate();
        (self.copy(&chunks(3, 3)).expect("a copy"), gate)
    }

    /// A copy of the chunks of `spec`.
    fn copy(&self, spec: &AreaSpec) -> std::result::Result<u64, abi::Status> {
        let copy = || {
            self.mock.open(&AreaRequest {
                plugin: "test",
                min: [spec.x, spec.z],
                size: [spec.width, spec.depth],
                seed: None,
                structures: true,
            })
        };
        let opened = self.areas().open_copy(&self.plugin, WORLD, spec, copy);
        opened.map_err(|e| e.code)
    }

    fn feature(&self, area: u64) -> std::result::Result<usize, abi::Status> {
        let request = FeatureRequest {
            feature: "test:feature",
            placed: false,
            any_biome: false,
            discard: false,
            origin: BlockPos { x: 0, y: 0, z: 0 },
            seed: 0,
        };
        let result = self
            .areas()
            .feature(self.plugin.abi_id, area, &request)
            .map_err(|e| e.code)?;
        Ok(result.blocks.len())
    }

    fn lay_out_as(
        &self,
        plugin: &Plugin,
        chunk: [i32; 2],
    ) -> std::result::Result<u64, abi::Status> {
        let (inner, areas) = (&self.host.inner, self.areas());
        let laid = areas.lay_out(inner, plugin, WORLD, "test:structure", chunk);
        laid.map(|(start, _)| start).map_err(|e| e.code)
    }

    fn lay_out(&self) -> std::result::Result<u64, abi::Status> {
        self.lay_out_as(&self.plugin, [0, 0])
    }

    fn structure(&self, area: u64, start: u64) -> std::result::Result<(), abi::Status> {
        let placing = StructurePlacing {
            seed: 0,
            offset_y: 0,
            discard: false,
        };
        let placed = (self.areas()).structure(self.plugin.abi_id, area, start, &placing);
        placed.map(drop).map_err(|e| e.code)
    }

    fn starts(&self) -> usize {
        self.areas().lock().starts.len()
    }

    fn alive(&self) -> u32 {
        self.mock.alive.load(Ordering::SeqCst)
    }

    fn closed(&self) -> u32 {
        self.mock.closed.load(Ordering::SeqCst)
    }
}

fn chunks(width: u32, depth: u32) -> AreaSpec {
    AreaSpec {
        size: abi::size_of::<AreaSpec>(),
        x: -3,
        z: 5,
        width,
        depth,
        flags: 0,
        seed: 0,
    }
}

fn seeded(seed: i64) -> AreaSpec {
    AreaSpec {
        flags: area_flag::SEED,
        seed,
        ..chunks(1, 1)
    }
}

#[test]
fn a_spec_is_checked_before_the_generator_sees_it() {
    let test = Test::new();
    let bad = [
        (chunks(0, 1), status::INVALID_ARGUMENT),
        (chunks(1, 0), status::INVALID_ARGUMENT),
        (chunks(33, 1), status::LIMIT),
        (chunks(1, u32::MAX), status::LIMIT),
        (
            AreaSpec {
                flags: 4,
                ..chunks(1, 1)
            },
            status::INVALID_ARGUMENT,
        ),
        (
            AreaSpec {
                size: 4,
                ..chunks(1, 1)
            },
            status::INVALID_ARGUMENT,
        ),
        (
            AreaSpec {
                x: 1_875_000,
                ..chunks(1, 1)
            },
            status::INVALID_ARGUMENT,
        ),
        (
            AreaSpec {
                z: 1_874_999,
                ..chunks(1, 2)
            },
            status::INVALID_ARGUMENT,
        ),
        (
            AreaSpec {
                x: i32::MAX,
                ..chunks(2, 1)
            },
            status::INVALID_ARGUMENT,
        ),
        // The generator's own answer.
        (
            AreaSpec {
                flags: area_flag::NO_STRUCTURES,
                ..chunks(1, 1)
            },
            area_status::WORLD_UNSUPPORTED,
        ),
    ];
    for (spec, expected) in &bad {
        assert_eq!(test.open(spec), Err(*expected), "{spec:?}");
    }
    assert_eq!(test.alive(), 0);
    test.open(&AreaSpec {
        x: 1_874_998,
        z: -1_875_000,
        ..chunks(2, 32)
    })
    .expect("chunks up to the world's limits");

    let stale = WorldHandle {
        generation: 2,
        ..WORLD
    };
    let unknown = WorldHandle { index: 9, ..WORLD };
    for world in [stale, unknown] {
        let opened = test
            .areas()
            .open(&test.host.inner, &test.plugin, world, &chunks(1, 1));
        assert_eq!(opened.map_err(|e| e.code), Err(status::NOT_FOUND));
    }
}

#[test]
fn the_limits_count_per_plugin_and_for_the_server() {
    let test = Test::new();
    test.areas().lock().max_memory = u64::MAX;
    let [other, third] = ["other", "third"].map(|id| plugin_named(&test.host, id, None));
    let handles: Vec<u64> = (0..area_limits::MAX_OPEN)
        .map(|_| test.open(&chunks(1, 1)).expect("an area"))
        .collect();
    assert_eq!(test.open(&chunks(1, 1)), Err(area_status::BUSY));
    for handle in handles {
        test.areas()
            .release(test.plugin.abi_id, handle)
            .expect("released");
    }

    let whole = chunks(32, 32);
    let first = test.open(&whole).expect("1024 chunks");
    test.open(&whole).expect("2048 chunks");
    assert_eq!(test.open(&chunks(1, 1)), Err(area_status::BUSY));
    for _ in 0..2 {
        test.open_as(&other, &whole).expect("a limit of its own");
    }
    let more = test.open_as(&third, &chunks(1, 1));
    assert_eq!(
        more.map_err(|e| e.code),
        Err(area_status::BUSY),
        "the server's"
    );
    test.areas()
        .release(test.plugin.abi_id, first)
        .expect("released");
    test.open_as(&third, &whole)
        .expect("what was released is free");
}

/// The areas of all plugins share a memory that follows the server's limit; one that is finished
/// needs less of it.
#[test]
fn the_memory_of_the_areas_is_limited() {
    let test = Test::new();
    let other = plugin_named(&test.host, "other", None);
    let areas = |limit| {
        test.host.set_area_memory(limit);
        let opened: Vec<u64> = std::iter::from_fn(|| test.open(&chunks(1, 1)).ok()).collect();
        for &area in &opened {
            test.areas()
                .release(test.plugin.abi_id, area)
                .expect("released");
        }
        opened.len()
    };
    assert_eq!(areas(Some(256 << 20)), 7, "64 MiB at least");
    assert_eq!(areas(Some(1 << 30)), 14);
    assert_eq!(areas(Some(64 << 30)), areas(None), "256 MiB at most");

    test.host.set_area_memory(Some(0));
    let largest = test
        .open(&chunks(32, 32))
        .expect("each area is possible alone");
    let small = test.open_as(&other, &chunks(4, 4));
    let refused = small.expect_err("the server's memory");
    assert_eq!(refused.code, area_status::BUSY);
    assert_eq!(test.generate(largest, 1000), Ok(STEPS));
    test.open_as(&other, &chunks(4, 4))
        .expect("a finished area needs less");
}

#[test]
fn the_server_builds_at_most_two_other_seeds() {
    let test = Test::new();
    let other = plugin_named(&test.host, "other", None);
    let first = test.open(&seeded(1)).expect("a seed");
    test.open_as(&other, &seeded(2)).expect("a second one");
    for shared in [1, 2, SEED] {
        test.open(&seeded(shared)).expect("a seed there is");
    }
    assert_eq!(test.open(&seeded(3)), Err(area_status::BUSY));
    let _ = test.areas().release(test.plugin.abi_id, first);
    assert_eq!(
        test.open(&seeded(3)),
        Err(area_status::BUSY),
        "1 is still used"
    );

    let own = Mock {
        own_tables: true,
        ..Mock::default()
    };
    let test = Test::with(own);
    for seed in [SEED, 1, SEED] {
        test.open(&seeded(seed)).expect("own tables and a seed");
    }
    assert_eq!(test.open(&seeded(2)), Err(area_status::BUSY));
}

#[test]
fn a_handle_is_its_plugins_and_ends_with_the_release() {
    let test = Test::new();
    let other = plugin_named(&test.host, "other", None).abi_id;
    let area = test.open(&chunks(1, 1)).expect("an area");
    let areas = test.areas();
    let code = |e: Error| e.code;
    for unknown in [
        areas.release(other, area),
        areas.generate(other, area, 1).map(drop),
    ] {
        assert_eq!(unknown.map_err(code), Err(status::NOT_FOUND));
    }
    let read = |plugin| areas.finished(plugin, area).map(drop).map_err(code);
    assert_eq!(read(test.plugin.abi_id), Err(status::WRONG_PHASE));
    for millis in [0, area_limits::MAX_MILLIS + 1] {
        assert_eq!(test.generate(area, millis), Err(status::INVALID_ARGUMENT));
    }
    for _ in 0..2 {
        assert_eq!(test.generate(area, area_limits::MAX_MILLIS), Ok(STEPS));
    }
    assert_eq!(read(test.plugin.abi_id), Ok(()));
    assert_eq!(read(other), Err(status::NOT_FOUND));

    areas.release(test.plugin.abi_id, area).expect("released");
    assert_eq!((test.alive(), test.closed()), (0, 1));
    assert_eq!(read(test.plugin.abi_id), Err(status::NOT_FOUND));
    assert_eq!(test.generate(area, 1), Err(status::NOT_FOUND));
    assert_ne!(
        test.open(&chunks(1, 1)),
        Ok(area),
        "a handle is given out once"
    );
}

#[test]
fn calls_beyond_the_places_wait_their_time() {
    let test = Test::new();
    let (area, gate) = test.gated();
    let next = test.open(&chunks(1, 1)).expect("an area");
    thread::scope(|scope| {
        let first = scope.spawn(|| test.generate(area, 1000));
        gate.began.recv().expect("it works");
        assert_eq!(test.generate(area, 1), Err(area_status::BUSY));
        assert_eq!(test.generate(next, 5), Ok(0), "no place got free");
        let waiting = scope.spawn(|| test.generate(next, 1000));
        while test.areas().lock().places.waiting.is_empty() {
            thread::yield_now();
        }
        gate.open.send(Then::Work).expect("a step waits");
        assert_eq!(first.join().expect("no panic"), Ok(STEPS));
        assert_eq!(waiting.join().expect("no panic"), Ok(STEPS));
    });
    let table = test.areas().lock();
    assert_eq!((table.places.free, table.places.waiting.len()), (1, 0));
}

#[test]
fn what_ends_an_area_ends_the_call_that_works_on_it() {
    type End = fn(&Test, u64);
    let ends: [(&str, End); 3] = [
        ("release", |test, area| {
            let released = test.areas().release(test.plugin.abi_id, area);
            released.expect("released");
        }),
        ("disable", |test, _| {
            test.areas().drop_plugin(test.plugin.abi_id);
        }),
        ("unload", |test, _| test.host.close_areas(WORLD.index)),
    ];
    for (what, end) in ends {
        let test = Test::new();
        let (area, gate) = test.gated();
        test.open(&chunks(2, 2)).expect("one nobody works on");
        thread::scope(|scope| {
            let working = scope.spawn(|| test.generate(area, 1000));
            gate.began.recv().expect("it works");
            let ending = scope.spawn(|| end(&test, area));
            while test.areas().lock().open.contains_key(&area) {
                thread::yield_now();
            }
            assert!(what != "unload" || !ending.is_finished(), "it waits");
            gate.open.send(Then::Work).expect("a step waits");
            let ended = working.join().expect("no panic");
            assert_eq!(ended, Err(status::NOT_FOUND), "{what}");
            ending.join().expect("no panic");
        });
        let left = u32::from(what == "release");
        assert_eq!(
            (test.alive(), test.areas().lock().open.len()),
            (left, left as usize),
            "{what}"
        );
        // The last call to end tells it, though the area nobody worked on may have before.
        assert_eq!(test.closed() > 0, left == 0, "{what}");
        if what == "unload" {
            assert_eq!(test.open(&chunks(1, 1)), Err(status::NOT_FOUND));
            assert_eq!(
                Arc::strong_count(&test.mock),
                1,
                "nothing keeps the generator"
            );
        }
    }
}

#[test]
fn a_failed_step_ends_its_area_alone() {
    for then in [Then::Fail, Then::Panic] {
        let test = Test::new();
        let (area, gate) = test.gated();
        let healthy = test.open(&chunks(1, 1)).expect("an area");
        gate.open.send(then).expect("a gate");
        for _ in 0..2 {
            assert_eq!(test.generate(area, 1000), Err(status::ERROR));
        }
        assert_eq!(test.alive(), 1, "its chunks are free at once");
        assert_eq!(test.generate(healthy, 1000), Ok(STEPS));
        let releases = [area, healthy].map(|a| test.areas().release(test.plugin.abi_id, a));
        assert!(releases.iter().all(std::result::Result::is_ok));
        assert_eq!(test.closed(), 1);
    }
}

#[test]
fn a_callback_cannot_generate_what_calls_plugins() {
    for calls_plugins in [false, true] {
        let mock = Mock {
            calls_plugins,
            ..Mock::default()
        };
        let test = Test::with(mock);
        let area = test.open(&chunks(1, 1)).expect("an area");
        let callback = crate::crash::enter(test.plugin.tag, false).expect("a callback");
        let expected = if calls_plugins {
            Err(status::WRONG_OWNER)
        } else {
            Ok(STEPS)
        };
        assert_eq!(test.generate(area, 1000), expected);
        drop(callback);
        assert_eq!(test.generate(area, 1000), Ok(STEPS));
    }
}

#[test]
fn a_disabled_plugin_opens_nothing() {
    let test = Test::new();
    test.open(&chunks(1, 1)).expect("an area");
    test.host.inner.begin_disable(&test.plugin);
    assert_eq!(test.alive(), 0, "its areas end before its disable runs");
    assert_eq!(test.open(&chunks(1, 1)), Err(status::DISABLED));
    test.plugin.disabling.store(false, Ordering::SeqCst);
    test.plugin.enabled.store(false, Ordering::SeqCst);
    assert_eq!(test.open(&chunks(1, 1)), Err(status::DISABLED));
    assert_eq!(test.alive(), 0);
}

#[test]
fn a_copy_is_finished_and_counts_as_an_area() {
    let test = Test::new();
    let with = |flags, spec| test.copy(&AreaSpec { flags, ..spec });
    for flags in [area_flag::SEED, area_flag::NO_STRUCTURES, 8] {
        let copied = with(flags, chunks(1, 1));
        assert_eq!(copied, Err(status::INVALID_ARGUMENT), "{flags}");
    }
    assert_eq!(test.copy(&chunks(0, 1)), Err(status::INVALID_ARGUMENT));
    assert_eq!(test.copy(&chunks(21, 20)), Err(status::LIMIT));
    assert_eq!(test.alive(), 0, "nothing was copied for these");

    let area = with(area_flag::BLOCK_ENTITIES, chunks(20, 20)).expect("400 chunks");
    let plugin = test.plugin.abi_id;
    assert!(test.areas().finished(plugin, area).is_ok());
    assert!(test.generate(area, 1).is_ok(), "nothing is left to do");
    test.open(&chunks(32, 32)).expect("1424 chunks");
    let more = || test.copy(&chunks(20, 20));
    more().expect("1824 chunks");
    assert_eq!(more(), Err(area_status::BUSY), "the plugin's 2048");
    test.host.close_areas(WORLD.index);
    assert_eq!(test.alive(), 0);
    assert_eq!(test.feature(area), Err(status::NOT_FOUND));
    assert_eq!(more(), Err(status::NOT_FOUND));
}

#[test]
fn a_feature_needs_a_finished_area_to_itself() {
    let test = Test::new();
    let area = test.open(&chunks(3, 3)).expect("an area");
    assert_eq!(test.feature(area), Err(status::WRONG_PHASE));
    assert_eq!(test.generate(area, 1000), Ok(STEPS));
    let reading = (test.areas().finished(test.plugin.abi_id, area)).expect("finished");
    assert_eq!(test.feature(area), Err(area_status::BUSY));
    drop(reading);
    assert_eq!(test.feature(area), Ok(1));
    let other = plugin_named(&test.host, "other", None).abi_id;
    assert!(test.areas().finished(other, area).is_err());

    // A failed or panicking one leaves the area to the next.
    for then in [Then::Fail, Then::Panic, Then::Work] {
        let (copy, gate) = test.gated_copy();
        gate.open.send(then).expect("a gate");
        let expected = match then {
            Then::Work => Ok(1),
            _ => Err(status::ERROR),
        };
        assert_eq!(test.feature(copy), expected);
        assert_eq!(test.feature(copy), Ok(1));
    }
}

#[test]
fn what_ends_an_area_ends_its_feature() {
    let test = Test::new();
    let (area, gate) = test.gated_copy();
    thread::scope(|scope| {
        let working = scope.spawn(|| test.feature(area));
        gate.began.recv().expect("it works");
        assert_eq!(test.feature(area), Err(area_status::BUSY));
        let ending = scope.spawn(|| test.host.close_areas(WORLD.index));
        while test.areas().lock().open.contains_key(&area) {
            thread::yield_now();
        }
        assert!(!ending.is_finished(), "the world waits for it");
        gate.open.send(Then::Work).expect("a feature waits");
        let ended = working.join().expect("no panic");
        assert_eq!(ended, Err(status::NOT_FOUND));
        ending.join().expect("no panic");
    });
    assert_eq!(test.alive(), 0);
    assert_eq!(Arc::strong_count(&test.mock), 1);
}

#[test]
fn a_start_is_used_up_by_every_placement() {
    let test = Test::new();
    let areas = test.areas();
    let other = plugin_named(&test.host, "other", None);
    let copy = test.copy(&chunks(3, 3)).expect("a copy");
    let unfinished = test.open(&chunks(1, 1)).expect("an area");
    for (area, expected) in [
        (copy, Ok(())),
        (unfinished, Err(status::WRONG_PHASE)),
        (999, Err(status::NOT_FOUND)),
    ] {
        let start = test.lay_out().expect("laid out");
        assert_eq!(test.structure(area, start), expected);
        assert_eq!(test.structure(copy, start), Err(status::NOT_FOUND), "used");
        assert_eq!((test.starts(), test.alive()), (0, 2));
    }
    for then in [Then::Fail, Then::Panic] {
        let (copy, gate) = test.gated_copy();
        let start = test.lay_out().expect("laid out");
        gate.open.send(then).expect("a gate");
        assert_eq!(test.structure(copy, start), Err(status::ERROR));
        assert_eq!(
            (test.starts(), test.structure(copy, start)),
            (0, Err(status::NOT_FOUND))
        );
        assert_eq!(test.feature(copy), Ok(1), "the area is as it was");
        areas.release(test.plugin.abi_id, copy).expect("released");
    }

    let start = test.lay_out().expect("laid out");
    let foreign = areas.release_start(other.abi_id, start);
    assert_eq!(foreign.map_err(|e| e.code), Err(status::NOT_FOUND));
    let release = || (areas.release_start(test.plugin.abi_id, start)).map_err(|e| e.code);
    assert_eq!(release(), Ok(()));
    assert_eq!(release(), Err(status::NOT_FOUND));
    assert_eq!(test.closed(), 0, "areas are open");
}

#[test]
fn a_start_belongs_to_its_world() {
    let test = Test::new();
    let start = test.lay_out().expect("laid out");
    let another = Arc::new(Mock::default());
    test.host
        .set_area_source(WORLD.index + 1, another as Arc<dyn AreaSource>);
    let world = WorldHandle {
        index: WORLD.index + 1,
        ..WORLD
    };
    let spec = chunks(1, 1);
    let request = AreaRequest {
        plugin: "test",
        min: [0, 0],
        size: [1, 1],
        seed: None,
        structures: true,
    };
    let copy = || test.mock.open(&request);
    let area = test.areas().open_copy(&test.plugin, world, &spec, copy);
    let area = area.expect("a copy");
    assert_eq!(test.structure(area, start), Err(status::INVALID_ARGUMENT));
    assert_eq!(test.starts(), 0);
    assert_eq!(test.closed(), 1, "nothing of its own world is left");
}

#[test]
fn starts_have_limits_and_a_place_in_the_world() {
    let test = Test::new();
    for chunk in [[1_875_000, 0], [0, i32::MIN]] {
        let laid = test.lay_out_as(&test.plugin, chunk);
        assert_eq!(laid, Err(status::INVALID_ARGUMENT));
    }
    let starts: Vec<u64> = (0..area_limits::MAX_STARTS)
        .map(|_| test.lay_out().expect("a start"))
        .collect();
    assert_eq!(test.lay_out(), Err(area_status::BUSY));
    let other = plugin_named(&test.host, "other", None);
    test.lay_out_as(&other, [0, 0]).expect("a limit of its own");
    let release = test.areas().release_start(test.plugin.abi_id, starts[0]);
    release.expect("released");
    test.lay_out().expect("what was released is free");
    test.areas().drop_plugin(test.plugin.abi_id);
    assert_eq!((test.starts(), test.alive()), (1, 1));

    // Tables of their own count as another seed, which areas and starts share.
    let own = Mock {
        own_tables: true,
        ..Mock::default()
    };
    let test = Test::with(own);
    for seed in [1, 2] {
        test.open(&seeded(seed)).expect("an area");
    }
    assert_eq!(test.lay_out(), Err(area_status::BUSY));
    test.areas().drop_plugin(test.plugin.abi_id);
    test.lay_out().expect("a start");
    test.open(&seeded(1)).expect("the other one");
    test.open(&seeded(SEED)).expect("the start's tables");
    assert_eq!(test.open(&seeded(2)), Err(area_status::BUSY));
    let callback = crate::crash::enter(test.plugin.tag, false).expect("a callback");
    assert_eq!(test.lay_out(), Err(status::WRONG_OWNER));
    drop(callback);
}

#[test]
fn an_unloading_world_waits_for_a_layout_and_a_placement() {
    for placing in [false, true] {
        for unload in [false, true] {
            let test = Test::new();
            let (copy, gate, start) = if placing {
                let (copy, gate) = test.gated_copy();
                (copy, gate, test.lay_out().expect("laid out"))
            } else {
                (0, test.gate(), 0)
            };
            thread::scope(|scope| {
                let working = scope.spawn(|| {
                    if placing {
                        test.structure(copy, start)
                    } else {
                        test.lay_out().map(drop)
                    }
                });
                gate.began.recv().expect("it works");
                if placing {
                    let release = test.areas().release_start(test.plugin.abi_id, start);
                    assert!(release.is_err(), "it is being used");
                }
                let ending = scope.spawn(|| {
                    if unload {
                        test.host.close_areas(WORLD.index);
                    } else {
                        test.areas().drop_plugin(test.plugin.abi_id);
                    }
                });
                while test.starts() > 0 {
                    thread::yield_now();
                }
                assert!(!unload || !ending.is_finished(), "the world waits for it");
                gate.open.send(Then::Work).expect("it waits");
                let ended = working.join().expect("no panic");
                assert_eq!(ended, Err(status::NOT_FOUND));
                ending.join().expect("no panic");
            });
            assert_eq!((test.alive(), test.starts()), (0, 0));
            assert!(test.closed() > 0);
            if unload {
                assert_eq!(test.lay_out(), Err(status::NOT_FOUND));
                assert_eq!(Arc::strong_count(&test.mock), 1);
            }
        }
    }
}

#[test]
fn a_failed_layout_leaves_nothing() {
    for then in [Then::Fail, Then::Panic] {
        let test = Test::new();
        let gate = test.gate();
        gate.open.send(then).expect("a gate");
        assert_eq!(test.lay_out(), Err(status::ERROR));
        assert_eq!((test.alive(), test.starts(), test.closed()), (0, 0, 1));
    }
}
