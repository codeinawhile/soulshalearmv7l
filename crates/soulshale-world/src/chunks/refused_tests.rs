//! A stored chunk from before 1.20 that is not upgraded inside a newer world: it is refused,
//! never generated again and never saved over its record. So is one whose terrain is damaged;
//! one whose terrain was deleted is generated and keeps its stored entities and POI.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use soulshale_base::ChunkPos;
use soulshale_chunk::ProtoChunk;
use soulshale_chunk::slots::{
    ChunkCodec, ChunkGenerator, ChunkStatus, ChunkStore, DimensionId, RecordKey, RecordMeta,
    StoreOp, StoreResult, TooOldRecord, WorldInfo,
};
use soulshale_nbt::{Compound, List, Tag};
use soulshale_storage::region::RegionFile;
use soulshale_storage::swr::SwrFile;
use soulshale_storage::{
    AnvilCodec, Compression, IoPool, KeepUnreadable, OldChunks, OwnCodec, RegionStore,
    StoreSettings, WorldFormat, blocking,
};

use super::step_tests::{Blank, NoLight};
use crate::chunks::{ChunkSettings, ChunkSlots, Chunks, FULL_LEVEL, InlineExecutor};

/// A 1.19.4 chunk (data version 3337) with `block` in it.
fn old_chunk(block: &str) -> Compound {
    let mut root = Compound::new();
    root.insert("DataVersion", 3337_i32);
    root.insert("xPos", 0_i32);
    root.insert("yPos", 0_i32);
    root.insert("zPos", 0_i32);
    root.insert("Status", "minecraft:full");
    root.insert("InhabitedTime", 1234_i64);
    let palette = List(vec![Tag::Compound(Compound::new().with("Name", block))]);
    let section = Compound::new()
        .with("Y", 0_i32)
        .with("block_states", Compound::new().with("palette", palette));
    root.insert("sections", List(vec![Tag::Compound(section)]));
    root
}

/// A damaged 1.16.5 chunk: its two block states have data of 31 bits a block, which stands for a
/// palette of a billion entries.
fn chunk_that_grows() -> Compound {
    let palette = ["minecraft:stone", "minecraft:dirt"]
        .map(|name| Tag::Compound(Compound::new().with("Name", name)));
    let section = Compound::new()
        .with("Y", 0_i8)
        .with("Palette", List(palette.to_vec()))
        .with("BlockStates", vec![0_i64; 1984]);
    let level = Compound::new()
        .with("xPos", 0_i32)
        .with("zPos", 0_i32)
        .with("Status", "full")
        .with("Sections", List(vec![Tag::Compound(section)]));
    Compound::new()
        .with("DataVersion", 2586_i32)
        .with("Level", level)
}

/// The region record of a chunk.
fn region_record(root: &Compound) -> Vec<u8> {
    let mut nbt = Vec::new();
    soulshale_nbt::write::write_named("", root, &mut nbt).expect("nbt");
    let mut record = vec![Compression::Deflate.id()];
    record.extend(Compression::Deflate.compress(&nbt).expect("deflate"));
    record
}

#[test]
fn chunks_older_than_1_20_are_never_generated_or_saved() {
    refused(
        "off",
        &old_chunk("minecraft:stone"),
        OldChunks::default(),
        "upgrade-old-worlds",
    );
}

#[test]
fn old_chunks_with_blocks_of_a_mod_are_never_generated_or_saved() {
    refused(
        "mod",
        &old_chunk("mod:ore"),
        OldChunks::upgraded([]),
        "mod:ore",
    );
}

#[test]
fn old_chunks_that_take_too_much_memory_are_never_generated_or_saved() {
    refused(
        "memory",
        &chunk_that_grows(),
        OldChunks::upgraded([]),
        "too much memory",
    );
}

fn refused(name: &str, chunk: &Compound, old_chunks: OldChunks, reason: &str) {
    soulshale_chunk::facts::install_vanilla(&[], &[], 1);
    let dir = std::env::temp_dir().join(format!("soulshale-refused-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("region")).expect("dir");
    let pos = ChunkPos::new(0, 0);
    let file = dir.join("region/r.0.0.mca");
    let record = region_record(chunk);
    let mut region = RegionFile::open(&file, true).expect("open").expect("file");
    region.write_record(pos, &record).expect("write");
    region.sync().expect("sync");
    drop(region);

    let info = blank_world(&dir);
    let codec = Arc::new(KeepUnreadable::new(
        AnvilCodec::new(&info, Compression::Deflate).with_old_chunks(old_chunks),
        dir.join("unreadable"),
    ));
    // The codec names the refused record.
    let error = codec
        .decode(pos, &RecordMeta::default(), &record)
        .expect_err("refused");
    let old = TooOldRecord::of(&error).expect("an old record");
    assert_eq!(
        Some(&Tag::Int(i32::try_from(old.data_version).expect("version"))),
        chunk.get("DataVersion")
    );
    assert!(old.reason.contains(reason), "{error}");

    let (mut chunks, io) = world_in(info, codec);
    let ticket = chunks.add_ticket(pos, FULL_LEVEL);
    let deadline = Instant::now() + Duration::from_secs(20);
    while !chunks.blocked_by_refusal(pos) {
        assert!(Instant::now() < deadline, "the old chunk was not refused");
        chunks.tick();
        std::thread::sleep(Duration::from_millis(1));
    }
    // A neighbouring ticket needs the refused chunk. An independent one must still finish.
    let neighbour = ChunkPos::new(1, 0);
    let far = ChunkPos::new(40, 0);
    let nearby_ticket = chunks.add_ticket(neighbour, FULL_LEVEL);
    let far_ticket = chunks.add_ticket(far, FULL_LEVEL);
    loop {
        chunks.prepare_tick();
        if chunks.pending_full() == 0 {
            break;
        }
        assert!(Instant::now() < deadline, "saved tickets stalled");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(chunks.blocked_by_refusal(neighbour));
    assert!(!chunks.blocked_by_refusal(far));
    assert!(chunks.is_loaded_full(far));
    assert!(!chunks.is_loaded_full(neighbour));
    chunks.remove_ticket(nearby_ticket);
    chunks.remove_ticket(far_ticket);
    for _ in 0..50 {
        chunks.tick();
    }
    // It takes no step: not generated, not full.
    let status = chunks.system.as_ref().and_then(|s| s.status(pos));
    assert_eq!(status, Some(ChunkStatus::Empty));
    assert!(!chunks.is_loaded_full(pos));

    // Even marked changed, neither a save round nor its unload writes it.
    let holder = chunks
        .system
        .as_mut()
        .and_then(|s| s.protos.get_mut(&pos))
        .expect("holder");
    holder.saved.dirty = true;
    holder.saved.entities_dirty = true;
    holder.saved.poi_dirty = true;
    chunks.changed.push(pos);
    chunks.save_all(true);
    chunks.remove_ticket(ticket);
    let deadline = Instant::now() + Duration::from_secs(20);
    while chunks
        .system
        .as_ref()
        .is_some_and(|s| s.protos.contains_key(&pos))
    {
        assert!(
            Instant::now() < deadline,
            "the refused chunk did not unload"
        );
        chunks.tick();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(!chunks.blocked_by_refusal(pos));
    chunks.save_all(true);
    drop(chunks);
    io.shutdown();

    // The chunks around it were generated and saved; its own record is the same.
    let region = RegionFile::open(&file, false).expect("open").expect("file");
    assert_eq!(region.read_record(pos).expect("record"), Some(record));
    assert!(
        !dir.join("unreadable").exists(),
        "a refused record is no unreadable one"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The stored data of `pos`: one entity, or only POI.
fn stored_only(info: &WorldInfo, codec: &dyn ChunkCodec, pos: ChunkPos, entity: bool) -> Stored {
    let mut chunk = ProtoChunk::empty(pos, info);
    let nbt = |value: &Compound| {
        let mut out = Vec::new();
        soulshale_nbt::write::write_stored_compound(value, &mut out).expect("nbt");
        Arc::<[u8]>::from(out)
    };
    if entity {
        let cow = Compound::new()
            .with("id", "minecraft:cow")
            .with("UUID", vec![1, 2, pos.x, pos.z]);
        chunk.entities = vec![nbt(&cow)];
        let (meta, record) = codec.encode_entities(&chunk).expect("entities");
        Stored("entities", pos, meta, record)
    } else {
        chunk.poi = Some(nbt(&Compound::new().with("Sections", Compound::new())));
        let (meta, record) = codec.encode_poi(&chunk).expect("poi");
        Stored("poi", pos, meta, record)
    }
}

struct Stored(&'static str, ChunkPos, RecordMeta, Arc<[u8]>);

fn write_stored(dir: &Path, format: WorldFormat, stored: &Stored) {
    let Stored(folder, pos, meta, record) = stored;
    let (x, z) = pos.region();
    std::fs::create_dir_all(dir.join(folder)).expect("dir");
    let file = dir
        .join(folder)
        .join(format!("r.{x}.{z}.{}", format.extension()));
    if format == WorldFormat::Anvil {
        let mut region = RegionFile::open(&file, true).expect("open").expect("file");
        region.write_record(*pos, record).expect("write");
        region.sync().expect("sync");
    } else {
        let mut region = SwrFile::open(&file, true).expect("open").expect("file");
        region.write_record(*pos, *meta, record).expect("write");
        region.flush(true).expect("flush");
    }
}

/// Loads `positions` until each is full or refused; which are full, with their entities.
fn load(
    info: &WorldInfo,
    codec: &Arc<dyn ChunkCodec>,
    format: WorldFormat,
    positions: &[ChunkPos],
) -> Vec<Option<Vec<Arc<[u8]>>>> {
    let (store, io) = store_of(info, format);
    let found = load_from(info, codec, store, positions);
    io.shutdown();
    found
}

fn load_from(
    info: &WorldInfo,
    codec: &Arc<dyn ChunkCodec>,
    store: Arc<dyn ChunkStore>,
    positions: &[ChunkPos],
) -> Vec<Option<Vec<Arc<[u8]>>>> {
    let mut chunks = world_on(info.clone(), Arc::clone(codec), store);
    for &pos in positions {
        chunks.add_ticket(pos, FULL_LEVEL);
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    while !positions
        .iter()
        .all(|&pos| chunks.is_loaded_full(pos) || chunks.blocked_by_refusal(pos))
    {
        assert!(Instant::now() < deadline, "neither generated nor refused");
        chunks.tick();
        std::thread::sleep(Duration::from_millis(1));
    }
    let found = positions
        .iter()
        .map(|&pos| {
            chunks
                .is_loaded_full(pos)
                .then(|| chunks.stored_entities(pos).to_vec())
        })
        .collect();
    chunks.save_all(true);
    found
}

/// Terrain that was deleted is generated again and keeps the stored entities, once, also after
/// it was saved. Vanilla writes POI of chunks at the edge of its generation whose terrain it
/// never saves: those are generated too.
#[test]
fn chunks_without_terrain_are_generated_and_keep_their_entities() {
    soulshale_chunk::facts::install_vanilla(&[], &[], 1);
    for format in [WorldFormat::Anvil, WorldFormat::Soulshale] {
        let (dir, info, codec) = format_world("absent", format);
        // Two regions, and a neighbour in the first that has terrain.
        let (cow, other, only_poi) = (
            ChunkPos::new(0, 0),
            ChunkPos::new(40, 0),
            ChunkPos::new(20, 0),
        );
        let all = [cow, other, only_poi];
        let stored = all.map(|pos| stored_only(&info, &*codec, pos, pos != only_poi));
        for stored in &stored {
            write_stored(&dir, format, stored);
        }
        // Never had a region folder, then with it, then with one of its files deleted, then
        // without the folder.
        let first = load(&info, &codec, format, &all);
        assert!(first.iter().all(Option::is_some), "{format:?}: {first:?}");
        assert_eq!(
            [0, 1, 2].map(|i| first[i].as_ref().unwrap().len()),
            [1, 1, 0]
        );
        assert_eq!(load(&info, &codec, format, &all), first, "{format:?}");
        let file = |x: i32| dir.join(format!("region/r.{x}.0.{}", format.extension()));
        let kept = std::fs::read(file(1)).expect("other region");
        std::fs::remove_file(file(0)).expect("delete");
        assert_eq!(
            load(&info, &codec, format, &[cow, only_poi]),
            [first[0].clone(), first[2].clone()]
        );
        assert!(file(0).exists());
        assert_eq!(std::fs::read(file(1)).expect("other region"), kept);
        std::fs::remove_dir_all(dir.join("region")).expect("delete");
        assert_eq!(load(&info, &codec, format, &all), first, "{format:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Damages the bytes of a region file.
type Damage = fn(&mut Vec<u8>);

/// What a deletion leaves in an Anvil file: an entry without data that still has a save time,
/// as Vanilla and this server write it, or an empty file. The chunk is generated again.
#[test]
fn chunks_with_a_cleared_entry_or_an_empty_file_are_generated() {
    type Delete = fn(&mut Vec<u8>);
    soulshale_chunk::facts::install_vanilla(&[], &[], 1);
    let cases: [(&str, Delete); 3] = [
        ("one entry", |file| file[..4].fill(0)),
        ("every entry", |file| file[..4096].fill(0)),
        ("empty file", Vec::clear),
    ];
    let format = WorldFormat::Anvil;
    for (name, delete) in cases {
        let (dir, info, codec) = format_world("cleared", format);
        let cow = ChunkPos::new(0, 0);
        write_stored(&dir, format, &stored_only(&info, &*codec, cow, true));
        let first = load(&info, &codec, format, &[cow]);
        assert_eq!(first[0].as_ref().expect("generated").len(), 1);
        let path = dir.join("region/r.0.0.mca");
        let mut bytes = std::fs::read(&path).expect("terrain");
        assert_ne!(bytes[4096..4100], [0; 4], "a stored chunk has a save time");
        delete(&mut bytes);
        std::fs::write(&path, &bytes).expect("delete");
        for _ in 0..2 {
            assert_eq!(load(&info, &codec, format, &[cow]), first, "{name}");
        }
        let mut region = RegionFile::open(&path, false).expect("open").expect("file");
        assert!(region.read(cow).expect("read").is_some(), "{name}");
        drop(region);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Chunks a trim removed from a running world (`/trim`, a plugin's call) are generated again,
/// also when entities are stored for them afterwards: those are there once.
#[test]
fn trimmed_chunks_are_generated_with_the_entities_stored_since() {
    use soulshale_storage::trim::{Offline, Target, WatchedStore, run, trash::RunDir};
    soulshale_chunk::facts::install_vanilla(&[], &[], 1);
    for format in [WorldFormat::Anvil, WorldFormat::Soulshale] {
        let (dir, info, codec) = format_world("trimmed", format);
        let (cow, far) = (ChunkPos::new(0, 0), ChunkPos::new(0, 20));
        let stored = stored_only(&info, &*codec, cow, true);
        write_stored(&dir, format, &stored);
        let io = IoPool::new(1).expect("io pool");
        // Synced writes: the file on disk has the chunk until the next commit.
        let store = RegionStore::new(dir.clone(), format, StoreSettings::default(), io.clone());
        let (store, watch) = WatchedStore::wrap(Arc::new(store));
        let first = load_from(&info, &codec, Arc::clone(&store), &[cow, far]);
        assert_eq!(first[0].as_ref().expect("generated").len(), 1);

        let target = Target {
            store: Arc::clone(&store),
            watch,
            codec: Arc::clone(&codec),
            dimension: DimensionId(0),
            name: info.dimension.clone(),
            dir: dir.clone(),
        };
        let undo = RunDir::create(&dir.join("trash"), &info.dimension).expect("undo store");
        let trimmed = run::remove_chosen(&target, ((0, 0), &[cow]), &undo, &Offline)
            .expect("trim")
            .expect("world");
        assert_eq!(trimmed.kept, [None], "{format:?}");
        let empty = load_from(&info, &codec, Arc::clone(&store), &[cow]);
        assert_eq!(empty, [Some(Vec::new())], "{format:?}");

        // Again, now with entities stored and neither change committed.
        let Stored(_, pos, meta, bytes) = stored;
        let ops = vec![
            StoreOp::Delete(RecordKey::chunk(DimensionId(0), pos)),
            StoreOp::Put {
                key: RecordKey::entities(DimensionId(0), pos),
                meta,
                bytes,
            },
        ];
        for result in blocking::run(&*store, ops) {
            assert!(matches!(result, StoreResult::Done), "{result:?}");
        }
        for _ in 0..2 {
            let again = load_from(&info, &codec, Arc::clone(&store), &[cow, far]);
            assert_eq!(again, first, "{format:?}");
        }
        drop((target, store));
        io.shutdown();
        assert_eq!(load(&info, &codec, format, &[cow, far]), first);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// A region file that is there but damaged keeps its chunks refused, also after a restart, and
/// neither it nor the entities change.
#[test]
fn chunks_with_damaged_terrain_are_refused_and_keep_their_files() {
    soulshale_chunk::facts::install_vanilla(&[], &[], 1);
    let anvil: [(&str, Damage); 3] = [
        ("cut header", |file| file.truncate(5000)),
        ("lost header", |file| file[..8192].fill(0)),
        ("damaged record", |file| file[8192..].fill(0xFF)),
    ];
    let own: [(&str, Damage); 3] = [
        ("empty", Vec::clear),
        ("cut header", |file| file.truncate(5000)),
        ("lost index", |file| file[4096..8192].fill(0)),
    ];
    let cases = anvil
        .map(|case| (WorldFormat::Anvil, case))
        .into_iter()
        .chain(own.map(|case| (WorldFormat::Soulshale, case)));
    for (format, (name, damage)) in cases {
        let (dir, info, codec) = format_world("damaged", format);
        let (cow, far) = (ChunkPos::new(0, 0), ChunkPos::new(0, 20));
        write_stored(&dir, format, &stored_only(&info, &*codec, cow, true));
        assert!(
            load(&info, &codec, format, &[cow, far])
                .iter()
                .all(Option::is_some)
        );
        let path = |folder: &str| dir.join(format!("{folder}/r.0.0.{}", format.extension()));
        let mut bytes = std::fs::read(path("region")).expect("terrain");
        damage(&mut bytes);
        std::fs::write(path("region"), &bytes).expect("damage");
        let entities = std::fs::read(path("entities")).expect("entities");
        for _ in 0..2 {
            assert_eq!(
                load(&info, &codec, format, &[cow]),
                [None],
                "{format:?}: {name}"
            );
            // Chunks around the refused one may be saved where only its own record is lost.
            if name != "damaged record" {
                assert_eq!(
                    std::fs::read(path("region")).expect("terrain"),
                    bytes,
                    "{name}"
                );
            }
            assert_eq!(
                std::fs::read(path("entities")).expect("entities"),
                entities,
                "{name}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Signs of lost terrain outside the region file: its external file, a file of the other
/// format, a link that points to nothing.
#[test]
fn leftovers_of_terrain_keep_a_chunk_refused() {
    soulshale_chunk::facts::install_vanilla(&[], &[], 1);
    let format = WorldFormat::Anvil;
    let cow = ChunkPos::new(0, 0);
    for left in ["c.0.0.mcc", "r.0.0.swr", ""] {
        let (dir, info, codec) = format_world("leftover", format);
        write_stored(&dir, format, &stored_only(&info, &*codec, cow, true));
        if left.is_empty() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(dir.join("gone"), dir.join("region")).expect("link");
            #[cfg(not(unix))]
            continue;
        } else {
            std::fs::create_dir_all(dir.join("region")).expect("dir");
            std::fs::write(dir.join("region").join(left), b"x").expect("leftover");
        }
        assert_eq!(load(&info, &codec, format, &[cow]), [None], "{left}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

fn format_world(name: &str, format: WorldFormat) -> (PathBuf, WorldInfo, Arc<dyn ChunkCodec>) {
    let dir = std::env::temp_dir().join(format!(
        "soulshale-{name}-{}-{}",
        std::process::id(),
        format.name()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let info = blank_world(&dir);
    let codec: Arc<dyn ChunkCodec> = match format {
        WorldFormat::Anvil => Arc::new(AnvilCodec::new(&info, Compression::Deflate)),
        WorldFormat::Soulshale => Arc::new(OwnCodec::new(&info, 3)),
    };
    (dir, info, codec)
}

pub(super) fn blank_world(dir: &Path) -> WorldInfo {
    WorldInfo {
        dimension: "minecraft:overworld".to_owned(),
        dir: dir.to_owned(),
        min_y: 0,
        height: 16,
        seed: 0,
        has_sky_light: true,
        biomes: Arc::from(["minecraft:plains".to_owned()]),
        default_biome: 0,
        air: 0,
    }
}

fn world_in(info: WorldInfo, codec: Arc<dyn ChunkCodec>) -> (Chunks, IoPool) {
    let (store, io) = store_of(&info, WorldFormat::Anvil);
    (world_on(info, codec, store), io)
}

fn store_of(info: &WorldInfo, format: WorldFormat) -> (Arc<dyn ChunkStore>, IoPool) {
    let io = IoPool::new(1).expect("io pool");
    let store = RegionStore::new(
        info.dir.clone(),
        format,
        StoreSettings {
            sync: false,
            ..StoreSettings::default()
        },
        io.clone(),
    );
    (Arc::new(store), io)
}

pub(super) fn world_on(
    info: WorldInfo,
    codec: Arc<dyn ChunkCodec>,
    store: Arc<dyn ChunkStore>,
) -> Chunks {
    let generator = Arc::new(Blank(info.clone()));
    generated_world(info, codec, store, generator)
}

pub(super) fn generated_world(
    info: WorldInfo,
    codec: Arc<dyn ChunkCodec>,
    store: Arc<dyn ChunkStore>,
    generator: Arc<dyn ChunkGenerator>,
) -> Chunks {
    let slots = ChunkSlots {
        store,
        codec,
        generator,
        light: Arc::new(NoLight),
        executor: Arc::new(InlineExecutor),
    };
    Chunks::new(info, ChunkSettings::default(), slots)
}
