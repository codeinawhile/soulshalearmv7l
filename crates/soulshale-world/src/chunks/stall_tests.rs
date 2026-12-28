//! A synchronous load whose job never reports back fails with an error after the stall limit
//! instead of blocking its thread until the watchdog ends the server.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use soulshale_base::ChunkPos;
use soulshale_chunk::slots::{
    ChunkGenerator, ChunkStatus, ChunkStore, CompletionTarget, MemoryStore, Neighbours, NullCodec,
    Priority, ProtoChunk, StoreOp, Token, WorldInfo, give_up_step,
};

use super::step_tests::{Blank, NoLight};
use crate::chunks::{ChunkSettings, ChunkSlots, Chunks, Executor, InlineExecutor, Jobs};

/// A store that keeps every read and never answers it (a lost job).
#[derive(Default)]
struct Silent(Mutex<Vec<CompletionTarget>>);

impl ChunkStore for Silent {
    fn submit(&self, _: Token, _: Vec<StoreOp>, _: Priority, to: CompletionTarget) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(to);
    }

    fn cancel(&self, _: Token) {}
}

fn info() -> WorldInfo {
    WorldInfo {
        dimension: "minecraft:overworld".to_owned(),
        dir: std::env::temp_dir(),
        min_y: 0,
        height: 16,
        seed: 0,
        has_sky_light: true,
        biomes: Arc::from(["minecraft:plains".to_owned()]),
        default_biome: 0,
        air: 0,
    }
}

#[test]
fn a_load_without_progress_gives_up_instead_of_hanging() {
    let (tx, rx) = mpsc::channel();
    let spawned = soulshale_platform::thread::named("stalled load".to_owned()).spawn(move || {
        soulshale_chunk::facts::install_vanilla(&[], &[], 1);
        let info = info();
        let slots = ChunkSlots {
            store: Arc::new(Silent::default()),
            codec: Arc::new(NullCodec),
            generator: Arc::new(Blank(info.clone())),
            light: Arc::new(NoLight),
            executor: Arc::new(InlineExecutor),
        };
        let mut chunks = Chunks::new(info, ChunkSettings::default(), slots);
        chunks.stall_limit = Duration::from_millis(200);
        let pos = ChunkPos::new(0, 0);
        chunks.load_now(pos);
        let _ = tx.send(chunks.is_loaded_full(pos));
    });
    assert!(spawned.is_ok());
    let loaded = rx
        .recv_timeout(Duration::from_secs(30))
        .expect("the load hung on a job that never reports back");
    assert!(!loaded);
}

/// A generator whose features step has to ask a plugin that cannot answer while it is `busy`.
struct Asks {
    blank: Blank,
    busy: Arc<AtomicBool>,
}

impl ChunkGenerator for Asks {
    fn new_chunk(&self, pos: ChunkPos) -> ProtoChunk {
        self.blank.new_chunk(pos)
    }

    fn generate(&self, status: ChunkStatus, _: &mut [ProtoChunk], _: &mut Neighbours<'_>) {
        if status == ChunkStatus::Features && self.busy.load(Ordering::Relaxed) {
            give_up_step();
            soulshale_handover::waker().refuse();
        }
    }
}

/// A load whose step must ask a plugin that waits for this very load ends at once without the
/// chunk; the step runs later and the chunk is complete then.
#[test]
fn a_load_that_waits_for_a_plugin_in_its_own_call_ends_and_the_chunk_comes_later() {
    soulshale_chunk::facts::install_vanilla(&[], &[], 1);
    let info = info();
    let busy = Arc::new(AtomicBool::new(true));
    let slots = ChunkSlots {
        store: Arc::new(MemoryStore::default()),
        codec: Arc::new(NullCodec),
        generator: Arc::new(Asks {
            blank: Blank(info.clone()),
            busy: Arc::clone(&busy),
        }),
        light: Arc::new(NoLight),
        executor: Arc::new(InlineExecutor),
    };
    let mut chunks = Chunks::new(info, ChunkSettings::default(), slots);
    let pos = ChunkPos::new(0, 0);
    let start = soulshale_platform::time::now();
    chunks.load_now(pos);
    assert!(!chunks.is_loaded_full(pos));
    assert!(start.elapsed() < Duration::from_secs(1), "it ends at once");
    busy.store(false, Ordering::Relaxed);
    chunks.load_now(pos);
    assert!(chunks.is_loaded_full(pos));
}

/// Runs the jobs only in the waiting thread, and ends the plugin's call (`busy`) after `left`
/// of them.
struct Late {
    jobs: Mutex<VecDeque<Box<dyn FnOnce() + Send>>>,
    left: AtomicUsize,
    busy: Arc<AtomicBool>,
}

impl Executor for Late {
    fn spawn(&self, _: u32, job: Box<dyn FnOnce() + Send>) {
        self.jobs.lock().unwrap().push_back(job);
    }

    fn help(&self, _: Jobs) -> bool {
        let job = self.jobs.lock().unwrap().pop_front();
        let Some(job) = job else {
            return false;
        };
        job();
        if self.left.load(Ordering::Relaxed) == 0 {
            return true;
        }
        if self.left.fetch_sub(1, Ordering::Relaxed) == 1 {
            self.busy.store(false, Ordering::Relaxed);
        }
        true
    }
}

/// A step started for a load inside a plugin's call is refused only once the next load waits,
/// after the call: that load tries the step again and gets its chunk.
#[test]
fn a_refusal_left_over_from_an_earlier_load_does_not_end_the_next() {
    soulshale_chunk::facts::install_vanilla(&[], &[], 1);
    let info = info();
    let busy = Arc::new(AtomicBool::new(true));
    let late = Arc::new(Late {
        jobs: Mutex::default(),
        left: AtomicUsize::new(0),
        busy: Arc::clone(&busy),
    });
    let slots = ChunkSlots {
        store: Arc::new(MemoryStore::default()),
        codec: Arc::new(NullCodec),
        generator: Arc::new(Asks {
            blank: Blank(info.clone()),
            busy,
        }),
        light: Arc::new(NoLight),
        executor: Arc::clone(&late) as Arc<dyn Executor>,
    };
    let mut chunks = Chunks::new(info, ChunkSettings::default(), slots);
    // The second load starts the refused step of the first chunk again.
    let pos = ChunkPos::new(0, 0);
    for x in [0, 40] {
        chunks.load_now(ChunkPos::new(x, 0));
        assert!(!chunks.is_loaded_full(ChunkPos::new(x, 0)));
    }
    let started = late.jobs.lock().unwrap().len();
    assert!(started > 0, "steps of the earlier loads are left");
    late.left.store(started, Ordering::Relaxed);
    chunks.load_now(pos);
    assert!(chunks.is_loaded_full(pos));
}
