//! Worlds that leave with a save while the server ticks on: kills, stops, failed writes and
//! everything that asks for the world meanwhile.

use std::sync::mpsc;

use soulshale_plugin_host::GlobalWorlds;

use super::unload_transfers::{DIAMOND, after_a_kill, diamonds, fill, killed, open as open_gone};
use super::unload_writes::{creator, open_with_block};
use super::*;

/// Has the next leaving world wait between its cut and its rest: hears of the cut, and ends the
/// wait when it drops.
fn pause_next(server: &mut Server) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (reached, cut) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    server.unloads.before_rest = Some((reached, wait));
    (cut, release)
}

/// The thread's side of [`pause_next`]: passes on what came of the `cut` afterwards.
pub(in crate::server) fn pause_after(
    cut: mpsc::Receiver<bool>,
    pause: Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>,
) -> mpsc::Receiver<bool> {
    let Some((reached, wait)) = pause else {
        return cut;
    };
    let (send, passed_on) = mpsc::channel();
    let on_disk = cut.recv().unwrap();
    reached.send(()).unwrap();
    let _ = wait.recv();
    send.send(on_disk).unwrap();
    passed_on
}

/// A server whose world `Gone` got a diamond from the overworld since the last save and has just
/// left: its cut is on the disk, the rest waits until the last result drops.
pub(super) fn leaving(name: &str, toml: &str) -> (PathBuf, Server, WorldHandle, mpsc::Sender<()>) {
    let chest = u32::from(soulshale_data::block::ids::CHEST.default_state().0);
    let (dir, mut server) = start(name, toml);
    server.set_pause_when_empty(0);
    // No other save may hide what the unload's own leaves behind.
    server.run_console_command("save-off");
    let writer = server.global.world.level.writer().clone();
    let mut worlds = lent::LentWorlds::new(&mut server);
    worlds.lend();
    let gone = open_with_block(&mut worlds, chest);
    fill(&mut worlds, 0, DIAMOND);
    assert!(worlds.capture_group() && writer.publish_now());
    fill(&mut worlds, gone.index, DIAMOND);
    fill(&mut worlds, 0, "");
    drop(worlds);
    let id = WorldId(u16::try_from(gone.index).unwrap());
    let dims = server.global.world.dimensions.clone();
    let (cut, release) = pause_next(&mut server);
    server.unload_later(id, true);
    let deadline = Instant::now() + WAIT;
    while dims.is_loaded(id) {
        assert!(Instant::now() < deadline, "{name}: it leaves");
        server.wait_until_next_tick(0, true);
        server.tick_server();
    }
    cut.recv_timeout(WAIT).unwrap();
    (dir, server, gone, release)
}

/// A kill after the cut and before the rest leaves the item once. Nobody else gets at the files
/// before they are written, and whoever asks for the world gets it afterwards.
#[test]
fn a_world_leaves_while_the_server_ticks_on() {
    for parallel in [false, true] {
        let toml = format!("[performance.tick]\nparallel-dimensions = {parallel}\n");
        let (dir, mut server, gone, release) = leaving(&format!("leaving-{parallel}"), &toml);
        let services = server.services();
        let dims = server.global.world.dimensions.clone();
        let id = WorldId(u16::try_from(gone.index).unwrap());
        assert!(!dims.is_loaded(id) && dims.is_open(id));
        let found = WorldsGlobal::find(&services, &Caller::server(), "Gone").unwrap();
        assert_eq!(found, gone, "its files are not free yet");
        let deleted = services.delete_world(&Caller::server(), "Gone");
        assert_eq!(deleted.map_err(|e| e.code), Err(status::DENIED));
        for (name, to) in [("Gone", "kept"), ("kept", "Gone")] {
            let moved = services.move_world(&Caller::server(), name, to);
            assert_eq!(moved.map_err(|e| e.code), Err(status::DENIED), "{name}");
        }
        assert!(server.start_backup(None).is_ok() && server.backup_running());

        for _ in 0..20 {
            server.step_once();
        }
        assert!(!dims.is_loaded(id) && dims.is_open(id), "it still leaves");
        assert_eq!(after_a_kill(&dir, &toml), [0, 1], "parallel {parallel}");

        let again = open(&services, "Gone", world_create_flag::EXISTING).unwrap();
        assert_eq!(again.index, gone.index);
        drop(release);
        let deadline = Instant::now() + WAIT;
        while !dims.is_loaded(id) || server.backup_running() {
            assert!(Instant::now() < deadline, "it opens, and the backup runs");
            server.step_once();
        }
        assert_ne!(dims.generation(id), Some(gone.generation));
        assert_eq!(dims.closing(id), None);
        assert_eq!(after_a_kill(&dir, &toml), [0, 1], "parallel {parallel}");
        server.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}

/// A stop and Bukkit's `createWorld` wait for a world that is leaving.
#[test]
fn a_stop_and_a_load_wait_for_a_leaving_world() {
    let (dir, mut server, gone, release) = leaving("leaving-stop", "");
    let release_later = |release: mpsc::Sender<()>| {
        soulshale_platform::thread::named("release-later".to_owned())
            .spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                drop(release);
            })
            .unwrap()
    };
    let later = release_later(release);
    assert_eq!(open_gone(&mut server), gone.index);
    later.join().unwrap();
    let id = WorldId(u16::try_from(gone.index).unwrap());
    assert!(server.global.world.dimensions.is_loaded(id));
    let (_cut, release) = pause_next(&mut server);
    server.unload_later(id, true);
    while server.global.world.dimensions.is_loaded(id) {
        server.step_once();
    }
    let later = release_later(release);
    server.shutdown();
    later.join().unwrap();
    assert!(!dir.join("world/soulshale/transfer.redo").exists());
    assert_eq!(after_a_kill(&dir, ""), [0, 1]);
    let _ = fs::remove_dir_all(&dir);
}

/// A backup that waits for a leaving world is made by the stop, with all of that world in it.
#[test]
fn a_stop_makes_the_backup_that_waits() {
    use soulshale_storage::backup;
    let (dir, mut server, _, release) = leaving("leaving-backup", "");
    let (told, archive) = mpsc::channel();
    let then = Box::new(move |result| told.send(result).unwrap());
    let began = server.start_backup_then(Some("kept".to_owned()), Some(then));
    assert_eq!(began, Ok(crate::server::backup::Began::Waits));
    drop(release);
    server.shutdown();
    let archive = archive.recv_timeout(WAIT).unwrap().expect("it is made");
    let image = dir.with_extension("restored");
    let _ = fs::remove_dir_all(&image);
    backup::restore(&archive, &image, false).unwrap();
    assert_eq!(
        super::unload_transfers::found_in(&image, "", |_| ()).1,
        [0, 1]
    );
    let _ = fs::remove_dir_all(&dir);
}

/// A world whose files cannot be written stays loaded with all its changes, and leaves once they
/// can.
#[test]
fn a_world_that_cannot_be_written_stays_loaded() {
    let glass = u32::from(soulshale_data::block::ids::GLASS.default_state().0);
    for parallel in [false, true] {
        let toml = format!("[performance.tick]\nparallel-dimensions = {parallel}\n");
        let (dir, mut server) = start(&format!("leaving-fails-{parallel}"), &toml);
        server.set_pause_when_empty(0);
        server.run_console_command("save-off");
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        let gone = open_with_block(&mut worlds, glass);
        fill(&mut worlds, gone.index, DIAMOND);
        drop(worlds);
        let region = dir.join("world/dimensions/minecraft/gone/region");
        let _ = fs::remove_dir_all(&region);
        fs::write(&region, "no folder").unwrap();
        let dims = server.global.world.dimensions.clone();
        let id = WorldId(u16::try_from(gone.index).unwrap());
        server.unload_later(id, true);
        let deadline = Instant::now() + WAIT;
        while dims.closing(id).is_some() {
            assert!(Instant::now() < deadline, "it is told");
            server.step_once();
        }
        assert!(dims.is_loaded(id), "parallel {parallel}");
        assert_eq!(dims.generation(id), Some(gone.generation));
        for _ in 0..5 {
            server.step_once();
        }
        fs::remove_file(&region).unwrap();
        server.unload_later(id, true);
        server.step_until_unloaded(id);
        assert_eq!(after_a_kill(&dir, &toml), [0, 1], "parallel {parallel}");
        server.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}

/// A load and an unload of the same world, over and over, also at once in one tick.
#[test]
fn worlds_leave_and_open_in_a_row() {
    let stone = u32::from(soulshale_data::block::ids::STONE.default_state().0);
    let (dir, mut server) = start("leaving-row", "");
    let dims = server.global.world.dimensions.clone();
    for round in 0..4 {
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        let gone = open_with_block(&mut worlds, stone);
        drop(worlds);
        let id = WorldId(u16::try_from(gone.index).unwrap());
        server.unload_later(id, true);
        for _ in 0..round {
            server.step_once();
        }
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        // Bukkit's `unloadWorld` of a world that was asked to go, or has.
        let left = worlds.unload_now(gone, true);
        assert!(left.is_ok() || dims.generation(id) != Some(gone.generation));
        assert!(!dims.is_open(id), "round {round}");
        assert!(worlds.open_world(&creator("Gone"), false).is_ok());
        drop(worlds);
        assert!(dims.is_loaded(id), "round {round}");
        for _ in 0..3 {
            server.step_once();
        }
        assert!(dims.is_loaded(id), "round {round}");
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// Makes the world `Gone`, whose folder was deleted, and returns its index.
fn made_again(server: &mut Server) -> u32 {
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    worlds.open_world(&creator("Gone"), true).unwrap()
}

/// Bukkit's `unloadWorld` waits for the files of its own world only, and the plugin may delete the
/// folder at once: a kill before the other worlds are written brings nothing of it back, and the
/// diamond that went into it is in no other world.
#[test]
fn an_unload_at_once_waits_for_its_own_files_only() {
    use soulshale_plugin_host::api::{BlocksWrite, ChunksWrite};

    let chest = u32::from(soulshale_data::block::ids::CHEST.default_state().0);
    let (dir, mut server) = start("unload-first", "");
    server.run_console_command("save-off");
    let writer = server.global.world.level.writer().clone();
    let mut worlds = lent::LentWorlds::new(&mut server);
    worlds.lend();
    let gone = open_with_block(&mut worlds, chest);
    fill(&mut worlds, 0, DIAMOND);
    assert!(worlds.capture_group() && writer.publish_now());
    fill(&mut worlds, gone.index, DIAMOND);
    fill(&mut worlds, 0, "");
    worlds.with_world(0, &mut |w| {
        let world = w.handle();
        ChunksWrite::load(w, world, -1, 0).unwrap();
        let at = soulshale_abi::BlockPos { x: -8, y: 80, z: 8 };
        BlocksWrite::set(w, world, at, chest, 0).unwrap();
        status::OK
    });
    // The first file of the overworld cannot be written until this drops.
    let held = soulshale_storage::region::gate("r.-1.0.swr");
    worlds.unload_now(gone, true).unwrap();
    drop(worlds);
    let log = dir.join("world/soulshale/transfer.redo");
    assert!(log.exists(), "the overworld is not written yet");
    let kept = killed(&dir, "kept");
    fs::remove_dir_all(dir.join("world/dimensions/minecraft/gone")).unwrap();
    let deleted = killed(&dir, "deleted");
    let writing = log.exists();
    drop(held);
    assert!(writing, "it was written meanwhile");
    for (image, found) in [(kept, [0, 1]), (deleted, [0, 0])] {
        let mut server = start_in(&image, "");
        assert!(!image.join("world/soulshale/transfer.redo").exists());
        assert!(!image.join("world/soulshale/transfer.done").exists());
        let folder = image.join("world/dimensions/minecraft/gone");
        assert_eq!(folder.exists(), found[1] == 1, "nothing brings it back");
        let gone = if found[1] == 1 {
            open_gone(&mut server)
        } else {
            made_again(&mut server)
        };
        assert_eq!(diamonds(&mut server, gone), found);
        server.shutdown();
        let _ = fs::remove_dir_all(&image);
    }
    let gone = made_again(&mut server);
    assert_eq!(diamonds(&mut server, gone), [0, 0]);
    server.shutdown();
    assert!(!dir.join("world/soulshale/transfer.done").exists());
    let _ = fs::remove_dir_all(&dir);
}
