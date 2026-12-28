//! `worlds.last_save`: only a save that is on the disk as a whole counts, for the worlds it took.

use soulshale_plugin_host::GlobalWorlds as _;

use super::resting_worlds::step_until;
use super::unload_writes::creator;
use super::*;

fn last_save(server: &Server, world: WorldHandle) -> std::result::Result<i64, i32> {
    let services = server.services();
    let millis = services.last_save(&Caller::server(), world);
    millis.map_err(|e| e.code)
}

fn save(server: &mut Server, force: bool) -> bool {
    let (done, result) = std::sync::mpsc::channel();
    let then = Box::new(move |saved: std::result::Result<(), _>| {
        let _ = done.send(saved.is_ok());
    });
    server.save_everything(false, force, Some(then));
    let mut saved = None;
    step_until(server, "the save ends", |_| {
        saved = result.try_recv().ok();
        saved.is_some()
    });
    saved.unwrap()
}

/// Opens the world `Arena` with a spawn that looks down.
fn open(server: &mut Server) -> WorldHandle {
    let arena = WorldCreator {
        spawn: Some(([0.0, 80.0, 0.0], [90.0, 20.0])),
        ..creator("Arena")
    };
    let index = {
        let mut worlds = lent::LentWorlds::new(server);
        worlds.lend();
        worlds.open_world(&arena, true).unwrap()
    };
    server.services().current_handle(index).expect("the world")
}

fn unload(server: &mut Server, world: WorldHandle) {
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    worlds.unload_now(world, true).unwrap();
}

fn counts_whole_saves(name: &str, parallel: bool) {
    let toml = format!(
        "[storage]\ncommit-interval = 300\n\n\
         [performance.tick]\nparallel-dimensions = {parallel}\n"
    );
    let (dir, mut server) = start(name, &toml);
    server.set_pause_when_empty(0);
    server.step_once();
    let home = server.services().current_handle(0).expect("the overworld");
    let arena = open(&mut server);
    assert_eq!(last_save(&server, arena), Ok(0), "none since it was loaded");

    assert!(save(&mut server, true));
    let first = last_save(&server, arena).unwrap();
    assert!(first > 0);
    assert_eq!(last_save(&server, home), Ok(first), "one save for both");

    // `/save-off` holds the chunks back, and a write that failed is kept.
    server
        .global
        .world
        .level
        .auto_save
        .store(false, Ordering::Relaxed);
    soulshale_platform::thread::sleep(Duration::from_millis(5));
    assert!(save(&mut server, false));
    assert_eq!(last_save(&server, arena), Ok(first), "without the chunks");
    let health = server.global.world.level.writer().health().clone();
    health.report("the test", 1, Some(&std::io::Error::other("full")));
    save(&mut server, true);
    assert_eq!(last_save(&server, arena), Ok(first), "not as a whole");
    health.report("the test", 0, None);
    assert!(save(&mut server, true));
    let second = last_save(&server, arena).unwrap();
    assert!(second > first);

    unload(&mut server, arena);
    assert_eq!(last_save(&server, arena), Err(status::NOT_FOUND));
    let folder = dir.join("world/dimensions/minecraft/arena");
    let level = soulshale_storage::level_dat::LevelData::read(&folder);
    let spawn = level.unwrap().unwrap().spawn.unwrap();
    assert_eq!((spawn.yaw, spawn.pitch), (90.0, 20.0));
    let again = open(&mut server);
    assert_eq!(last_save(&server, again), Ok(0), "loaded again");
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn only_whole_saves_count_with_sequential_worlds() {
    counts_whole_saves("last-save", false);
}

#[test]
fn only_whole_saves_count_with_parallel_worlds() {
    counts_whole_saves("last-save-parallel", true);
}
