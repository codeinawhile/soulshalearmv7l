//! A chunk no record can be made of stays in memory; every other chunk is saved without it.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use soulshale_base::ChunkPos;
use soulshale_base::hash::FxHashSet;
use soulshale_chunk::ProtoChunk;
use soulshale_chunk::slots::{
    ChunkCodec, ChunkStatus, Decoded, MemoryStore, RecordMeta, WorldInfo,
};
use soulshale_storage::region::RegionFile;
use soulshale_storage::{AnvilCodec, Compression, IoPool, RegionStore, StoreSettings, WorldFormat};

use super::refused_tests::{blank_world, world_on};
use super::step_tests::{Blank, NoLight};
use super::unsaveable_tests::{furnish, load, records, unload};
use crate::chunks::{ChunkSettings, ChunkSlots, Chunks, FULL_LEVEL, InlineExecutor, SaveFence};

const BAD: ChunkPos = ChunkPos::new(0, 0);
const GOOD: ChunkPos = ChunkPos::new(1, 0);

/// Panics at the chunk `BAD` while `broken`, and at its POI while `broken_poi`.
struct Breaking {
    inner: AnvilCodec,
    broken: AtomicBool,
    broken_poi: AtomicBool,
}

impl ChunkCodec for Breaking {
    fn decode(
        &self,
        pos: ChunkPos,
        meta: &RecordMeta,
        bytes: &[u8],
    ) -> io::Result<Decoded<ProtoChunk>> {
        self.inner.decode(pos, meta, bytes)
    }

    fn stored_status(
        &self,
        pos: ChunkPos,
        meta: &RecordMeta,
        bytes: &[u8],
    ) -> io::Result<ChunkStatus> {
        self.inner.stored_status(pos, meta, bytes)
    }

    fn encode(&self, chunk: &ProtoChunk) -> io::Result<(RecordMeta, Arc<[u8]>)> {
        assert!(
            chunk.pos != BAD || !self.broken.load(Ordering::Relaxed),
            "broken on purpose"
        );
        self.inner.encode(chunk)
    }

    fn decode_entities(
        &self,
        pos: ChunkPos,
        meta: &RecordMeta,
        bytes: &[u8],
    ) -> io::Result<Decoded<Vec<Arc<[u8]>>>> {
        self.inner.decode_entities(pos, meta, bytes)
    }

    fn encode_entities(&self, chunk: &ProtoChunk) -> io::Result<(RecordMeta, Arc<[u8]>)> {
        self.inner.encode_entities(chunk)
    }

    fn decode_poi(
        &self,
        pos: ChunkPos,
        meta: &RecordMeta,
        bytes: &[u8],
    ) -> io::Result<Decoded<Option<Arc<[u8]>>>> {
        self.inner.decode_poi(pos, meta, bytes)
    }

    fn encode_poi(&self, chunk: &ProtoChunk) -> io::Result<(RecordMeta, Arc<[u8]>)> {
        assert!(
            chunk.pos != BAD || !self.broken_poi.load(Ordering::Relaxed),
            "broken on purpose"
        );
        self.inner.encode_poi(chunk)
    }
}

#[test]
fn a_chunk_that_cannot_be_encoded_leaves_the_others_saved() {
    soulshale_chunk::facts::install_vanilla(&[], &[], 1);
    let dir = std::env::temp_dir().join(format!("soulshale-left-out-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let info = WorldInfo {
        dimension: "minecraft:overworld".to_owned(),
        dir: dir.clone(),
        min_y: 0,
        height: 16,
        seed: 0,
        has_sky_light: true,
        biomes: Arc::from(["minecraft:plains".to_owned()]),
        default_biome: 0,
        air: 0,
    };
    let codec = Arc::new(Breaking {
        inner: AnvilCodec::new(&info, Compression::Deflate),
        broken: true.into(),
        broken_poi: false.into(),
    });
    let io = IoPool::new(1).expect("io pool");
    let store = RegionStore::new(
        dir.clone(),
        WorldFormat::Anvil,
        StoreSettings::default(),
        io.clone(),
    );
    let slots = ChunkSlots {
        store: Arc::new(store),
        codec: codec.clone(),
        generator: Arc::new(Blank(info.clone())),
        light: Arc::new(NoLight),
        executor: Arc::new(InlineExecutor),
    };
    let mut chunks = Chunks::new(info, ChunkSettings::default(), slots);
    let fence = Arc::new(SaveFence::default());
    chunks.share_save_fence(Arc::clone(&fence));
    for pos in [BAD, GOOD] {
        chunks.add_ticket(pos, FULL_LEVEL);
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    while !(chunks.is_loaded_full(BAD) && chunks.is_loaded_full(GOOD)) {
        assert!(Instant::now() < deadline, "the chunks did not load");
        chunks.tick();
        std::thread::sleep(Duration::from_millis(1));
    }
    let stored = |pos: ChunkPos| {
        let region = RegionFile::open(&dir.join("region/r.0.0.mca"), false);
        region
            .expect("open")
            .and_then(|region| region.read_record(pos).expect("record"))
            .is_some()
    };

    let written_back = |chunks: &mut Chunks| chunks.written_back(FxHashSet::default());
    let mark = chunks.save_mark();
    // The save under way at a mark may have taken the chunks before it.
    chunks.save_all(true);
    assert!(!chunks.on_disk_since(mark, GOOD));
    chunks.mark_dirty(GOOD);
    written_back(&mut chunks);
    // Twice: it is tried again with every save and never holds the save up.
    for _ in 0..2 {
        chunks.save_all(true);
        assert!(!stored(BAD));
        assert!(stored(GOOD));
        assert!(chunks.on_disk_since(mark, GOOD), "it waits for no other");
        assert!(!chunks.on_disk_since(mark, BAD));
        assert!(chunks.left_out().contains_key(&BAD));
        assert!(!chunks.saves_under_way());
        assert!(chunks.outstanding_writes(), "an unload would lose it");
    }
    let told = fence.take_left_out();
    assert_eq!(told.len(), 1);
    assert_eq!((told[0].0.as_str(), told[0].1), ("minecraft:overworld", 1));
    assert_eq!(fence.take_left_out().len(), 0, "told once");

    codec.broken.store(false, Ordering::Relaxed);
    chunks.save_all(true);
    assert!(stored(BAD));
    assert!(chunks.on_disk_since(mark, BAD), "a later save has it");
    chunks.mark_dirty(GOOD);
    assert!(!chunks.on_disk(GOOD) && chunks.on_disk_since(mark, GOOD));
    let next = chunks.save_mark();
    assert!(!chunks.on_disk_since(next, GOOD));
    chunks.save_all(true);
    assert!(!chunks.outstanding_writes());
    assert_eq!(fence.take_left_out()[0].1, 0);
    drop(chunks);
    io.shutdown();
    std::fs::remove_dir_all(&dir).expect("remove");
}

/// Only the joint save point a chunk is missing from is not whole, however soon the next one comes
/// and whoever asks for it.
#[test]
fn every_joint_save_point_knows_of_the_chunks_it_lacks() {
    soulshale_chunk::facts::install_vanilla(&[], &[], 1);
    let info = blank_world(&std::env::temp_dir());
    let codec = Arc::new(Breaking {
        inner: AnvilCodec::new(&info, Compression::Deflate),
        broken: true.into(),
        broken_poi: false.into(),
    });
    let mut chunks = world_on(info, codec.clone(), Arc::new(MemoryStore::default()));
    let fence = Arc::new(SaveFence::default());
    chunks.share_save_fence(Arc::clone(&fence));
    load(&mut chunks, BAD);
    chunks.mark_dirty(BAD);
    // As the server takes them, without a tick in between.
    let mut is_whole = || {
        chunks.wait_for_fence();
        chunks.save_all(false);
        chunks.begin_group(&|n, job| (0..n).for_each(job));
        fence.hold();
        assert!(fence.drained());
        let whole = fence.release();
        chunks.finish_group();
        whole
    };
    assert!(!is_whole());
    assert!(!is_whole(), "nothing changed in it since");
    codec.broken.store(false, Ordering::Relaxed);
    assert!(is_whole());
}

/// The POI of a chunk could not be encoded when it unloaded, and it is loaded again: the next save
/// has them, although nothing changes them any more.
#[test]
fn poi_that_failed_at_the_unload_are_saved_after_the_next_load() {
    soulshale_chunk::facts::install_vanilla(&[], &[], 1);
    let info = blank_world(&std::env::temp_dir());
    let codec = Arc::new(Breaking {
        inner: AnvilCodec::new(&info, Compression::Deflate),
        broken: false.into(),
        broken_poi: true.into(),
    });
    let store = Arc::new(MemoryStore::default());
    let mut chunks = world_on(info, codec.clone(), store.clone());
    let ticket = load(&mut chunks, BAD);
    furnish(&mut chunks, BAD);
    unload(&mut chunks, BAD, ticket);
    chunks.tick();
    assert_eq!(records(&store, BAD), [true, true, false]);

    load(&mut chunks, BAD);
    codec.broken_poi.store(false, Ordering::Relaxed);
    chunks.save_all(true);
    assert_eq!(records(&store, BAD), [true, true, true]);
}
