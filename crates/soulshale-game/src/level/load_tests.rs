//! Synchronous loads of a level with plugins: the level answers while it waits.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use soulshale_base::{BlockPos, ChunkPos};
use soulshale_chunk::slots::FlatGenerator;
use soulshale_world::chunks::{Executor, Jobs};

use super::Level;
use super::tests::{CrystalGenerator, level_on, level_with, tick};
use crate::block::Behaviours;
use crate::hooks::{Event, EventKind, GameHooks, HookWorld};

const TARGET: ChunkPos = ChunkPos::new(21, 0);
const NESTED: ChunkPos = ChunkPos::new(60, 0);

/// Keeps the jobs until the waiting thread runs them, once `hold` is set.
#[derive(Default)]
struct OnHelp {
    hold: AtomicBool,
    waiting: AtomicBool,
    jobs: Mutex<Vec<Box<dyn FnOnce() + Send>>>,
}

impl Executor for OnHelp {
    fn spawn(&self, _: u32, job: Box<dyn FnOnce() + Send>) {
        if self.hold.load(Ordering::Relaxed) {
            self.jobs.lock().expect("jobs").push(job);
        } else {
            job();
        }
    }

    fn blocked(&self, blocked: bool, _: Jobs) {
        self.waiting.store(blocked, Ordering::Relaxed);
    }

    fn help(&self, _: Jobs) -> bool {
        let job = self.jobs.lock().expect("jobs").pop();
        job.map(|job| job()).is_some()
    }
}

#[derive(Default)]
struct Listener {
    turns: AtomicUsize,
    loads: AtomicUsize,
    turning: AtomicBool,
    panics: AtomicBool,
}

impl GameHooks for Listener {
    fn wants(&self, kind: EventKind) -> bool {
        kind == EventKind::ChunkLoad
    }

    fn event(&self, _: HookWorld<'_>, event: &mut Event) {
        assert!(!self.turning.load(Ordering::Relaxed), "an event in a turn");
        if event.pos == BlockPos::new(TARGET.x, 0, TARGET.z) {
            self.loads.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn while_loading(&self, level: &mut Level, run: &mut dyn FnMut()) {
        self.turning.store(true, Ordering::Relaxed);
        assert!(!level.block(BlockPos::new(0, -61, 0)).is_air());
        level.load_chunk(NESTED);
        assert!(!level.chunks.is_full(NESTED), "a load inside a load");
        run();
        self.turning.store(false, Ordering::Relaxed);
        self.turns.fetch_add(1, Ordering::Relaxed);
        assert!(!self.panics.load(Ordering::Relaxed), "asked to panic");
    }
}

fn level() -> (Level, Arc<OnHelp>, Arc<Listener>) {
    let executor = Arc::new(OnHelp::default());
    let mut level = level_on(
        Behaviours::vanilla(),
        |info| Arc::new(FlatGenerator::classic(info)),
        executor.clone(),
    );
    let listener = Arc::new(Listener::default());
    level.set_hooks(listener.clone());
    executor.hold.store(true, Ordering::Relaxed);
    (level, executor, listener)
}

/// While a load waits, the level is readable, a load inside it is refused, and the chunk's
/// `CHUNK_LOAD` comes once, after the wait.
#[test]
fn a_loading_level_answers_and_refuses_nested_loads() {
    let (mut level, executor, listener) = level();
    level.load_chunk(TARGET);
    assert!(level.chunks.is_full(TARGET));
    assert!(listener.turns.load(Ordering::Relaxed) > 0);
    assert_eq!(listener.loads.load(Ordering::Relaxed), 1);
    assert!(!executor.waiting.load(Ordering::Relaxed));
    level.load_chunk(NESTED);
    assert!(level.chunks.is_full(NESTED), "the next load works again");
}

/// A panic in a turn of the wait leaves the chunk system in place and the executor told.
#[test]
fn a_panic_while_loading_keeps_the_chunk_system() {
    let (mut level, executor, listener) = level();
    listener.panics.store(true, Ordering::Relaxed);
    let load = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| level.load_chunk(TARGET)));
    assert!(load.is_err());
    assert!(!executor.waiting.load(Ordering::Relaxed));
    listener.panics.store(false, Ordering::Relaxed);
    level.load_chunk(TARGET);
    assert!(level.chunks.is_full(TARGET));
}

/// Which load events of the crystal's chunk came, each with whether its entities count as
/// loaded and how many crystals its handler finds.
#[derive(Default)]
struct Seen(Mutex<Vec<(EventKind, bool, usize)>>);

const CRYSTAL: ChunkPos = ChunkPos::new(8, 0);

fn crystals(entities: &crate::state::Entities) -> usize {
    entities
        .store
        .sections()
        .in_chunk(CRYSTAL.x, CRYSTAL.z)
        .count()
}

impl GameHooks for Seen {
    fn wants(&self, kind: EventKind) -> bool {
        matches!(kind, EventKind::ChunkLoad | EventKind::EntitiesLoad)
    }

    fn event(&self, world: HookWorld<'_>, event: &mut Event) {
        if event.pos == BlockPos::new(CRYSTAL.x, 0, CRYSTAL.z) {
            let level = world.level.expect("the level");
            let entities = world.entities.unwrap_or(&level.entities);
            let seen = (
                event.kind,
                level.entities_loaded(CRYSTAL),
                crystals(entities),
            );
            self.0.lock().expect("seen").push(seen);
        }
    }
}

/// The entities of a chunk are in the world in its `CHUNK_LOAD`, and `ENTITIES_LOAD` follows,
/// however the chunk loads. While a step holds the entities out of the level, they wait for the
/// entity manager. Either way each is there once.
#[test]
fn the_entities_of_a_chunk_are_there_in_its_load_event() {
    let load: [fn(&mut Level); 4] = [
        |level| {
            level.chunks.add_ticket(CRYSTAL, 31);
        },
        |level| level.load_chunk_for_plugin(CRYSTAL),
        |level| level.load_chunk(CRYSTAL),
        |level| {
            let entities = level.lend_entities();
            level.load_chunk(CRYSTAL);
            level.return_entities(entities);
        },
    ];
    for (i, load) in load.into_iter().enumerate() {
        let mut level = level_with(Behaviours::vanilla(), |info| {
            Arc::new(CrystalGenerator(FlatGenerator::classic(info)))
        });
        let seen = Arc::new(Seen::default());
        level.set_hooks(seen.clone());
        load(&mut level);
        level.chunks.add_ticket(CRYSTAL, 31);
        for _ in 0..4 {
            tick(&mut level);
        }
        let found = if i == 3 { (false, 0) } else { (true, 1) };
        let expected = [
            (EventKind::ChunkLoad, found.0, found.1),
            (EventKind::EntitiesLoad, true, 1),
        ];
        assert_eq!(*seen.0.lock().expect("seen"), expected, "way {i}");
        assert_eq!(crystals(&level.entities), 1, "way {i}");
    }
}

/// Without a listener the entities wait for the entity manager, as in Vanilla, except after a
/// load a plugin asked for.
#[test]
fn without_a_listener_the_entities_wait_for_the_entity_manager() {
    for plugin in [false, true] {
        let mut level = level_with(Behaviours::vanilla(), |info| {
            Arc::new(CrystalGenerator(FlatGenerator::classic(info)))
        });
        if plugin {
            level.load_chunk_for_plugin(CRYSTAL);
        } else {
            level.load_chunk(CRYSTAL);
        }
        assert_eq!(level.entities_loaded(CRYSTAL), plugin);
        assert_eq!(crystals(&level.entities), usize::from(plugin));
    }
}

/// A plugin that asks for a chunk the game loaded within this tick finds its entities, which
/// would come with the entity manager otherwise.
#[test]
fn a_plugin_finds_the_entities_of_a_chunk_the_game_just_loaded() {
    let mut level = level_with(Behaviours::vanilla(), |info| {
        Arc::new(CrystalGenerator(FlatGenerator::classic(info)))
    });
    level.load_chunk(CRYSTAL);
    level.load_chunk_for_plugin(CRYSTAL);
    assert!(level.entities_loaded(CRYSTAL));
    assert_eq!(crystals(&level.entities), 1);
    level.chunks.add_ticket(CRYSTAL, 31);
    for _ in 0..4 {
        tick(&mut level);
    }
    assert_eq!(crystals(&level.entities), 1);
}

/// Asks for the crystal's chunk in the first `CHUNK_LOAD` of another one.
#[derive(Default)]
struct Asks {
    asked: AtomicBool,
    seen: Mutex<Vec<(EventKind, usize)>>,
}

impl GameHooks for Asks {
    fn wants(&self, kind: EventKind) -> bool {
        matches!(kind, EventKind::ChunkLoad | EventKind::EntitiesLoad)
    }

    fn event_level(&self, lent: &mut crate::hooks::LentLevel<'_>, event: &mut Event) {
        if event.pos == BlockPos::new(CRYSTAL.x, 0, CRYSTAL.z) {
            let there = crystals(&lent.level.entities);
            self.seen.lock().expect("seen").push((event.kind, there));
        } else if lent.level.chunks.is_full(CRYSTAL) && !self.asked.swap(true, Ordering::Relaxed) {
            lent.level.load_chunk_for_plugin(CRYSTAL);
            let there = crystals(&lent.level.entities);
            self.seen.lock().expect("seen").push((event.kind, there));
        }
    }

    fn event_entities(
        &self,
        _: Option<&Level>,
        entities: &mut crate::state::Entities,
        event: &mut Event,
    ) {
        if event.pos == BlockPos::new(CRYSTAL.x, 0, CRYSTAL.z) {
            let seen = (event.kind, crystals(entities));
            self.seen.lock().expect("seen").push(seen);
        }
    }
}

/// Of two chunks that went live together, the handler of the first finds the second with its
/// entities; its load events come then, in their order and once.
#[test]
fn a_chunk_asked_for_before_its_load_event_has_it_at_once() {
    let mut level = level_with(Behaviours::vanilla(), |info| {
        Arc::new(CrystalGenerator(FlatGenerator::classic(info)))
    });
    let asks = Arc::new(Asks::default());
    level.set_hooks(asks.clone());
    // The chunk before it goes live with it.
    level.chunks.add_ticket(CRYSTAL, 31);
    for _ in 0..4 {
        tick(&mut level);
    }
    let expected = [
        (EventKind::ChunkLoad, 1),
        (EventKind::EntitiesLoad, 1),
        (EventKind::ChunkLoad, 1),
    ];
    assert_eq!(*asks.seen.lock().expect("seen"), expected);
    assert_eq!(level.load_events, [] as [Option<ChunkPos>; 0]);
}
