//! Backups hold the worlds in folders of their own, also those that were never loaded.

use soulshale_storage::backup;
use soulshale_storage::level_dat::LevelData;

use super::*;
use crate::server::backup::Began;

/// The files of a world with the seed 5 in `folder`, whose chunks are those of `dimension`.
fn saved_world(folder: &Path, dimension: &str) {
    let kind = "minecraft:the_nether";
    crate::world_setup::WorldGen::create_single(folder, (dimension, kind), None, 5, (true, false))
        .unwrap();
    LevelData::new("Old").write(folder).unwrap();
}

/// A world nobody loaded is in the backup and comes back with it; what the server cannot load and
/// originals of upgrades are not.
#[test]
fn backups_hold_worlds_that_were_never_loaded() {
    for format in ["incremental", "zip"] {
        let toml = format!("backup.format = \"{format}\"\n");
        let (dir, mut server) = start(&format!("backed-up-{format}"), &toml);
        let level = |name: &str| dir.join(name).join("level.dat");
        saved_world(&dir.join("Old"), "minecraft:old");
        for name in ["My World", "world-before-upgrade-3465", "backups", "notes"] {
            fs::create_dir_all(dir.join(name)).unwrap();
            let file = if name == "notes" {
                "notes.txt"
            } else {
                "level.dat"
            };
            fs::write(dir.join(name).join(file), "x").unwrap();
        }
        let old = fs::read(level("Old")).unwrap();

        assert!(server.start_backup(None).is_ok());
        let deadline = Instant::now() + WAIT;
        while server.backup_running() {
            assert!(Instant::now() < deadline, "the backup ends");
            server.step_once();
        }
        let archive = backup::resolve(&dir.join("backups"), "world", "latest").unwrap();
        let mut folders = backup::folders(&archive.path).unwrap();
        folders.sort();
        assert_eq!(folders, [Path::new("Old"), Path::new("world")], "{format}");
        let backups = &server.frame.operator.backups;
        assert!(!backups.leave_out(&dir.join("My World")), "it was told");
        assert!(!backups.leave_out(&dir.join("world-before-upgrade-3465")));
        assert!(backups.leave_out(&dir.join("notes")), "no world");

        assert_eq!(delete(&server.services(), "Old"), Ok(()));
        assert!(!dir.join("Old").exists());
        server.shutdown();
        let name = archive.path.file_name().unwrap().to_string_lossy();
        backup::schedule(&dir, &name).unwrap();
        let mut server = start_in(&dir, &toml);
        assert_eq!(fs::read(level("Old")).unwrap(), old);
        assert!(level("My World").is_file(), "others stay as they are");
        let old = open(&server.services(), "Old", world_create_flag::EXISTING).unwrap();
        let old = WorldId(u16::try_from(old.index).unwrap());
        server.step_until_loaded(old);
        assert_eq!(server.global.world.dimensions.seed(old), Some(5));
        server.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}

/// While a backup copies the worlds, one that was never loaded is not deleted, and its files move
/// to no other place: one that needs that is loaded afterwards.
#[test]
fn worlds_keep_their_files_in_place_while_a_backup_copies_them() {
    let (dir, mut server) = start("backed-up-moves", "");
    let services = server.services();
    let dims = server.global.world.dimensions.clone();
    saved_world(&dir.join("Now"), "minecraft:now");
    // Saved before the file fixes of data version 4773.
    saved_world(&dir.join("Older"), "minecraft:older");
    let level = dir.join("Older/level.dat");
    let mut root = soulshale_storage::files::read_gzip_nbt(&level)
        .unwrap()
        .unwrap();
    let Some(soulshale_nbt::Tag::Compound(mut data)) = root.remove("Data") else {
        panic!("level.dat has data");
    };
    data.insert("DataVersion", 4772);
    soulshale_storage::files::write_gzip_nbt(&level, &root.with("Data", data), false).unwrap();
    let [before, after] =
        ["structures", "structure"].map(|d| dir.join("Older/generated/minecraft").join(d));
    fs::create_dir_all(&before).unwrap();
    // Saved before worlds of a plugin's key became dimensions of the default world.
    let adopted = dir.join("iris_name");
    saved_world(&adopted, "minecraft:iris_name");

    let load = |name: &str| open(&services, name, world_create_flag::EXISTING);
    let copying = dims.copying();
    assert_eq!(delete(&services, "Older"), Err(status::DENIED));
    for name in ["Older", "iris:name"] {
        assert!(load(name).is_err(), "{name}");
    }
    let spec = crate::worlds::WorldSpec::from_config(&soulshale_config::ExtraWorld::new("Older"));
    assert!(server.open_world(&spec.unwrap(), false).is_err());
    assert!(before.is_dir() && !after.exists() && adopted.is_dir());
    let mut ids = vec![load("Now").unwrap()];
    drop(copying);
    ids.extend(["Older", "iris:name"].map(|name| load(name).unwrap()));
    assert!(!before.exists() && after.is_dir() && !adopted.exists());
    for world in ids {
        server.step_until_loaded(WorldId(u16::try_from(world.index).unwrap()));
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// Runs the backup of `server` to its end; its files in a new folder.
fn restored(server: &mut Server, dir: &Path, copy: &str) -> PathBuf {
    let deadline = Instant::now() + WAIT;
    while server.backup_running() {
        assert!(Instant::now() < deadline, "the backup ends");
        server.step_once();
    }
    let archive = backup::resolve(&dir.join("backups"), "world", "latest").unwrap();
    let copy = dir.join(copy);
    backup::restore(&archive.path, &copy, false).unwrap();
    copy.join("world/dimensions/minecraft")
}

/// A backup asked for while a world is created holds the whole world; one that never gets done
/// stays out and does not hold it up for ever.
#[test]
fn backups_wait_for_worlds_that_are_being_created() {
    let (dir, mut server) = start("backed-up-new", "");
    let config = soulshale_config::ExtraWorld::new("arena");
    let spec = crate::worlds::WorldSpec::from_config(&config).unwrap();
    let arena = server.open_world_in_background(&spec, true).unwrap();
    assert_eq!(server.start_backup(None), Ok(Began::Waits));
    assert!(server.backup_running() && !server.backup_copies());
    let worlds = restored(&mut server, &dir, "first");
    assert!(server.global.world.dimensions.is_loaded(arena));
    let level = LevelData::read(&worlds.join("arena")).unwrap().unwrap();
    assert!(level.initialized && level.spawn.is_some());

    let key = "minecraft:stuck";
    let reserved = server.global.world.dimensions.reserve(key).unwrap();
    let stuck = dir.join("world/dimensions/minecraft/stuck");
    soulshale_storage::new_world::begin(&stuck).unwrap();
    fs::write(stuck.join("level.dat"), "half").unwrap();
    server.preparing.insert(key.to_owned(), WorldId(99));
    assert_eq!(server.start_backup(None), Ok(Began::Waits));
    for _ in 0..3 {
        server.step_once();
    }
    assert!(!server.backup_copies(), "it waits");
    server.waiting_backup.as_mut().unwrap().until = Instant::now();
    let worlds = restored(&mut server, &dir, "second");
    assert!(worlds.join("arena/level.dat").is_file() && !worlds.join("stuck").exists());
    server.preparing.remove(key);
    drop(reserved);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// A backup asked for right before the stop is made from the worlds the stop saves, whether its
/// save has begun or not.
#[test]
fn a_stop_makes_the_backup_asked_right_before() {
    for (parallel, begun) in [(false, false), (true, false), (false, true), (true, true)] {
        let toml = format!("[performance.tick]\nparallel-dimensions = {parallel}\n");
        let (dir, mut server) = start(&format!("backup-then-stop-{parallel}-{begun}"), &toml);
        server.set_pause_when_empty(0);
        server.step_once();
        if begun {
            assert_eq!(server.start_backup(None), Ok(Began::Now));
        } else {
            server.handle().run_global(|server| {
                assert_eq!(server.start_backup(None), Ok(Began::Now));
            });
        }
        server.handle().stop();
        assert_eq!(server.run(), 0);
        let archive = backup::resolve(&dir.join("backups"), "world", "latest");
        assert!(archive.is_some(), "parallel {parallel}, begun {begun}");
        let _ = fs::remove_dir_all(&dir);
    }
}
