//! Entities in a chunk that cannot store them are on the disk exactly once, whatever ends the
//! server.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use soulshale_base::{ChunkPos, Vec3};
use soulshale_chunk::ProtoChunk;
use soulshale_chunk::slots::{
    ChunkCodec, ChunkStore, Completion, CompletionTarget, Decoded, DimensionId, FlatGenerator,
    MemoryStore, Priority, RecordKey, RecordMeta, StoreOp, StoreResult, Token,
};
use soulshale_world::chunks::{InlineExecutor, Visibility};

use super::Level;
use super::tests::{level_stored, tick};
use crate::block::Behaviours;
use crate::level::tiles::inline_fork;

/// Its stored entities are damaged.
const BAD: ChunkPos = ChunkPos::new(40, 0);
const DAMAGED: &[u8] = b"damaged";

/// What a world leaves behind: a record is the number of a chunk kept here.
#[derive(Default)]
struct Disk {
    store: Arc<MemoryStore>,
    kept: Mutex<Vec<ProtoChunk>>,
    repaired: AtomicBool,
}

impl Disk {
    fn keep(&self, chunk: &ProtoChunk) -> (RecordMeta, Arc<[u8]>) {
        let mut kept = self.kept.lock().expect("kept");
        kept.push(chunk.clone());
        let meta = RecordMeta {
            status: chunk.status as u8,
            ..RecordMeta::default()
        };
        (meta, Arc::from((kept.len() - 1).to_le_bytes()))
    }

    fn kept(&self, bytes: &[u8]) -> io::Result<ProtoChunk> {
        let index = bytes
            .try_into()
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        Ok(self.kept.lock().expect("kept")[usize::from_le_bytes(index)].clone())
    }
}

impl ChunkCodec for Disk {
    fn decode(&self, _: ChunkPos, _: &RecordMeta, bytes: &[u8]) -> io::Result<Decoded<ProtoChunk>> {
        let mut chunk = self.kept(bytes)?;
        chunk.entities.clear();
        Ok(Decoded::current(chunk))
    }

    fn encode(&self, chunk: &ProtoChunk) -> io::Result<(RecordMeta, Arc<[u8]>)> {
        Ok(self.keep(chunk))
    }

    fn decode_entities(
        &self,
        _: ChunkPos,
        _: &RecordMeta,
        bytes: &[u8],
    ) -> io::Result<Decoded<Vec<Arc<[u8]>>>> {
        if bytes == DAMAGED && self.repaired.load(Ordering::Relaxed) {
            return Ok(Decoded::current(Vec::new()));
        }
        Ok(Decoded::current(self.kept(bytes)?.entities))
    }

    fn encode_entities(&self, chunk: &ProtoChunk) -> io::Result<(RecordMeta, Arc<[u8]>)> {
        Ok(self.keep(chunk))
    }
}

/// A store with one damaged record, of the entities of [`BAD`].
fn disk() -> Arc<Disk> {
    let disk = Arc::new(Disk::default());
    let put = StoreOp::Put {
        key: RecordKey::entities(DimensionId::default(), BAD),
        meta: RecordMeta::default(),
        bytes: Arc::from(DAMAGED),
    };
    let (to, _done) = CompletionTarget::channel();
    disk.store.submit(Token(0), vec![put], Priority::Urgent, to);
    disk
}

fn is_damaged(disk: &Disk) -> bool {
    let (to, done) = CompletionTarget::channel();
    let get = StoreOp::Get(RecordKey::entities(DimensionId::default(), BAD));
    disk.store.submit(Token(0), vec![get], Priority::Urgent, to);
    let answer = done.recv().expect("answer");
    matches!(
        answer,
        Completion::Op { result: StoreResult::Record(_, bytes), .. } if &bytes[..] == DAMAGED
    )
}

/// A start of the server.
fn start(disk: &Arc<Disk>) -> Level {
    level_stored(
        Behaviours::vanilla(),
        |info| Arc::new(FlatGenerator::classic(info)),
        Arc::new(InlineExecutor),
        disk.store.clone(),
        disk.clone(),
    )
}

/// A joint save point between ticks.
fn save_point(level: &mut Level) {
    level.unload_hidden();
    level.save_cut(&inline_fork);
    level.chunks.begin_group(&inline_fork);
    level.chunks.finish_group();
}

/// An item, a chest minecart with an item that carries a pig.
fn things(x: f64) -> [String; 2] {
    let at = |y: f64| format!("Pos:[{x}d,{y}d,4.5d]");
    [
        format!(
            "{{id:\"minecraft:item\",{},UUID:[I;0,0,0,1],\
             Item:{{id:\"minecraft:diamond\",count:3}}}}",
            at(-60.0)
        ),
        format!(
            "{{id:\"minecraft:chest_minecart\",{},UUID:[I;0,0,0,2],\
             Items:[{{Slot:0b,id:\"minecraft:emerald\",count:5}}],\
             Passengers:[{{id:\"minecraft:pig\",{},UUID:[I;0,0,0,3]}}]}}",
            at(-60.0),
            at(-59.5)
        ),
    ]
}

fn add(level: &mut Level, x: f64) {
    for snbt in things(x) {
        assert!(level.load_entity(soulshale_nbt::snbt::parse_compound(&snbt).expect("snbt")));
    }
}

/// Teleports what [`add`] added.
fn send(level: &mut Level, x: f64) {
    for uuid in [1, 2, 3] {
        let id = level.entities.store.by_uuid(uuid).expect("there");
        let mut e = level.entities.store.get_mut(id).expect("there");
        e.set_pos(Vec3::new(x, -60.0, 4.5));
    }
}

/// How often each of them is in the world or stored in a loaded chunk that does not have its
/// entities in the world, with what it holds.
fn count(level: &Level) -> [usize; 3] {
    let mut stored = Vec::new();
    for id in level.entities.store.ids() {
        if level.entities.vehicle_of(id).is_none()
            && let Some(nbt) = level.save_with_passengers(id)
        {
            stored.push(format!("{nbt:?}"));
        }
    }
    for x in -20..60 {
        let chunk = ChunkPos::new(x, 0);
        let parked = level.parked_entities.get(&chunk);
        let waiting = (!level.chunks.entities_loaded(chunk))
            .then(|| level.chunks.stored_entities(chunk).to_vec());
        for record in parked.cloned().into_iter().chain(waiting).flatten() {
            let budget = &mut soulshale_nbt::Budget::record(record.len());
            let nbt = soulshale_nbt::read::read_network(&mut &record[..], budget);
            stored.push(format!("{:?}", nbt.expect("nbt")));
        }
    }
    let all = stored.join("\n");
    ["minecraft:diamond", "minecraft:emerald", "minecraft:pig"].map(|s| all.matches(s).count())
}

/// A save point or a stop saves what moved into an unreadable chunk; it is there once after each
/// next start and back in its chunk when that is repaired. The damaged record stays.
#[test]
fn entities_in_an_unreadable_chunk_are_saved_once() {
    for stop in [false, true] {
        let disk = disk();
        let mut level = start(&disk);
        add(&mut level, 4.5);
        save_point(&mut level);
        assert_eq!(count(&level), [1; 3]);
        send(&mut level, 644.5);
        if stop {
            level.save(true);
        } else {
            save_point(&mut level);
            // Later saves do not lose them again.
            tick(&mut level);
            save_point(&mut level);
        }
        assert_eq!(count(&level), [1; 3], "stop {stop}");
        // Killed, twice: the second start has them from the first one's save.
        for _ in 0..2 {
            drop(level);
            level = start(&disk);
            assert_eq!(count(&level), [1; 3], "stop {stop}");
            save_point(&mut level);
            assert_eq!(count(&level), [1; 3], "stop {stop}");
        }
        assert!(is_damaged(&disk));
        drop(level);
        disk.repaired.store(true, Ordering::Relaxed);
        level = start(&disk);
        level.load_chunk(BAD);
        level.load_pending_entities();
        let sections = level.entities.store.sections();
        assert_eq!(sections.in_chunk(BAD.x, BAD.z).count(), 3, "stop {stop}");
        // A save point waits for the chunk's entities.
        tick(&mut level);
        assert!(level.entities_loaded(BAD));
        save_point(&mut level);
        drop(level);
        level = start(&disk);
        level.load_chunk(BAD);
        assert_eq!(count(&level), [1; 3], "stop {stop}");
    }
}

/// They are not doubled when the chunk that stores them unloads and loads again.
#[test]
fn a_chunk_that_carries_others_entities_unloads_and_loads() {
    let disk = disk();
    let mut level = start(&disk);
    let carrier = ChunkPos::new(24, 0);
    let ticket = level.chunks.add_ticket(carrier, 31);
    let settle = |level: &mut Level| (0..5).for_each(|_| tick(level));
    settle(&mut level);
    let nearest = level.chunks.nearest_saved(BAD).expect("a full chunk");
    assert!(nearest.x >= carrier.x);
    add(&mut level, 388.5);
    send(&mut level, 644.5);
    save_point(&mut level);
    assert_eq!(count(&level), [1; 3]);
    level.chunks.remove_ticket(ticket);
    for _ in 0..200 {
        level.chunks.purge_stale_tickets();
        tick(&mut level);
    }
    assert!(!level.chunks.is_loaded_full(nearest));
    assert_eq!(count(&level), [0; 3], "stored with it");
    for _ in 0..2 {
        level.chunks.add_ticket(carrier, 31);
        settle(&mut level);
        assert_eq!(count(&level), [1; 3]);
        save_point(&mut level);
        assert_eq!(count(&level), [1; 3]);
        drop(level);
        level = start(&disk);
    }
}

/// A stop does not wait for a visible chunk to go live: what moved into it is stored with what it
/// has.
#[test]
fn a_stop_saves_entities_in_a_chunk_that_is_not_live_yet() {
    let disk = disk();
    let mut level = start(&disk);
    let waiting = ChunkPos::new(12, 0);
    level.load_chunk(waiting);
    // Live, but its stored entities wait for the next tick.
    assert!(!level.entities_loaded(waiting));
    let chicken = "{id:\"minecraft:chicken\",Pos:[196.5d,-60.0d,4.5d],UUID:[I;0,0,0,9]}";
    assert!(level.load_entity(soulshale_nbt::snbt::parse_compound(chicken).expect("snbt")));
    level.save(true);
    drop(level);

    level = start(&disk);
    level.chunks.add_ticket(waiting, 34);
    tick(&mut level);
    assert!(level.chunks.is_loaded_full(waiting));
    level.chunks.add_ticket(waiting, 33);
    level.chunks.apply_tickets_between_ticks();
    assert_ne!(level.chunks.visibility(waiting), Visibility::Hidden);
    assert!(!level.chunks.is_promoted(waiting));
    add(&mut level, 4.5);
    save_point(&mut level);
    send(&mut level, 196.5);
    level.save(true);
    assert_eq!(count(&level), [1; 3]);
    // It goes on: they come back with the chunk.
    tick(&mut level);
    level.load_pending_entities();
    let there = |level: &Level| {
        let sections = level.entities.store.sections();
        sections.in_chunk(waiting.x, waiting.z).count()
    };
    assert_eq!(there(&level), 4);
    drop(level);

    level = start(&disk);
    level.load_chunk(waiting);
    tick(&mut level);
    assert_eq!(there(&level), 4);
    assert_eq!(count(&level), [1; 3]);
}
