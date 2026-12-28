//! A synchronous load does not wait for a job that a worker without a core began: it computes the
//! step itself, and the worker's late result changes nothing.

use std::cell::Cell;
use std::collections::{BinaryHeap, HashMap};
use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use soulshale_base::ChunkPos;
use soulshale_chunk::slots::{
    BlockEntityData, ChunkCodec, ChunkGenerator, ChunkStatus, Decoded, LightEngine, MemoryStore,
    Neighbours, NullCodec, ProtoChunk, RecordMeta, WorldInfo, commit_step,
};

use super::step_tests::NoLight;
use crate::chunks::{ChunkSettings, ChunkSlots, Chunks, Executor, Jobs};

thread_local! {
    static ON_WORKER: Cell<bool> = const { Cell::new(false) };
}

type Job = Box<dyn FnOnce() + Send>;

struct Queued(u32, usize, Job);

impl PartialEq for Queued {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}
impl Eq for Queued {}
impl PartialOrd for Queued {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Queued {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (other.0, other.1).cmp(&(self.0, self.1))
    }
}

/// One worker beside the waiting thread.
#[derive(Default)]
struct Pool {
    jobs: Mutex<BinaryHeap<Queued>>,
    age: AtomicUsize,
}

impl Pool {
    fn run(&self, jobs: Jobs) -> bool {
        let job = {
            let mut queue = self.jobs.lock().unwrap();
            if queue.peek().is_some_and(|job| jobs.cover(job.0)) {
                queue.pop()
            } else {
                None
            }
        };
        job.map(|job| job.2()).is_some()
    }
}

impl Executor for Pool {
    fn spawn(&self, priority: u32, job: Job) {
        let age = self.age.fetch_add(1, Ordering::Relaxed);
        self.jobs.lock().unwrap().push(Queued(priority, age, job));
    }

    fn help(&self, jobs: Jobs) -> bool {
        // The worker begins the step it is held in first.
        self.run(jobs)
    }

    fn may_stall(&self) -> fn() -> bool {
        || ON_WORKER.get()
    }
}

/// Holds the worker in its first step to `at`, as if it lost its core there.
struct Gate {
    at: ChunkStatus,
    commits: bool,
    /// 0: nobody came, 1: the worker is held, 2: it goes on.
    state: Mutex<u8>,
    changed: Condvar,
}

impl Gate {
    /// Whether the worker was held here.
    fn pass(&self, status: ChunkStatus) -> bool {
        if status != self.at || !ON_WORKER.get() {
            return false;
        }
        let mut state = self.state.lock().unwrap();
        if *state > 0 {
            return false;
        }
        if self.commits {
            assert!(commit_step());
        }
        *state = 1;
        self.changed.notify_all();
        let waited = self
            .changed
            .wait_timeout_while(state, Duration::from_secs(30), |s| *s == 1)
            .unwrap();
        assert!(!waited.1.timed_out(), "the worker was never let go");
        true
    }

    fn set(&self, to: u8) {
        *self.state.lock().unwrap() = to;
        self.changed.notify_all();
    }

    fn wait_held(&self) {
        let state = self.state.lock().unwrap();
        let held = self
            .changed
            .wait_timeout_while(state, Duration::from_secs(30), |s| *s == 0)
            .unwrap();
        assert!(!held.1.timed_out(), "the worker never came to the step");
    }
}

/// A mob of the chunks' test data ([`ProtoChunk::extra`]) that the held worker placed.
const LATE: u8 = 100;

/// The mob the features step of the chunks at `x` places.
fn mob(x: i32) -> u8 {
    u8::try_from(x + 50).expect("near the origin")
}

/// Every features step adds a block entity and a mob to its chunk and to one next to it.
struct Chests {
    info: WorldInfo,
    gate: Arc<Gate>,
}

impl ChunkGenerator for Chests {
    fn new_chunk(&self, pos: ChunkPos) -> ProtoChunk {
        ProtoChunk::empty(pos, &self.info)
    }

    fn generate(&self, status: ChunkStatus, chunks: &mut [ProtoChunk], area: &mut Neighbours<'_>) {
        let late = self.gate.pass(status);
        if status != ChunkStatus::Features {
            return;
        }
        for chunk in chunks {
            let by = chunk.pos;
            let chest = BlockEntityData {
                pos: soulshale_base::BlockPos::new(by.x << 4, 0, by.z << 4),
                kind: None,
                nbt: Arc::from([]),
            };
            let place = |chunk: &mut ProtoChunk| {
                chunk.block_entities.push(chest.clone());
                let mut mobs = chunk.extra.as_deref().unwrap_or_default().to_vec();
                mobs.push(mob(by.x) + if late { LATE } else { 0 });
                chunk.extra = Some(mobs.into());
            };
            place(chunk);
            if let Some(next) = area.get_mut(ChunkPos::new(by.x + 1, by.z)) {
                place(next);
            }
        }
    }
}

/// Block entities (their X) and mobs of a chunk, sorted.
type Content = (Vec<i32>, Vec<u8>);

fn content(chunk: &ProtoChunk) -> Content {
    let mut chests: Vec<_> = chunk.block_entities.iter().map(|b| b.pos.x).collect();
    let mut mobs = chunk.extra.as_deref().unwrap_or_default().to_vec();
    chests.sort_unstable();
    mobs.sort_unstable();
    (chests, mobs)
}

/// Notes what is saved of each full chunk, every time.
#[derive(Default)]
struct Saved(Mutex<HashMap<ChunkPos, Vec<Content>>>);

impl ChunkCodec for Saved {
    fn decode(&self, pos: ChunkPos, m: &RecordMeta, b: &[u8]) -> io::Result<Decoded<ProtoChunk>> {
        NullCodec.decode(pos, m, b)
    }

    fn encode(&self, chunk: &ProtoChunk) -> io::Result<(RecordMeta, Arc<[u8]>)> {
        if chunk.status == ChunkStatus::Full {
            let mut saved = self.0.lock().unwrap();
            saved.entry(chunk.pos).or_default().push(content(chunk));
        }
        NullCodec.encode(chunk)
    }

    fn encode_entities(&self, chunk: &ProtoChunk) -> io::Result<(RecordMeta, Arc<[u8]>)> {
        NullCodec.encode_entities(chunk)
    }
}

struct GatedLight(Arc<Gate>);

impl LightEngine for GatedLight {
    fn initialize_light(&self, _: &mut [ProtoChunk]) {
        self.0.pass(ChunkStatus::InitializeLight);
    }
    fn light_chunks(&self, _: &mut [ProtoChunk], _: &mut Neighbours<'_>) {
        self.0.pass(ChunkStatus::Light);
    }
    fn relight(
        &self,
        blocks: &[soulshale_base::BlockPos],
        area: &Neighbours<'_>,
    ) -> Vec<(ChunkPos, soulshale_chunk::light::ChunkLight)> {
        NoLight.relight(blocks, area)
    }
}

const TARGET: ChunkPos = ChunkPos::new(0, 0);

/// Lets the worker go and ends it.
struct Release<'a>(&'a Gate, &'a AtomicBool);

impl Drop for Release<'_> {
    fn drop(&mut self) {
        self.0.set(2);
        self.1.store(true, Ordering::Relaxed);
    }
}

/// Loads the chunk while the worker is held in a step to `at`: whether the load ended before the
/// worker was let go. Checks the chunks before and after the late result.
fn load_beside_a_held_worker(at: ChunkStatus, commits: bool) -> bool {
    soulshale_chunk::facts::install_vanilla(&[], &[], 1);
    let info = WorldInfo {
        dimension: "minecraft:overworld".to_owned(),
        dir: std::env::temp_dir(),
        min_y: 0,
        height: 16,
        seed: 0,
        has_sky_light: true,
        biomes: Arc::from(["minecraft:plains".to_owned()]),
        default_biome: 0,
        air: 0,
    };
    let gate = Arc::new(Gate {
        at,
        commits,
        state: Mutex::new(0),
        changed: Condvar::new(),
    });
    let pool = Arc::new(Pool::default());
    let saved = Arc::new(Saved::default());
    let slots = ChunkSlots {
        store: Arc::new(MemoryStore::default()),
        codec: Arc::clone(&saved) as Arc<dyn ChunkCodec>,
        generator: Arc::new(Chests {
            info: info.clone(),
            gate: Arc::clone(&gate),
        }),
        light: Arc::new(GatedLight(Arc::clone(&gate))),
        executor: Arc::clone(&pool) as Arc<dyn Executor>,
    };
    let mut chunks = Chunks::new(info, ChunkSettings::default(), slots);
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            ON_WORKER.set(true);
            while !stop.load(Ordering::Relaxed) {
                if !pool.run(Jobs::Any) {
                    std::thread::yield_now();
                }
            }
        });
        // The worker alone generates until it is held, between ticks.
        let _ticket = chunks.add_player_ticket(TARGET);
        while *gate.state.lock().unwrap() == 0 {
            chunks.tick();
            std::thread::yield_now();
        }
        gate.wait_held();
        let let_go = commits.then(|| {
            let gate = Arc::clone(&gate);
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                gate.set(2);
            })
        });
        // A panic below must not leave the worker held.
        let release = Release(&gate, &stop);
        let r = 2;
        for z in -r..=r {
            for x in -r..=r {
                chunks.load_now(ChunkPos::new(x, z));
            }
        }
        let before_the_worker = *gate.state.lock().unwrap() == 1;
        let check = |chunks: &Chunks| {
            for z in -r..=r {
                for x in -r..=r {
                    let chunk = chunks.chunk(ChunkPos::new(x, z)).expect("loaded");
                    let (chests, mut mobs) = content(chunk);
                    assert_eq!(chests, [(x - 1) << 4, x << 4], "chunk {x}, {z}");
                    if commits {
                        // The step of the held worker is the one that counts.
                        for m in &mut mobs {
                            *m %= LATE;
                        }
                        mobs.sort_unstable();
                    }
                    assert_eq!(mobs, [mob(x - 1), mob(x)], "chunk {x}, {z}");
                }
            }
        };
        check(&chunks);
        chunks.save_all(true);
        gate.set(2);
        if let Some(let_go) = let_go {
            let_go.join().unwrap();
        }
        // Everything else ends, the late result among it.
        while chunks.steps_in_flight() || !pool.jobs.lock().unwrap().is_empty() {
            chunks.tick();
            std::thread::yield_now();
        }
        stop.store(true, Ordering::Relaxed);
        worker.join().unwrap();
        chunks.tick();
        check(&chunks);
        chunks.save_all(true);
        let saved = saved.0.lock().unwrap();
        for z in -r..=r {
            for x in -r..=r {
                let pos = ChunkPos::new(x, z);
                let now = content(chunks.chunk(pos).expect("loaded"));
                let saved = saved.get(&pos).expect("saved");
                assert!(saved.iter().all(|s| *s == now), "{pos:?}: {saved:?}");
            }
        }
        drop(saved);
        // Generated once: the world hears of every chunk one time.
        let mut generated = Vec::new();
        chunks.take_generated(&mut generated);
        let all = generated.len();
        generated.sort_unstable();
        generated.dedup();
        assert_eq!(generated.len(), all);
        drop(release);
        before_the_worker
    })
}

#[test]
fn a_load_computes_the_step_a_starved_worker_began() {
    for at in [
        ChunkStatus::StructureStarts,
        ChunkStatus::Terrain,
        ChunkStatus::Features,
        ChunkStatus::InitializeLight,
        ChunkStatus::Light,
    ] {
        assert!(
            load_beside_a_held_worker(at, false),
            "the load waited for the worker held in {at:?}"
        );
    }
}

/// A step that has called a plugin or changed a structure is not computed twice.
#[test]
fn a_load_waits_for_a_step_that_committed_itself() {
    assert!(!load_beside_a_held_worker(ChunkStatus::Features, true));
}
