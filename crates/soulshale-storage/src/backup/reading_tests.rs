//! Chunks read out of a backup are those of the export, and a backup in use stays.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use soulshale_base::ChunkPos;
use soulshale_chunk::slots::WorldInfo;
use soulshale_data::version::DATA_VERSION;
use soulshale_nbt::{Compound, List, Tag};
use soulshale_platform::fs;

use super::*;
use crate::chunk_nbt::tests::{codec, golden};
use crate::compression::{zstd_compress, zstd_decompress};
use crate::format::{ConvertSettings, convert_world, export_world, marker_path};
use crate::region::RegionFile;
use crate::swr::SwrFile;
use crate::upgrade::{id_table_path, tests::older_table};
use crate::{Compression, OldChunks, WorldFormat};

const LEVEL: &str = "world";

fn temp(name: &str) -> PathBuf {
    let root =
        std::env::temp_dir().join(format!("soulshale-reading-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

fn region_file(dimension: &Path, kind: &str, pos: ChunkPos) -> PathBuf {
    let (x, z) = pos.region();
    dimension.join(kind).join(format!("r.{x}.{z}.mca"))
}

fn write(dimension: &Path, kind: &str, pos: ChunkPos, compression: Compression, nbt: &[u8]) {
    let path = region_file(dimension, kind, pos);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut file = RegionFile::open(&path, true).unwrap().unwrap();
    file.write(pos, compression, &compression.compress(nbt).unwrap())
        .unwrap();
}

/// The NBT a region file of an export holds.
fn exported(dimension: &Path, kind: &str, pos: ChunkPos) -> Vec<u8> {
    let mut file = RegionFile::open(&region_file(dimension, kind, pos), false)
        .unwrap()
        .unwrap();
    let (compression, data) = file.read(pos).unwrap().unwrap();
    compression.decompress(&data).unwrap()
}

fn entities(pos: ChunkPos) -> Vec<u8> {
    let mut pig = Compound::new();
    pig.insert("id", Tag::String("minecraft:pig".into()));
    pig.insert("Health", Tag::Float(7.5));
    let mut root = Compound::new();
    root.insert("DataVersion", DATA_VERSION);
    root.insert("Position", Tag::IntArray(vec![pos.x, pos.z]));
    root.insert("Entities", List(vec![Tag::Compound(pig)]));
    let mut nbt = Vec::new();
    soulshale_nbt::write::write_named("", &root, &mut nbt).unwrap();
    nbt
}

/// An Anvil world with Vanilla's golden chunks and an entity in each.
fn anvil_world(server: &Path) -> (WorldInfo, Vec<ChunkPos>) {
    let chunks = golden();
    let mut info = codec(&chunks).info().clone();
    info.dimension = "minecraft:overworld".to_owned();
    info.dir = server.join(LEVEL).join("dimensions/minecraft/overworld");
    for (pos, bytes, _) in &chunks {
        write(&info.dir, "region", *pos, Compression::Deflate, bytes);
        write(
            &info.dir,
            "entities",
            *pos,
            Compression::Deflate,
            &entities(*pos),
        );
    }
    fs::write(server.join(LEVEL).join("level.dat"), b"level").unwrap();
    (info, chunks.iter().map(|(pos, ..)| *pos).collect())
}

fn converting() -> ConvertSettings {
    ConvertSettings {
        threads: 2,
        anvil_compression: Compression::Deflate,
        level: 3,
        backup: None,
        light: None,
        old_chunks: OldChunks::default(),
    }
}

fn settings(server: &Path, format: Format) -> BackupSettings {
    BackupSettings {
        directory: server.join("backups"),
        keep: 1,
        compression_level: 1,
        format,
    }
}

fn back_up(server: &Path, format: Format, readers: &Readers) -> PathBuf {
    let sources = [server.join(LEVEL)];
    create_backup(
        LEVEL,
        None,
        server,
        &sources,
        &settings(server, format),
        readers,
    )
    .unwrap()
}

fn world_of(backup: &OpenBackup, info: &WorldInfo) -> Option<StoredWorld> {
    let folders = [
        PathBuf::from("elsewhere"),
        Path::new(LEVEL).join("dimensions/minecraft/overworld"),
    ];
    backup
        .world(info, &folders, Path::new(LEVEL), OldChunks::default())
        .unwrap()
}

/// Marks the own-format world in `level` as one of `version`, with a made-up id table.
fn set_version(level: &Path, version: i32) {
    let table = zstd_compress(older_table(10, false).as_bytes(), 3).unwrap();
    fs::write(id_table_path(level, version), table).unwrap();
    let marker = format!("format = \"swr\"\nversion = 1\ndata-version = {version}\n");
    fs::write(marker_path(level), marker).unwrap();
}

/// Files in the backup folder besides the backups and their objects.
fn left_over(server: &Path) -> Vec<String> {
    fs::read_dir(server.join("backups"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| archive_parts(n, LEVEL).is_none() && n != OBJECTS)
        .collect()
}

/// Both backup formats of both world formats give the chunks and the entities of the export.
#[test]
fn chunks_and_entities_are_those_of_the_export() {
    let server = temp("export");
    let (info, chunks) = anvil_world(&server);
    let readers = Arc::new(Readers::default());
    let level = server.join(LEVEL);
    // A world in the own format, exported, is what every backup has to give.
    let own = temp("export-own");
    let infos = std::slice::from_ref(&info);
    export_world(
        &server,
        std::slice::from_ref(&level),
        infos,
        &own,
        WorldFormat::Soulshale,
        &converting(),
    )
    .unwrap();
    let mut own_info = info.clone();
    own_info.dir = own.join(LEVEL).join("dimensions/minecraft/overworld");
    let export = temp("export-anvil");
    export_world(
        &own,
        &[own.join(LEVEL)],
        std::slice::from_ref(&own_info),
        &export,
        WorldFormat::Anvil,
        &converting(),
    )
    .unwrap();
    let export_dir = export.join(LEVEL).join("dimensions/minecraft/overworld");

    for (server, info) in [(&server, &info), (&own, &own_info)] {
        for format in [Format::Incremental, Format::Zip] {
            let path = back_up(server, format, &readers);
            let backup = OpenBackup::open(&path, &readers).unwrap();
            let world = world_of(&backup, info).unwrap();
            for &pos in &chunks {
                let chunk = backup.chunk_nbt(&world, pos).unwrap().unwrap();
                assert!(
                    chunk == exported(&export_dir, "region", pos),
                    "{pos:?} of {}",
                    path.display()
                );
                let entities = backup.entities_nbt(&world, pos).unwrap().unwrap();
                assert_eq!(entities, exported(&export_dir, "entities", pos), "{pos:?}");
            }
            // Never generated: in a region with chunks, and in one without a file.
            let missing = |x, z| backup.chunk_nbt(&world, ChunkPos::new(x, z)).unwrap();
            let free = (0..1024)
                .map(|slot| crate::region::chunk_at(chunks[0].region(), slot))
                .find(|pos| !chunks.contains(pos))
                .unwrap();
            assert_eq!(missing(free.x, free.z), None);
            assert_eq!(missing(100_000, 100_000), None);
            assert_eq!(left_over(server), Vec::<String>::new());
        }
    }
    for dir in [server, own, export] {
        fs::remove_dir_all(dir).unwrap();
    }
}

/// Records of an older version are read with the id table the backup has of it.
#[test]
fn an_older_own_format_world_is_upgraded() {
    let server = temp("older");
    let (info, chunks) = anvil_world(&server);
    let level = server.join(LEVEL);
    convert_world(
        &server,
        &level,
        std::slice::from_ref(&info),
        WorldFormat::Soulshale,
        &converting(),
    )
    .unwrap();
    let pos = chunks[0];
    let old = DATA_VERSION - 1;
    set_version(&level, old);
    let path = region_file(&info.dir, "region", pos).with_extension("swr");
    let mut file = SwrFile::open(&path, false).unwrap().unwrap();
    let (mut meta, record) = file.read_record(pos).unwrap().unwrap();
    let mut raw = zstd_decompress(&record).unwrap();
    raw[3..7].copy_from_slice(&old.cast_unsigned().to_le_bytes());
    meta.data_version = old.cast_unsigned();
    file.write_record(pos, meta, &zstd_compress(&raw, 3).unwrap())
        .unwrap();
    file.flush(true).unwrap();
    drop(file);
    let readers = Arc::new(Readers::default());
    let backup = OpenBackup::open(&back_up(&server, Format::Zip, &readers), &readers).unwrap();
    let world = world_of(&backup, &info).unwrap();
    assert!(backup.chunk_nbt(&world, pos).unwrap().is_some());
    drop(backup);

    set_version(&level, DATA_VERSION + 1);
    let backup = OpenBackup::open(&back_up(&server, Format::Zip, &readers), &readers).unwrap();
    let folders = [Path::new(LEVEL).join("dimensions/minecraft/overworld")];
    let newer = backup.world(&info, &folders, Path::new(LEVEL), OldChunks::default());
    let error = newer.err().unwrap().to_string();
    assert!(error.contains("newer Minecraft version"), "{error}");
    fs::remove_dir_all(server).unwrap();
}

/// A chunk too large for its region file lies in a file of its own.
#[test]
fn a_chunk_in_a_file_of_its_own_is_read() {
    let server = temp("large");
    let (info, chunks) = anvil_world(&server);
    let pos = chunks[0];
    let mut root = Compound::new();
    root.insert("DataVersion", DATA_VERSION);
    root.insert("Position", Tag::IntArray(vec![pos.x, pos.z]));
    let mut entity = Compound::new();
    entity.insert("id", Tag::String("minecraft:pig".into()));
    entity.insert("data", Tag::ByteArray(vec![3; 2 << 20]));
    root.insert("Entities", List(vec![Tag::Compound(entity)]));
    let mut nbt = Vec::new();
    soulshale_nbt::write::write_named("", &root, &mut nbt).unwrap();
    write(&info.dir, "entities", pos, Compression::None, &nbt);
    let external = format!("entities/c.{}.{}.mcc", pos.x, pos.z);
    assert!(info.dir.join(&external).exists());
    let readers = Arc::new(Readers::default());
    for format in [Format::Incremental, Format::Zip] {
        let path = back_up(&server, format, &readers);
        let backup = OpenBackup::open(&path, &readers).unwrap();
        let world = world_of(&backup, &info).unwrap();
        assert_eq!(backup.entities_nbt(&world, pos).unwrap(), Some(nbt.clone()));
    }
    fs::remove_file(info.dir.join(external)).unwrap();
    let backup = OpenBackup::open(&back_up(&server, Format::Zip, &readers), &readers).unwrap();
    let world = world_of(&backup, &info).unwrap();
    assert!(backup.entities_nbt(&world, pos).is_err());
    fs::remove_dir_all(server).unwrap();
}

/// Whatever is damaged is an error, never a missing chunk, and nothing is written for it.
#[test]
fn a_damaged_backup_is_an_error() {
    let server = temp("damaged");
    let (info, chunks) = anvil_world(&server);
    let readers = Arc::new(Readers::default());
    let read = |path: &Path| {
        let backup = OpenBackup::open(path, &readers)?;
        let world = world_of(&backup, &info).unwrap();
        backup.chunk_nbt(&world, chunks[0])
    };
    let path = back_up(&server, Format::Incremental, &readers);
    assert!(read(&path).unwrap().is_some());
    let region = store::read(&path)
        .unwrap()
        .files
        .into_iter()
        .find(|f| Path::new(&server).join(&f.path) == region_file(&info.dir, "region", chunks[0]))
        .unwrap();
    let object = store::object_path(&server.join("backups"), &region.hash).unwrap();
    let whole = fs::read(&object).unwrap();
    // Another content that unpacks well, a cut file, none.
    fs::write(&object, zstd::encode_all(&b"other"[..], 1).unwrap()).unwrap();
    assert!(read(&path).is_err());
    let mut other = vec![0; usize::try_from(region.size).unwrap()];
    other[0] = 1;
    fs::write(&object, zstd::encode_all(&other[..], 1).unwrap()).unwrap();
    assert!(read(&path).is_err());
    fs::write(&object, &whole[..whole.len() / 2]).unwrap();
    assert!(read(&path).is_err());
    fs::remove_file(&object).unwrap();
    assert!(read(&path).is_err());
    // A manifest that states another size, and one that leads out of the server folder.
    fs::write(&object, &whole).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    let size = |n: u64| format!("{} {n} ", region.hash);
    for wrong in [1, region.size + 1, 1 << 50] {
        fs::write(&path, text.replace(&size(region.size), &size(wrong))).unwrap();
        assert!(read(&path).is_err(), "{wrong}");
    }
    fs::write(&path, text.replace("\tworld/dim", "\tworld/../dim")).unwrap();
    assert!(read(&path).is_err());

    // A record that is damaged inside a sound backup.
    let file = region_file(&info.dir, "region", chunks[0]);
    let mut bytes = fs::read(&file).unwrap();
    bytes[8192..].fill(0xff);
    fs::write(&file, bytes).unwrap();
    for format in [Format::Incremental, Format::Zip] {
        assert!(read(&back_up(&server, format, &readers)).is_err());
    }
    assert_eq!(left_over(&server), Vec::<String>::new());
    let mut beside: Vec<_> = fs::read_dir(&server)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    beside.sort();
    assert_eq!(beside, ["backups", LEVEL]);
    fs::remove_dir_all(server).unwrap();
}

/// What an operator can fix is told apart from what is lost.
#[test]
fn a_failed_read_says_why() {
    let server = temp("reasons");
    let (info, chunks) = anvil_world(&server);
    let readers = Arc::new(Readers::default());
    let folders = [Path::new(LEVEL).join("dimensions/minecraft/overworld")];
    let pos = chunks[0];
    let old = |version: i32| {
        let root = Compound::new().with("DataVersion", version);
        let mut nbt = Vec::new();
        soulshale_nbt::write::write_named("", &root, &mut nbt).unwrap();
        write(&info.dir, "region", pos, Compression::Deflate, &nbt);
        OpenBackup::open(&back_up(&server, Format::Zip, &readers), &readers).unwrap()
    };
    let read = |backup: &OpenBackup, old_chunks: OldChunks| {
        let world = backup.world(&info, &folders, Path::new(LEVEL), old_chunks);
        backup.chunk_nbt(&world.unwrap().unwrap(), pos).unwrap_err()
    };
    let off = OldChunks::default;
    // From 1.19.4: only the setting is in the way. From before 1.12: nothing upgrades it.
    let error = read(&old(3337), off());
    assert!(matches!(error, ReadError::OldChunksOff(_)), "{error:?}");
    let error = read(&old(922), OldChunks::upgraded([]));
    assert!(matches!(error, ReadError::Failed(_)), "{error:?}");
    let mut backup = old(922);
    backup.keep_free = u64::MAX;
    let error = read(&backup, off());
    assert!(matches!(error, ReadError::NoSpace(_)), "{error:?}");

    let region = region_file(&info.dir, "region", pos);
    fs::write(region.with_extension("swr"), b"").unwrap();
    fs::write(region.with_extension("vwr"), b"").unwrap();
    let path = back_up(&server, Format::Zip, &readers);
    let error = read(&OpenBackup::open(&path, &readers).unwrap(), off());
    assert!(matches!(error, ReadError::Failed(_)), "{error:?}");
    assert!(error.to_string().contains("twice"), "{error}");

    // An object the backup lists and does not have.
    fs::remove_file(region.with_extension("swr")).unwrap();
    fs::remove_file(region.with_extension("vwr")).unwrap();
    let path = back_up(&server, Format::Incremental, &readers);
    let backup = OpenBackup::open(&path, &readers).unwrap();
    fs::remove_dir_all(server.join("backups").join(OBJECTS)).unwrap();
    let error = read(&backup, off());
    assert!(matches!(error, ReadError::Failed(_)), "{error:?}");

    assert!(backup.has_world(&folders));
    assert!(!backup.has_world(&[PathBuf::from("elsewhere"), PathBuf::from(LEVEL)]));
    fs::remove_dir_all(server).unwrap();
}

/// A backup is found by its file name alone, and only one of this level.
#[test]
fn only_the_name_of_a_backup_finds_it() {
    let server = temp("find");
    let dir = server.join("backups");
    fs::create_dir_all(&dir).unwrap();
    let file = "world-2026-12-05_15-00-00.manifest";
    let other = "other-2026-12-05_15-00-00.zip";
    for name in [file, other, "world-notes.zip"] {
        fs::write(dir.join(name), b"").unwrap();
    }
    let outside = "world-2026-12-05_16-00-00.zip";
    fs::write(server.join(outside), b"").unwrap();
    assert_eq!(find(&dir, LEVEL, file), Some(dir.join(file)));
    let absolute = dir.join(file).to_string_lossy().into_owned();
    for refused in [
        "",
        ".",
        "..",
        other,
        "world-notes.zip",
        outside,
        &format!("../{outside}"),
        &format!("./{file}"),
        &format!("{file}/"),
        &format!("../backups/{file}"),
        &format!("world-2026-12-05_15-00-00-/../{file}"),
        &absolute,
    ] {
        assert_eq!(find(&dir, LEVEL, refused), None, "{refused}");
    }
    // A level name with a folder in it does not lead out either.
    assert_eq!(find(&dir, "../world", &format!("../{outside}")), None);
    fs::remove_dir_all(server).unwrap();
}

/// The rotation leaves an open backup and its data alone, and takes it once nobody reads it.
#[test]
fn an_open_backup_is_not_rotated_away() {
    let server = temp("rotation");
    let (info, chunks) = anvil_world(&server);
    let readers = Arc::new(Readers::default());
    let first = back_up(&server, Format::Incremental, &readers);
    let backup = OpenBackup::open(&first, &readers).unwrap();
    let again = OpenBackup::open(&first, &readers).unwrap();
    // The world changes, so nobody but the first backup needs its data.
    let old = exported(&info.dir, "region", chunks[0]);
    for kind in ["region", "entities"] {
        fs::remove_dir_all(info.dir.join(kind)).unwrap();
    }
    let second = back_up(&server, Format::Incremental, &readers);
    assert!(first.exists() && second.exists());
    drop(again);
    let third = back_up(&server, Format::Incremental, &readers);
    assert!(first.exists() && !second.exists() && third.exists());
    let world = world_of(&backup, &info).unwrap();
    let read = backup.chunk_nbt(&world, chunks[0]).unwrap().unwrap();
    assert!(!old.is_empty() && !read.is_empty());

    drop(backup);
    back_up(&server, Format::Incremental, &readers);
    assert!(!first.exists());
    let error = OpenBackup::open(&first, &readers).err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    fs::remove_dir_all(server).unwrap();
}

/// Backups of the same second get stamps of their own, which list, rotation and age know.
#[test]
fn backups_of_the_same_second_stay_apart() {
    let server = temp("second");
    fs::create_dir_all(server.join(LEVEL)).unwrap();
    fs::write(server.join(LEVEL).join("level.dat"), b"level").unwrap();
    let mut all = settings(&server, Format::Incremental);
    all.keep = 0;
    let sources = [server.join(LEVEL)];
    let made: Vec<PathBuf> = [None, Some("named"), None, None]
        .into_iter()
        .map(|label| {
            create_backup(LEVEL, label, &server, &sources, &all, &Readers::default()).unwrap()
        })
        .collect();
    let listed = list(&all.directory, LEVEL);
    let newest_first: Vec<&PathBuf> = made.iter().rev().collect();
    assert_eq!(
        listed.iter().map(|b| &b.path).collect::<Vec<_>>(),
        newest_first
    );
    assert!(listed.windows(2).all(|w| w[0].made_at() > w[1].made_at()));
    all.keep = 2;
    let last = create_backup(LEVEL, None, &server, &sources, &all, &Readers::default()).unwrap();
    let kept: Vec<PathBuf> = list(&all.directory, LEVEL)
        .into_iter()
        .map(|b| b.path)
        .collect();
    assert_eq!(kept, [last, made[3].clone(), made[1].clone()]);
    fs::remove_dir_all(server).unwrap();
}

#[test]
fn stamps_give_their_time() {
    for secs in [0, 951_782_400, 1_709_164_799, 1_798_260_000, 4_102_444_799] {
        let (y, mo, d, h, mi, s) = utc(secs);
        let parts = [mo, d, h, mi, s].map(i64::from);
        let [mo, d, h, mi, s] = parts;
        assert_eq!(unix_seconds([y, mo, d, h, mi, s]), secs);
    }
}
