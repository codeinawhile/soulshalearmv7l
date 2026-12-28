//! A generator whose chunks stand alone ([`ChunkGenerator::chunks_stand_alone`]): its unfinished
//! chunks are not saved, and nothing waits for them.

use std::sync::Arc;
use std::time::Duration;

use soulshale_base::{BlockPos, ChunkPos};
use soulshale_chunk::slots::{ChunkGenerator, ChunkStatus, MemoryStore, Neighbours, WorldInfo};
use soulshale_chunk::{BlockStateId, ProtoChunk};
use soulshale_storage::{AnvilCodec, Compression};

use super::refused_tests::{blank_world, generated_world};
use super::system::ProtoHolder;
use super::unsaveable_tests::records;
use super::{Chunks, FULL_LEVEL, TicketId};

const PLOT: ChunkPos = ChunkPos::new(0, 0);
const BESIDE: ChunkPos = ChunkPos::new(1, 0);

struct Alone(WorldInfo, bool);

/// Written by the features of [`BESIDE`] into [`PLOT`].
const ACROSS: BlockPos = BlockPos::new(15, 0, 8);
const TREE: BlockStateId = 1;
const TAKEN: BlockStateId = 0;

impl ChunkGenerator for Alone {
    fn new_chunk(&self, pos: ChunkPos) -> ProtoChunk {
        ProtoChunk::empty(pos, &self.0)
    }

    fn generate(
        &self,
        status: ChunkStatus,
        targets: &mut [ProtoChunk],
        neighbours: &mut Neighbours<'_>,
    ) {
        if status == ChunkStatus::Features
            && targets.iter().any(|target| target.pos == BESIDE)
            && let Some(plot) = neighbours.get_mut(PLOT)
        {
            plot.chunk.set_block(15, ACROSS.y, 8, TREE);
        }
    }

    fn chunks_stand_alone(&self) -> bool {
        self.1
    }
}

fn stored(store: &MemoryStore) -> Vec<ChunkPos> {
    let near = (-12..=12).flat_map(|x| (-12..=12).map(move |z| ChunkPos::new(x, z)));
    near.filter(|&pos| records(store, pos)[0]).collect()
}

fn load(chunks: &mut Chunks, pos: ChunkPos) -> TicketId {
    let ticket = chunks.add_ticket(pos, FULL_LEVEL);
    for _ in 0..100 {
        chunks.tick();
        if chunks.is_full(pos) {
            return ticket;
        }
    }
    panic!("{pos:?} does not load");
}

fn autosave(chunks: &mut Chunks) {
    chunks.start_save_round(None);
    for _ in 0..1000 {
        chunks.tick();
        chunks.autosave_step(Duration::from_millis(5));
        if !chunks.save_round_running() {
            return;
        }
    }
    panic!("the round waits");
}

#[test]
fn unfinished_chunks_that_stand_alone_are_not_saved() {
    soulshale_chunk::facts::install_vanilla(&[], &[], 1);
    for alone in [false, true] {
        let info = blank_world(&std::env::temp_dir());
        let codec = Arc::new(AnvilCodec::new(&info, Compression::Deflate));
        let store = Arc::new(MemoryStore::default());
        let generator = Arc::new(Alone(info.clone(), alone));
        let mut chunks = generated_world(info, codec, store.clone(), generator);
        let plot = load(&mut chunks, PLOT);
        let unfinished = chunks.system.as_ref().expect("the system").protos.len();
        assert!(unfinished > 8, "{unfinished}");
        assert_eq!(chunks.save_state().0 == 1, alone, "chunks to save");
        autosave(&mut chunks);
        chunks.save_all(true);
        assert!(!chunks.outstanding_writes());
        assert_eq!(stored(&store) == [PLOT], alone);

        // One of them gets finished after the save rounds passed it by.
        let beside = load(&mut chunks, BESIDE);
        autosave(&mut chunks);
        assert!(stored(&store).contains(&BESIDE));

        chunks.remove_ticket(plot);
        chunks.remove_ticket(beside);
        for _ in 0..1000 {
            chunks.tick();
        }
        assert_eq!(chunks.system.as_ref().expect("the system").protos.len(), 0);
        assert_eq!(stored(&store) == [PLOT, BESIDE], alone, "after the unload");
    }
}

/// A chunk made again beside a finished one writes nothing into it, whatever its generator said:
/// what a player took there would be back.
#[test]
fn a_chunk_made_again_leaves_the_finished_ones_alone() {
    soulshale_chunk::facts::install_vanilla(&[], &[], 1);
    let info = blank_world(&std::env::temp_dir());
    let codec = Arc::new(AnvilCodec::new(&info, Compression::Deflate));
    let store = Arc::new(MemoryStore::default());
    let generator = Arc::new(Alone(info.clone(), true));
    let mut chunks = generated_world(info, codec, store, generator);
    let plot = load(&mut chunks, PLOT);
    assert_eq!(chunks.block(ACROSS), Some(TREE), "the first time");
    chunks.set_block(ACROSS, TAKEN);
    chunks.finish_updates();
    autosave(&mut chunks);
    chunks.remove_ticket(plot);
    for _ in 0..1000 {
        // The reads above hold the chunk until then.
        chunks.purge_stale_tickets();
        chunks.tick();
    }
    assert_eq!(chunks.system.as_ref().expect("the system").protos.len(), 0);
    load(&mut chunks, BESIDE);
    load(&mut chunks, PLOT);
    assert_eq!(chunks.block(ACROSS), Some(TAKEN));
}

/// A chunk is queued once, also when it is full with its first change or already loaded full.
#[test]
fn a_finished_chunk_is_queued_once() {
    soulshale_chunk::facts::install_vanilla(&[], &[], 1);
    let info = blank_world(&std::env::temp_dir());
    let codec = Arc::new(AnvilCodec::new(&info, Compression::Deflate));
    let store = Arc::new(MemoryStore::default());
    let generator = Arc::new(Alone(info.clone(), true));
    let mut chunks = generated_world(info, codec, store, generator);
    for pos in [PLOT, BESIDE] {
        load(&mut chunks, pos);
    }
    chunks.changed.sort_unstable();
    assert_eq!(chunks.changed, [PLOT, BESIDE]);
}

/// What could hold more than generation is saved also there.
#[test]
fn a_chunk_that_was_finished_once_is_saved_while_it_is_lit_again() {
    soulshale_chunk::facts::install_vanilla(&[], &[], 1);
    let mut chunk = ProtoChunk::empty(PLOT, &blank_world(&std::env::temp_dir()));
    chunk.status = ChunkStatus::Features;
    let mut holder = ProtoHolder {
        chunk: Some(Arc::new(chunk)),
        stands_alone: true,
        ..ProtoHolder::default()
    };
    holder.saved.dirty = true;
    assert!(!holder.unsaved());
    holder.relit_from = Some(ChunkStatus::Full);
    assert!(holder.unsaved() && !holder.unsaved_generation());
    holder.relit_from = Some(ChunkStatus::Light);
    assert!(!holder.unsaved());
    let clean = holder.saved;
    holder.saved.full_stored = true;
    assert!(holder.unsaved(), "an older version's finished chunk");
    holder.saved = clean;
    holder.saved.entities_dirty = true;
    assert!(holder.unsaved(), "entities");
    holder.saved = clean;
    holder.saved.poi_dirty = true;
    assert!(holder.unsaved(), "POI");
}
