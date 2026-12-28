//! Chunks that are not to be saved ([`Chunks::set_persistent`]): no save takes them or waits for
//! them, and only a chunk the store never had can become one. And those saved only from their first
//! change on ([`Chunks::save_from_first_change`]).

use std::sync::Arc;
use std::time::Duration;

use soulshale_base::{BlockPos, ChunkPos};
use soulshale_chunk::ProtoChunk;
use soulshale_chunk::slots::{
    ChunkCodec, ChunkStatus, ChunkStore, CompletionTarget, DimensionId, MemoryStore, Priority,
    RecordKey, Retrogen, StoreOp, StoreResult, Token,
};
use soulshale_nbt::{Compound, Tag};
use soulshale_storage::{AnvilCodec, Compression};

use super::refused_tests::{blank_world, world_on};
use super::step_tests::world;
use super::{Chunks, FULL_LEVEL, Snapshot, TicketId};

const PLOT: ChunkPos = ChunkPos::new(0, 0);
/// Far enough away to keep no chunk around [`PLOT`] loaded.
const ROAD: ChunkPos = ChunkPos::new(40, 0);
/// A block a player sets.
const DIRT: u16 = 10;

fn stored_world() -> (Chunks, Arc<MemoryStore>) {
    soulshale_chunk::facts::install_vanilla(&[], &[], 1);
    let info = blank_world(&std::env::temp_dir());
    let codec = Arc::new(AnvilCodec::new(&info, Compression::Deflate));
    let store = Arc::new(MemoryStore::default());
    (world_on(info, codec, store.clone()), store)
}

/// Whether the store has the chunk, entity and POI record of `pos`.
pub(super) fn records(store: &MemoryStore, pos: ChunkPos) -> [bool; 3] {
    let (target, results) = CompletionTarget::channel();
    let world = DimensionId::default();
    let keys = [
        RecordKey::chunk(world, pos),
        RecordKey::entities(world, pos),
        RecordKey::poi(world, pos),
    ];
    let ops = keys.map(StoreOp::Get).to_vec();
    store.submit(Token(0), ops, Priority::Background, target);
    let mut found = results.try_iter().map(|completion| {
        let soulshale_chunk::slots::Completion::Op { result, .. } = completion else {
            panic!("no commit was asked for");
        };
        matches!(result, StoreResult::Record(..))
    });
    std::array::from_fn(|_| found.next().expect("an answer per record"))
}

pub(super) fn load(chunks: &mut Chunks, pos: ChunkPos) -> TicketId {
    let ticket = chunks.add_ticket(pos, FULL_LEVEL);
    for _ in 0..100 {
        chunks.tick();
        if chunks.is_full(pos) {
            return ticket;
        }
    }
    panic!("{pos:?} does not load");
}

pub(super) fn unload(chunks: &mut Chunks, pos: ChunkPos, ticket: TicketId) {
    chunks.remove_ticket(ticket);
    for _ in 0..1000 {
        // A read of its blocks keeps it for two ticks of the game.
        chunks.purge_stale_tickets();
        chunks.tick();
        chunks.request_unload(pos, true);
        if !chunks.is_loaded_full(pos) {
            return;
        }
    }
    panic!("{pos:?} does not unload");
}

/// A block, an entity and POI, as the game writes them into the chunk.
pub(super) fn furnish(chunks: &mut Chunks, pos: ChunkPos) {
    let nbt = |value: &Compound| {
        let mut out = Vec::new();
        soulshale_nbt::write::write_stored_compound(value, &mut out).expect("nbt");
        Arc::<[u8]>::from(out)
    };
    let cow = Compound::new()
        .with("id", "minecraft:cow")
        .with("UUID", Tag::IntArray(vec![1, 2, pos.x, pos.z]));
    let poi = Compound::new().with("Sections", Compound::new());
    chunks.set_block(BlockPos::new(pos.x << 4, 3, pos.z << 4), DIRT);
    chunks.set_stored_entities(pos, vec![nbt(&cow)]);
    chunks.set_stored_poi(pos, Some(nbt(&poi)));
}

/// [`furnish`] as if the generator had done it.
fn generate_furnished(chunks: &mut Chunks, pos: ChunkPos) {
    furnish(chunks, pos);
    let holder = chunks.holders.map_mut().get_mut(&pos).expect("loaded");
    holder.as_generated = true;
}

fn block(chunks: &Chunks, pos: ChunkPos) -> Option<u16> {
    chunks.block(BlockPos::new(pos.x << 4, 3, pos.z << 4))
}

/// Runs a save round to its end.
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
fn no_save_takes_a_chunk_that_is_not_to_be_saved() {
    let (mut chunks, store) = stored_world();
    let plot = load(&mut chunks, PLOT);
    let _road = load(&mut chunks, ROAD);
    assert_eq!(chunks.set_persistent(PLOT, false), Some(true));
    assert_eq!(chunks.set_persistent(PLOT, false), Some(true), "again");
    assert_eq!(chunks.set_persistent(ChunkPos::new(50, 0), false), None);
    // The server's status does not count it, though its generation queued it for the next round.
    assert!(chunks.changed.contains(&PLOT));
    let others = chunks.changed.iter().filter(|&&pos| pos != PLOT).count();
    assert_eq!(chunks.save_state().0, others);
    furnish(&mut chunks, PLOT);
    furnish(&mut chunks, ROAD);

    autosave(&mut chunks);
    assert_eq!(records(&store, ROAD), [true; 3]);
    // No later change queues it: it is unsaved nowhere and no round visits it.
    chunks.set_block(BlockPos::new(1, 3, 1), DIRT);
    chunks.mark_dirty(PLOT);
    assert!(chunks.modify_chunk(PLOT, |_| ()).is_some());
    assert!(!chunks.changed.contains(&PLOT));
    // `save-all flush`, a world's unload and the stop, then a joint save point in both forms.
    chunks.save_all(true);
    chunks.capture_group();
    chunks.begin_group(&|n, job| (0..n).for_each(job));
    chunks.finish_group();
    chunks.wait_for_commit();
    chunks.settle_saves(true);
    assert!(!chunks.outstanding_writes());
    assert!(chunks.left_out().is_empty());
    assert_eq!(block(&chunks, PLOT), Some(DIRT));
    unload(&mut chunks, PLOT, plot);
    chunks.save_all(true);
    assert_eq!(records(&store, PLOT), [false; 3]);

    // It is made again, and the mark ended with its unload.
    let plot = load(&mut chunks, PLOT);
    assert_eq!(block(&chunks, PLOT), Some(0));
    assert_eq!(chunks.stored_entities(PLOT).len(), 0);
    unload(&mut chunks, PLOT, plot);
    assert_eq!(records(&store, PLOT), [true, false, false]);
}

#[test]
fn a_chunk_saved_again_has_everything_in_it() {
    let (mut chunks, store) = stored_world();
    let plot = load(&mut chunks, PLOT);
    assert_eq!(chunks.set_persistent(PLOT, false), Some(true));
    furnish(&mut chunks, PLOT);
    chunks.save_all(true);
    assert_eq!(records(&store, PLOT), [false; 3]);
    assert!(!chunks.changed.contains(&PLOT));
    assert_eq!(chunks.set_persistent(PLOT, true), Some(true));
    assert!(chunks.changed.contains(&PLOT));
    autosave(&mut chunks);
    assert_eq!(records(&store, PLOT), [true; 3]);

    // The store has it: it cannot be left out any more, also after it loaded again.
    assert_eq!(chunks.set_persistent(PLOT, false), Some(false));
    unload(&mut chunks, PLOT, plot);
    let _plot = load(&mut chunks, PLOT);
    assert_eq!(block(&chunks, PLOT), Some(DIRT));
    assert_eq!(chunks.set_persistent(PLOT, false), Some(false));
    // Refused, it is saved as before.
    chunks.set_block(BlockPos::new(1, 3, 1), DIRT);
    assert!(chunks.changed.contains(&PLOT));
}

/// A chunk of a version whose world ended at Y 0 is stored below full until the steps below it ran:
/// it has what players left in it.
#[test]
fn a_finished_chunk_of_an_older_version_is_refused() {
    let (mut chunks, store) = stored_world();
    let info = blank_world(&std::env::temp_dir());
    let mut old = ProtoChunk::empty(PLOT, &info);
    old.status = ChunkStatus::Empty;
    old.retrogen = Some(Arc::new(Retrogen {
        target: ChunkStatus::Full,
        missing_bedrock: [0; 16],
    }));
    let retrogen = Compound::new()
        .with("target_status", "minecraft:full")
        .with("has_below_zero_retrogen", true);
    let mut extra = Vec::new();
    let tags = Compound::new().with("retrogen", retrogen);
    soulshale_nbt::write::write_stored_compound(&tags, &mut extra).expect("nbt");
    old.extra = Some(extra.into());
    let (meta, bytes) = AnvilCodec::new(&info, Compression::Deflate)
        .encode(&old)
        .expect("record");
    let key = RecordKey::chunk(DimensionId::default(), PLOT);
    let (target, _results) = CompletionTarget::channel();
    let put = vec![StoreOp::Put { key, meta, bytes }];
    store.submit(Token(0), put, Priority::Background, target);

    let _plot = load(&mut chunks, PLOT);
    assert_eq!(chunks.set_persistent(PLOT, false), Some(false));
}

/// The last call before its unload wins.
#[test]
fn a_chunk_marked_right_before_its_unload_is_not_written() {
    let (mut chunks, store) = stored_world();
    for (last, written) in [(false, [false; 3]), (true, [true; 3])] {
        let plot = load(&mut chunks, PLOT);
        furnish(&mut chunks, PLOT);
        assert_eq!(chunks.set_persistent(PLOT, !last), Some(true));
        assert_eq!(chunks.set_persistent(PLOT, last), Some(true));
        unload(&mut chunks, PLOT, plot);
        assert_eq!(records(&store, PLOT), written, "{last}");
    }
}

/// The store does not have the chunk yet, but it will: a save of it is still being encoded.
#[test]
fn a_chunk_whose_first_save_is_under_way_is_refused() {
    let (mut chunks, pool) = world();
    let run = |chunks: &mut Chunks, full: bool| {
        for _ in 0..20_000 {
            pool.run(usize::MAX);
            chunks.tick();
            if chunks.is_full(PLOT) == full {
                return;
            }
        }
        panic!("the chunk does not get there");
    };
    let ticket = chunks.add_ticket(PLOT, FULL_LEVEL);
    run(&mut chunks, true);
    chunks.start_save_round(None);
    chunks.autosave_step(Duration::from_secs(1));
    assert!(chunks.save.encoding(PLOT).is_some());
    assert_eq!(chunks.set_persistent(PLOT, false), Some(false));

    // Its unload, and a load that takes the version being saved. No job runs meanwhile.
    chunks.remove_ticket(ticket);
    chunks.mark_dirty(PLOT);
    chunks.tick();
    chunks.request_unload(PLOT, true);
    for _ in 0..3 {
        chunks.tick();
    }
    assert!(!chunks.is_loaded_full(PLOT));
    assert!(chunks.save.encoding(PLOT).is_some());
    chunks.add_ticket(PLOT, FULL_LEVEL);
    chunks.tick();
    assert!(chunks.is_loaded_full(PLOT));
    assert_eq!(chunks.set_persistent(PLOT, false), Some(false));
}

/// An unfinished chunk's save that fails after the chunk was finished and marked is no chunk that
/// saves leave out: nothing would ever clear it.
#[test]
fn a_failed_save_from_before_the_mark_is_forgotten() {
    let (mut chunks, _) = stored_world();
    for pos in [PLOT, ROAD] {
        load(&mut chunks, pos);
    }
    assert_eq!(chunks.set_persistent(PLOT, false), Some(true));
    let both = |chunks: &Chunks| {
        let mut errors = Vec::new();
        let mut failed = Vec::new();
        for pos in [PLOT, ROAD] {
            errors.push((pos, std::io::Error::other("broken on purpose")));
            failed.push(Snapshot {
                chunk: Arc::clone(chunks.chunk(pos).expect("loaded")),
                blocks: true,
                entities: false,
                poi: false,
                moment: 0,
            });
        }
        chunks.drop_unsaveable(&mut errors, &mut failed);
        (errors, failed)
    };
    let (errors, failed) = both(&chunks);
    assert_eq!(errors.iter().map(|e| e.0).collect::<Vec<_>>(), [ROAD]);
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].chunk.pos, ROAD);
    assert_eq!(chunks.save_from_first_change(PLOT), Some(true));
    assert_eq!(both(&chunks).1.len(), 1, "not changed yet");
    chunks.mark_dirty(PLOT);
    assert_eq!(both(&chunks).1.len(), 2, "saved from now on");
}

/// Every way a server saves, without an unload.
fn save_in_every_way(chunks: &mut Chunks) {
    autosave(chunks);
    chunks.save_all(true);
    chunks.capture_group();
    chunks.begin_group(&|n, job| (0..n).for_each(job));
    chunks.finish_group();
    chunks.wait_for_commit();
}

#[test]
fn a_chunk_without_a_change_is_not_saved() {
    let (mut chunks, store) = stored_world();
    let plot = load(&mut chunks, PLOT);
    // Its light and post-processing before the call are no change either.
    generate_furnished(&mut chunks, PLOT);
    super::system::LivePort::touch_light(&mut chunks, PLOT);
    chunks.take_post_processing_of(PLOT);
    assert_eq!(chunks.save_from_first_change(PLOT), Some(true));
    assert_eq!(chunks.save_from_first_change(PLOT), Some(true), "again");
    assert_eq!(chunks.save_from_first_change(ROAD), None);
    super::system::LivePort::touch_light(&mut chunks, PLOT);
    chunks.take_post_processing_of(PLOT);
    save_in_every_way(&mut chunks);
    assert!(!chunks.outstanding_writes());
    assert_eq!(records(&store, PLOT), [false; 3]);
    unload(&mut chunks, PLOT, plot);
    chunks.save_all(true);
    assert_eq!(records(&store, PLOT), [false; 3]);

    // The other calls end it.
    let plot = load(&mut chunks, PLOT);
    generate_furnished(&mut chunks, PLOT);
    for persistent in [false, true] {
        assert_eq!(chunks.save_from_first_change(PLOT), Some(true));
        assert_eq!(chunks.set_persistent(PLOT, persistent), Some(true));
        autosave(&mut chunks);
        assert_eq!(records(&store, PLOT), [persistent; 3]);
    }
    assert_eq!(chunks.save_from_first_change(PLOT), Some(false), "saved");
    unload(&mut chunks, PLOT, plot);
}

/// Asked for later than in the tick that generated the chunk, what happened since would be lost.
#[test]
fn only_a_chunk_generated_now_can_wait_for_a_change() {
    let (mut chunks, store) = stored_world();
    let plot = load(&mut chunks, PLOT);
    chunks.tick();
    chunks.set_block(BlockPos::new(1, 3, 1), DIRT);
    assert_eq!(chunks.save_from_first_change(PLOT), Some(false));
    unload(&mut chunks, PLOT, plot);
    chunks.save_all(true);
    assert!(records(&store, PLOT)[0]);
}

/// What changed since the generation is saved, also from before the call in the same tick and while
/// the chunk was not to be saved.
#[test]
fn a_change_before_the_call_is_not_forgotten() {
    for unsaveable in [false, true] {
        let (mut chunks, store) = stored_world();
        let plot = load(&mut chunks, PLOT);
        if unsaveable {
            assert_eq!(chunks.set_persistent(PLOT, false), Some(true));
        }
        chunks.set_block(BlockPos::new(1, 3, 1), DIRT);
        assert_eq!(chunks.save_from_first_change(PLOT), Some(false));
        if unsaveable {
            assert_eq!(chunks.set_persistent(PLOT, true), Some(true));
        }
        unload(&mut chunks, PLOT, plot);
        chunks.save_all(true);
        assert!(records(&store, PLOT)[0]);
    }
}

/// Whatever changes first: the next save has all of the chunk, and it stays saved.
#[test]
fn the_first_change_saves_the_whole_chunk() {
    type Change = fn(&mut Chunks);
    let changes: [(&str, Change); 4] = [
        ("a block", |chunks| {
            chunks.set_block(BlockPos::new(1, 3, 1), DIRT);
        }),
        ("entities", |chunks| {
            let one = chunks.stored_entities(PLOT)[0].clone();
            chunks.set_stored_entities(PLOT, vec![one.clone(), one]);
        }),
        ("POI", |chunks| chunks.set_stored_poi(PLOT, None)),
        ("a scheduled tick", |chunks| chunks.mark_dirty(PLOT)),
    ];
    for (name, change) in changes {
        for at_unload in [false, true] {
            let (mut chunks, store) = stored_world();
            let plot = load(&mut chunks, PLOT);
            generate_furnished(&mut chunks, PLOT);
            assert_eq!(chunks.save_from_first_change(PLOT), Some(true));
            save_in_every_way(&mut chunks);
            assert_eq!(records(&store, PLOT), [false; 3], "{name}");
            change(&mut chunks);
            assert!(chunks.changed.contains(&PLOT), "{name}");
            assert_eq!(chunks.save_from_first_change(PLOT), Some(false), "{name}");
            if at_unload {
                unload(&mut chunks, PLOT, plot);
            } else {
                autosave(&mut chunks);
            }
            let poi = name != "POI";
            assert_eq!(records(&store, PLOT), [true, true, poi], "{name}");
        }
    }
}
