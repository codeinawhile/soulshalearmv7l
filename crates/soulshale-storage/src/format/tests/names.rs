//! Worlds whose own-format files still end in `.vwr`.

use super::*;
use crate::service::RegionStoreProvider;
use crate::{IoPool, StoreSettings};
use std::collections::BTreeMap;
use std::path::Component;

/// An own-format world as a version before the rename left it, with its chunks.
fn old_world(name: &str) -> (PathBuf, WorldInfo, Vec<ChunkPos>) {
    let server = temp(name);
    let level = server.join("world");
    let (info, chunks) = anvil_world(&level);
    let dims = std::slice::from_ref(&info);
    convert_world(
        &server,
        &level,
        dims,
        WorldFormat::Soulshale,
        &settings(None),
    )
    .unwrap();
    for path in own_files(&level) {
        let mut bytes = fs::read(&path).unwrap();
        bytes[..4].copy_from_slice(b"VWR\x01");
        fs::write(path.with_extension("vwr"), bytes).unwrap();
        fs::remove_file(path).unwrap();
    }
    let marker = fs::read_to_string(marker_path(&level)).unwrap();
    fs::write(marker_path(&level), marker.replace("swr", "vwr")).unwrap();
    assert!(!level.join("vanillite").exists());
    (server, info, chunks.into_iter().map(|c| c.0).collect())
}

fn own_files(level: &Path) -> Vec<PathBuf> {
    ["region", "entities"]
        .iter()
        .flat_map(|f| region_files(&level.join(f), WorldFormat::Soulshale).unwrap())
        .map(|(path, _)| path)
        .collect()
}

/// The contents of the region files by their path without the extension.
fn contents(level: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    own_files(level)
        .into_iter()
        .map(|p| (p.with_extension(""), fs::read(p).unwrap()))
        .collect()
}

fn extensions(level: &Path) -> Vec<String> {
    let mut all: Vec<String> = own_files(level)
        .iter()
        .map(|p| p.extension().unwrap().to_str().unwrap().to_owned())
        .collect();
    all.sort();
    all.dedup();
    all
}

/// Whether every chunk can be read through the store a server opens.
fn readable(info: &WorldInfo, chunks: &[ChunkPos]) -> bool {
    let pool = IoPool::new(1).unwrap();
    let provider = RegionStoreProvider {
        format: WorldFormat::Soulshale,
        pool: pool.clone(),
        settings: StoreSettings::default(),
    };
    let (store, _) = provider
        .paired(info, Compression::Deflate, 3, Upgrades::none())
        .unwrap();
    let keys: Vec<_> = chunks
        .iter()
        .flat_map(|&pos| {
            [Stream::Chunk, Stream::Entities].map(|stream| soulshale_chunk::store::RecordKey {
                dimension: soulshale_chunk::store::DimensionId(0),
                stream,
                pos,
            })
        })
        .collect();
    let all = crate::blocking::get(&*store, &keys)
        .into_iter()
        .all(|r| r.is_ok_and(|r| r.is_some()));
    pool.shutdown();
    all
}

/// A start that stops after any step of the renaming loses nothing and leaves no world that an
/// older version would open; the next start finishes it.
#[test]
fn renaming_goes_on_after_every_step() {
    let (server, info, chunks) = old_world("names-steps");
    let level = server.join("world");
    let before = contents(&level);
    let old_marker = fs::read_to_string(marker_path(&level)).unwrap();
    let dims = std::slice::from_ref(&info.dir);
    let files = own_files(&level);
    let done = files.len() + 2;
    for step in 0..=done {
        // Back to the old world, then the first steps.
        for path in own_files(&level) {
            fs::rename(&path, path.with_extension("vwr")).unwrap();
        }
        fs::write(marker_path(&level), &old_marker).unwrap();
        let _ = fs::remove_dir_all(level.join("vanillite"));
        if step > 0 {
            crate::format::names::write_guard(&level).unwrap();
        }
        if step > 1 {
            fs::write(marker_path(&level), old_marker.replace("vwr", "swr")).unwrap();
        }
        for path in files.iter().take(step.saturating_sub(2)) {
            fs::rename(path, path.with_extension("swr")).unwrap();
        }
        assert_eq!(has_old_names(&level, dims).unwrap(), step < done, "{step}");
        assert_eq!(detect(&level, dims).unwrap(), Some(WorldFormat::Soulshale));

        adopt_names(&level, dims).unwrap();
        assert!(!has_old_names(&level, dims).unwrap());
        assert_eq!(extensions(&level), ["swr"], "{step}");
        assert!(contents(&level) == before, "{step}: the contents changed");
        let marker = fs::read_to_string(marker_path(&level)).unwrap();
        assert_eq!(marker, old_marker.replace("vwr", "swr"));
        assert!(level.join("vanillite/format").is_file());
        assert!(readable(&info, &chunks), "{step}");
    }
    // The guard is no world folder of the first versions.
    fs::remove_dir_all(level.join("soulshale")).unwrap();
    assert_eq!(detect(&level, dims).unwrap(), Some(WorldFormat::Soulshale));
    assert!(level.join("vanillite/format").is_file());
    // And goes with the format.
    convert_world(
        &server,
        &level,
        std::slice::from_ref(&info),
        WorldFormat::Anvil,
        &settings(None),
    )
    .unwrap();
    assert!(!level.join("vanillite").exists());
    fs::remove_dir_all(server).unwrap();
}

/// A single old file copied into a renamed world is taken over, unless its region has a new one.
#[test]
fn old_files_that_come_later() {
    let (server, info, chunks) = old_world("names-later");
    let level = server.join("world");
    let dims = std::slice::from_ref(&info.dir);
    let old = own_files(&level).remove(0);
    let backup = fs::read(&old).unwrap();
    adopt_names(&level, dims).unwrap();
    let new = old.with_extension("swr");
    fs::remove_file(&new).unwrap();
    fs::write(&old, &backup).unwrap();
    // Without the renaming at the start the store must not take the region for an empty one.
    assert!(!readable(&info, &chunks));
    adopt_names(&level, dims).unwrap();
    assert!(new.is_file() && !old.exists());
    assert!(readable(&info, &chunks));

    // Both: neither is touched, and the region is locked until one is gone.
    fs::write(&old, &backup).unwrap();
    adopt_names(&level, dims).unwrap();
    assert!(new.is_file() && old.is_file());
    assert!(!readable(&info, &chunks));
    let broken = remaining(&server, &level, dims).unwrap().broken;
    assert!(
        broken.len() == 1 && broken[0].contains(old.file_name().unwrap().to_str().unwrap()),
        "{broken:?}"
    );
    fs::remove_file(&new).unwrap();
    adopt_names(&level, dims).unwrap();
    assert!(readable(&info, &chunks));
    fs::remove_dir_all(server).unwrap();
}

/// The list of a world with files of both formats still names the old files, and an export
/// reads them without renaming anything.
#[test]
fn old_names_in_the_inventory_and_in_an_export() {
    let (server, info, chunks) = old_world("names-lists");
    let level = server.join("world");
    let dims = std::slice::from_ref(&info.dir);
    let export = server.join("export");
    export_world(
        &server,
        std::slice::from_ref(&level),
        std::slice::from_ref(&info),
        &export,
        WorldFormat::Anvil,
        &settings(None),
    )
    .unwrap();
    assert_eq!(extensions(&level), ["vwr"]);
    assert_eq!(
        count_files(&export.join("world"), WorldFormat::Anvil),
        count_files(&level, WorldFormat::Soulshale)
    );
    assert!(!export.join("world/soulshale").exists());

    // An Anvil region beside the own ones.
    let far = region_path(&level, "region", ChunkPos::new(3200, 0), "mca");
    RegionFile::open(&far, true).unwrap();
    let listed: Vec<((i32, i32), PathBuf)> = own_files(&level)
        .iter()
        .chain([&far])
        .map(|p| {
            let relative: PathBuf = p.strip_prefix(&level).unwrap().components().collect();
            assert!(matches!(
                relative.components().next(),
                Some(Component::Normal(_))
            ));
            (journal::region_of(p).unwrap(), relative)
        })
        .collect();
    let inventory = level.join(crate::service::INVENTORY);
    fs::write(&inventory, serde_json::to_vec(&listed).unwrap()).unwrap();
    adopt_names(&level, dims).unwrap();
    assert!(readable(&info, &chunks));
    assert!(!fs::read_to_string(&inventory).unwrap().contains("vwr"));
    fs::remove_dir_all(server).unwrap();
}

/// Conversions that an older version began are finished with the new names.
#[test]
fn old_conversions_go_on() {
    let (server, info, chunks) = old_world("names-journal");
    let level = server.join("world");
    let dims = std::slice::from_ref(&info.dir);
    let infos = std::slice::from_ref(&info);
    // Back to Anvil with everything verified, but nothing finished.
    let own = own_files(&level);
    let kept: Vec<Vec<u8>> = own.iter().map(|p| fs::read(p).unwrap()).collect();
    let marker = fs::read(marker_path(&level)).unwrap();
    let ids = fs::read(id_table_path(&level, DATA_VERSION)).unwrap();
    convert_world(&server, &level, infos, WorldFormat::Anvil, &settings(None)).unwrap();
    for (to, first) in [("anvil", true), ("soulshale", false)] {
        fs::create_dir_all(level.join("soulshale")).unwrap();
        fs::write(id_table_path(&level, DATA_VERSION), &ids).unwrap();
        for path in own_files(&level) {
            fs::remove_file(path).unwrap();
        }
        if first {
            fs::write(marker_path(&level), &marker).unwrap();
        }
        let mut text = format!("to={to}\n");
        for (path, bytes) in own.iter().zip(&kept) {
            fs::write(path, bytes).unwrap();
            let anvil = path.with_extension("mca");
            let region = journal::region_of(path).unwrap();
            let stamp = |p: &Path| journal::stamp(p, region).unwrap();
            let (source, target) = if first {
                (path, &anvil)
            } else {
                (&anvil, path)
            };
            let relative = target.strip_prefix(&server).unwrap();
            let line = (relative, stamp(source), stamp(target));
            text.push_str(&(serde_json::to_string(&line).unwrap() + "\n"));
        }
        fs::write(journal_path(&level), text + "committed\n").unwrap();
        let backup = first.then(|| server.join("backup"));
        let to = if first {
            WorldFormat::Anvil
        } else {
            WorldFormat::Soulshale
        };
        assert_eq!(
            finish_interrupted(&server, &level, dims, backup.as_deref()).unwrap(),
            Interrupted::Finished(to)
        );
        assert_eq!(detect(&level, dims).unwrap(), Some(to));
        assert_eq!(count_files(&level, to), own.len());
        assert_eq!(count_files(&level, to.other()), 0);
    }
    assert_eq!(extensions(&level), ["swr"]);
    assert!(readable(&info, &chunks));
    fs::remove_dir_all(server).unwrap();
}
