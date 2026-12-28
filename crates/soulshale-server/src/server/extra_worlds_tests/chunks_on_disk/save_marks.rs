//! `chunks.on_disk_since`: whether what was in a chunk at a mark survives a kill of the server,
//! while the chunk goes on changing.

use super::super::unload_writes::creator;
use super::*;
use std::sync::mpsc::Receiver;

fn mark(server: &mut Server) -> u64 {
    plugin(server, |w, world| ChunksRead::save_mark(w, world).unwrap())
}

fn ask_since(server: &mut Server, mark: u64, chunks: &[ChunkPos]) -> Result<Vec<bool>> {
    plugin(server, |w, world| {
        let chunks: Vec<i64> = chunks.iter().map(|chunk| chunk.as_long()).collect();
        let mut out = vec![7; chunks.len()];
        ChunksRead::on_disk_since(w, world, mark, &chunks, &mut out)?;
        assert!(out.iter().all(|&b| b < 2));
        Ok(out.into_iter().map(|b| b == 1).collect())
    })
}

fn since(server: &mut Server, mark: u64, chunk: ChunkPos) -> bool {
    ask_since(server, mark, &[chunk]).unwrap()[0]
}

/// The block states the clock runs through.
fn first_state() -> u32 {
    u32::from(soulshale_data::block::ids::NOTE_BLOCK.default_state().0)
}

/// A block of `chunk` that changes in every tick.
fn set_clock(server: &mut Server, chunk: ChunkPos, count: u32) {
    let mode = soulshale_abi::blocks::set_mode::NO_PHYSICS;
    plugin(server, |w, world| {
        BlocksWrite::set(w, world, block_of(chunk), first_state() + count, mode).unwrap();
    });
}

fn clock(server: &mut Server, chunk: ChunkPos) -> u32 {
    plugin(server, |w, world| {
        BlocksRead::get(w, world, block_of(chunk)).unwrap()
    }) - first_state()
}

fn start_save(server: &mut Server) -> Receiver<()> {
    let (done, saved) = std::sync::mpsc::channel();
    let then = Box::new(move |_: std::result::Result<(), _>| {
        let _ = done.send(());
    });
    server.save_everything(false, true, Some(then));
    saved
}

/// Saves until `chunk` is on the disk as of `mark`; `change` runs before each tick, after which
/// the chunk is never on the disk as it is.
#[track_caller]
fn until_since(
    server: &mut Server,
    mark: u64,
    chunk: ChunkPos,
    mut change: impl FnMut(&mut Server),
) {
    let deadline = Instant::now() + WAIT;
    loop {
        let saved = start_save(server);
        while saved.try_recv().is_err() {
            assert!(Instant::now() < deadline, "{chunk:?} gets on the disk");
            change(server);
            assert!(!on_disk(server, chunk), "it just changed");
            if since(server, mark, chunk) {
                return;
            }
            server.step_once();
        }
    }
}

/// A server that starts with what is on the disk now.
fn killed_now(name: &str, dir: &Path, toml: &str) -> (PathBuf, Server) {
    let killed = new_dir(name);
    copy_all(dir, &killed);
    let mut after = start_in(&killed, toml);
    after.set_pause_when_empty(0);
    hold(&mut after, PLOT, true);
    (killed, after)
}

/// A block changes in every tick, and later an entity alone does.
#[test]
fn a_chunk_that_always_changes_survives_a_kill_from_the_mark_on() {
    for format in ["anvil", "soulshale"] {
        let toml = format!("[storage]\nworld-format = \"{format}\"\n\n{LOBBY}");
        let (dir, mut server) = start(&format!("on-disk-since-{format}"), &toml);
        server.set_pause_when_empty(0);
        hold(&mut server, PLOT, true);
        until_on_disk(&mut server, PLOT);

        let mut count = 1;
        let mut tick = |server: &mut Server| {
            count += 1;
            set_clock(server, PLOT, count);
        };
        tick(&mut server);
        let first = mark(&mut server);
        until_since(&mut server, first, PLOT, &mut tick);

        // A save under way at the mark took the chunk before the entity came.
        let saved = start_save(&mut server);
        summon_stand(&mut server, PLOT);
        tick(&mut server);
        let at_mark = clock(&mut server, PLOT);
        let second = mark(&mut server);
        assert!(!since(&mut server, second, PLOT), "{format}: too early");
        until_since(&mut server, second, PLOT, &mut tick);
        drop(saved);
        assert!(since(&mut server, first, PLOT), "{format}: it stays true");

        let name = format!("on-disk-since-{format}-killed");
        let (killed, mut after) = killed_now(&name, &dir, &toml);
        assert!(clock(&mut after, PLOT) >= at_mark, "{format}");
        assert_eq!(stands(&mut after), 1, "{format}");
        let error = ask_since(&mut after, second, &[PLOT]).unwrap_err();
        assert_eq!(error.code, status::INVALID_ARGUMENT, "of an earlier run");
        after.shutdown();
        let _ = fs::remove_dir_all(&killed);

        // Only the entity changes from now on, and only through a plugin.
        until_on_disk(&mut server, PLOT);
        let lobby = lobby(&server);
        let stand = on(&mut server, lobby, |w| {
            let store = &w.entities().store;
            store.get(store.ids().next().unwrap()).unwrap().uuid()
        });
        summon_stand(&mut server, PLOT);
        let third = mark(&mut server);
        until_since(&mut server, third, PLOT, |server| {
            plugin(server, |w, _| w.wrote(Uuid::from_u128(stand)));
        });
        let name = format!("on-disk-since-{format}-entities");
        let (killed, mut after) = killed_now(&name, &dir, &toml);
        assert_eq!(stands(&mut after), 2, "{format}");
        after.shutdown();
        server.shutdown();
        for dir in [&dir, &killed] {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

/// POI alone change besides the clock: a villager claims a workplace.
#[test]
fn claimed_poi_survive_a_kill_from_the_mark_on() {
    for format in ["anvil", "soulshale"] {
        let toml = format!("[storage]\nworld-format = \"{format}\"\n\n{LOBBY}");
        let (dir, mut server) = start(&format!("on-disk-since-poi-{format}"), &toml);
        server.set_pause_when_empty(0);
        hold(&mut server, PLOT, true);
        let at = block_of(PLOT);
        let lectern = soulshale_base::BlockPos::new(at.x, at.y + 5, at.z);
        server.run_console_command(&format!(
            "execute in minecraft:lobby run setblock {} {} {} minecraft:lectern",
            lectern.x, lectern.y, lectern.z
        ));
        until_on_disk(&mut server, PLOT);
        let claimed = |server: &mut Server| {
            let lobby = lobby(server);
            on(server, lobby, |w| {
                let record = w.level_mut().entities.poi.record(lectern);
                record.unwrap().is_occupied()
            })
        };
        assert!(!claimed(&mut server), "{format}");

        let mut count = 1;
        let mut tick = |server: &mut Server| {
            count += 1;
            set_clock(server, PLOT, count);
        };
        // The save under way at the mark may have the POI from before.
        let saved = start_save(&mut server);
        let world = lobby(&server);
        assert!(on(&mut server, world, |w| {
            w.level_mut().entities.poi.acquire(lectern)
        }));
        tick(&mut server);
        let mark = mark(&mut server);
        assert!(!since(&mut server, mark, PLOT), "{format}: too early");
        until_since(&mut server, mark, PLOT, &mut tick);
        drop(saved);

        let name = format!("on-disk-since-poi-{format}-killed");
        let (killed, mut after) = killed_now(&name, &dir, &toml);
        assert!(claimed(&mut after), "{format}");
        after.shutdown();
        server.shutdown();
        for dir in [&dir, &killed] {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

/// A chunk whose file cannot be written keeps no other waiting, and counts once a later save has
/// it.
#[test]
fn a_failed_chunk_holds_no_other_up() {
    for format in ["anvil", "soulshale"] {
        let toml = format!("[storage]\nworld-format = \"{format}\"\n\n{LOBBY}");
        let (dir, mut server) = start(&format!("on-disk-since-failed-{format}"), &toml);
        server.set_pause_when_empty(0);
        for chunk in [PLOT, FULL_DISK] {
            hold(&mut server, chunk, true);
            until_on_disk(&mut server, chunk);
        }
        let (x, z) = FULL_DISK.region();
        let extension = if format == "anvil" { "mca" } else { "swr" };
        let blocked = dir.join(format!(
            "world/dimensions/minecraft/lobby/entities/r.{x}.{z}.{extension}"
        ));
        fs::create_dir_all(&blocked).unwrap();

        summon_stand(&mut server, FULL_DISK);
        summon_stand(&mut server, PLOT);
        let mark = mark(&mut server);
        let mut count = 1;
        let mut tick = |server: &mut Server| {
            count += 1;
            set_clock(server, PLOT, count);
            set_clock(server, FULL_DISK, count);
        };
        until_since(&mut server, mark, PLOT, |server| {
            tick(server);
            assert!(!since(server, mark, FULL_DISK), "{format}: refused");
        });
        for _ in 0..50 {
            tick(&mut server);
            server.step_once();
            assert!(!since(&mut server, mark, FULL_DISK), "{format}: refused");
        }
        fs::remove_dir(&blocked).unwrap();
        until_since(&mut server, mark, FULL_DISK, &mut tick);
        server.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_mark_is_for_its_world_and_an_unchanged_chunk_needs_no_save() {
    let (dir, mut server) = start("on-disk-since-marks", LOBBY);
    server.set_pause_when_empty(0);
    hold(&mut server, PLOT, true);
    until_on_disk(&mut server, PLOT);
    let given = mark(&mut server);
    let both = [PLOT, UNTOUCHED];
    assert_eq!(ask_since(&mut server, given, &both).unwrap(), [true, true]);
    set_glass(&mut server, PLOT);
    assert_eq!(ask_since(&mut server, given, &both).unwrap(), [false, true]);
    for unknown in [0, given + 1, given ^ 1 << 40] {
        let error = ask_since(&mut server, unknown, &both).unwrap_err();
        assert_eq!(error.code, status::INVALID_ARGUMENT, "{unknown:x}");
    }
    let many = vec![UNTOUCHED; chunk_limits::MAX_ON_DISK_BATCH as usize + 1];
    let error = ask_since(&mut server, given, &many).unwrap_err();
    assert_eq!(error.code, status::LIMIT);

    // The world leaves with a save and opens again: its marks are gone.
    let world = lobby(&server);
    server.unload_later(world, true);
    server.step_until_unloaded(world);
    let mut worlds = lent::LentWorlds::new(&mut server);
    worlds.lend();
    worlds.open_world(&creator("lobby"), false).unwrap();
    drop(worlds);
    let error = ask_since(&mut server, given, &both).unwrap_err();
    assert_eq!(error.code, status::INVALID_ARGUMENT, "of an earlier load");
    let again = mark(&mut server);
    until_on_disk(&mut server, PLOT);
    assert_eq!(ask_since(&mut server, again, &both).unwrap(), [true, true]);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
