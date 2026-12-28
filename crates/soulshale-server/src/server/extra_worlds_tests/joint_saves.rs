//! What a plugin changed together stays together after a kill: a command that waits for its turn in
//! another world, `Player.saveData()`, a returned stack and an unload without a save.

use super::unload_transfers::{DIAMOND, after_a_kill, after_a_kill_with, fill, open};
use super::unload_writes::open_with_block;
use super::*;
use crate::plugins::plugin_run::{self, Sender};
use soulshale_game::inventory::PlayerInventory;
use soulshale_game::item::ItemStack;
use soulshale_plugin_host::GlobalWorlds;
use soulshale_storage::player_data::PlayerDataStore;

/// A server that saves only when asked, with a chest in the overworld and in the world `Gone`,
/// a diamond in the one of `with_diamond`, and all of it on the disk.
pub(super) fn prepared(
    name: &str,
    toml: &str,
    with_diamond: usize,
) -> (PathBuf, Server, WorldHandle) {
    let (dir, mut server) = start(name, toml);
    server.set_pause_when_empty(0);
    server.run_console_command("save-off");
    let chest = u32::from(soulshale_data::block::ids::CHEST.default_state().0);
    let mut worlds = lent::LentWorlds::new(&mut server);
    worlds.lend();
    let gone = open_with_block(&mut worlds, chest);
    for (i, world) in [0, gone.index].into_iter().enumerate() {
        fill(
            &mut worlds,
            world,
            if i == with_diamond { DIAMOND } else { "" },
        );
    }
    drop(worlds);
    for dim in ["minecraft:overworld", "minecraft:gone"] {
        server.run_console_command(&format!("execute in {dim} run forceload add 8 8"));
    }
    for _ in 0..3 {
        server.step_once();
    }
    save_all(&mut server);
    (dir, server, gone)
}

fn save_all(server: &mut Server) {
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    assert!(worlds.capture_group());
    drop(worlds);
    assert!(server.global.world.level.writer().publish_now());
}

/// Bukkit's `dispatchCommand` from a plugin of the overworld.
fn dispatch(worlds: &mut lent::LentWorlds<'_>, line: &str) {
    let world = worlds.world(0).unwrap();
    let frame = Arc::clone(world.frame());
    let ran = plugin_run::run(world, &*frame, &Sender::Console, line).unwrap();
    assert!(ran.parsed, "{line}");
}

/// The plugin takes the diamond out of the overworld's chest and a command puts it into the other
/// world's, where it runs later.
#[test]
fn a_kill_never_parts_a_change_from_the_command_for_another_world() {
    for parallel in [false, true] {
        let toml = format!("[performance.tick]\nparallel-dimensions = {parallel}\n");
        for case in ["flush", "after the tick", "commands without end"] {
            let name = format!("joint-command-{parallel}-{}", case.len());
            let (dir, mut server, _) = prepared(&name, &toml, 0);
            let main = handle(&server.services(), WorldId(0));
            let writer = server.global.world.level.writer().clone();
            let mut worlds = lent::LentWorlds::new(&mut server);
            worlds.lend();
            dispatch(
                &mut worlds,
                &format!(
                    "execute in minecraft:gone run data merge block 8 80 8 {{Items:[{DIAMOND}]}}"
                ),
            );
            fill(&mut worlds, 0, "");
            worlds.save_now(main, case == "flush").unwrap();
            drop(worlds);
            if case != "flush" {
                // The save point of the tick in which the command still waits.
                server.tick_server();
                assert!(writer.barrier());
                let found = after_a_kill(&dir, &toml);
                assert_eq!(found[0] + found[1], 1, "{parallel}, {case}: {found:?}");
                for _ in 0..10 {
                    server.wait_until_next_tick(0, true);
                    if case == "commands without end" {
                        let mut worlds = lent::LentWorlds::new(&mut server);
                        worlds.lend();
                        dispatch(&mut worlds, "execute in minecraft:gone run seed");
                    }
                    server.tick_server();
                }
                assert!(writer.barrier());
            }
            assert_eq!(after_a_kill(&dir, &toml), [0, 1], "{parallel}, {case}");
            server.shutdown();
            let _ = fs::remove_dir_all(&dir);
        }
    }
}

/// The plugin takes the diamond out of the other world's chest, gives it to a player and calls
/// `saveData()`, or gives back a stack it kept.
#[test]
fn a_kill_after_saved_player_data_leaves_a_moved_item_once() {
    use soulshale_data::item::ids::{DIAMOND as GEM, OAK_LOG};

    for restore in [false, true] {
        let (dir, mut server, gone) = prepared(&format!("joint-player-{restore}"), "", 1);
        let uuid = 0x2576;
        let _inbound = server.join_unread("Saver", uuid, None, 2);
        server.step_until_held(WorldId(0), uuid);
        save_all(&mut server);
        let global = server.global.clone();
        let writer = global.world.level.writer().clone();
        let logs = ItemStack::new(OAK_LOG.0, 3);
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        fill(&mut worlds, gone.index, "");
        let world = worlds.world(0).unwrap();
        let entities = world.entities_mut();
        let id = entities.player_by_uuid(uuid).unwrap();
        entities.player_mut(id).unwrap().inventory.items[0] = ItemStack::new(GEM.0, 1);
        if restore {
            let refused = world.restore_saved(&global, uuid, &logs, 42);
            assert_eq!(refused.unwrap_err().kind(), io::ErrorKind::WouldBlock);
        } else {
            assert!(world.save_player_data(&global, uuid).unwrap());
        }
        drop(worlds);
        let once = |image: &Server| {
            let store = PlayerDataStore::files(image.global.world.level.data.dir());
            let data = store.load(uuid).unwrap().unwrap();
            let items = PlayerInventory::load(&data.other).items;
            let count = |item| items.iter().filter(|s| s.item == item).count();
            (count(GEM.0), count(OAK_LOG.0))
        };
        assert!(writer.barrier());
        let ((gems, stacks), chests) = after_a_kill_with(&dir, "", once);
        assert_eq!((gems + chests[1], stacks), (1, 0), "restore {restore}");
        if restore {
            global
                .world
                .level
                .auto_save
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        server.commit_transfers(false);
        assert!(writer.barrier());
        assert_eq!(after_a_kill_with(&dir, "", once), ((1, 0), [0, 0]));
        if restore {
            let mut worlds = lent::LentWorlds::new(&mut server);
            worlds.lend();
            let world = worlds.world(0).unwrap();
            assert!(world.restore_saved(&global, uuid, &logs, 42).unwrap());
            drop(worlds);
            assert_eq!(after_a_kill_with(&dir, "", once), ((1, 1), [0, 0]));
        }
        server.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}

/// `unloadWorld(world, false)` while something else is between two worlds: what the save rounds
/// wrote of the world does not reach its files without the other worlds.
#[test]
fn a_kill_after_an_unload_without_a_save_leaves_a_moved_item_once() {
    let (dir, mut server, gone) = prepared("joint-unload", "", 1);
    let global = server.global.clone();
    let writer = global.world.level.writer().clone();
    let mut worlds = lent::LentWorlds::new(&mut server);
    worlds.lend();
    fill(&mut worlds, gone.index, "");
    fill(&mut worlds, 0, DIAMOND);
    // As its save rounds write it ahead of the next save point.
    let world = worlds.world(gone.index as usize).unwrap();
    assert!(world.capture_group(&global));
    drop(worlds);
    assert!(writer.holds_world("minecraft:gone"));
    let traveller = writer.journal().unwrap().travelling(0, 0);
    let unload = |server: &mut Server| {
        let mut worlds = lent::LentWorlds::new(server);
        worlds.lend();
        worlds.unload_now(gone, false).map_err(|e| e.code)
    };
    let refused = unload(&mut server);
    assert!(writer.barrier());
    assert_eq!(after_a_kill(&dir, ""), [0, 1]);
    assert_eq!(refused, Err(status::DENIED));
    drop(traveller);
    assert_eq!(unload(&mut server), Ok(()));
    assert_eq!(after_a_kill(&dir, ""), [1, 0]);
    let index = open(&mut server);
    assert_eq!(index, gone.index);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
