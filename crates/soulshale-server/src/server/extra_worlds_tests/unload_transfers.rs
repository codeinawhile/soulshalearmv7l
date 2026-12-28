//! Items between a world that unloads with a save and another one: a kill at any moment leaves
//! each of them exactly once.

use super::unload_writes::{POS, creator, open_with_block};
use super::*;
use soulshale_plugin_host::GlobalWorlds;
use soulshale_plugin_host::api::{BlocksRead, BlocksWrite, ChunksWrite};

pub(super) fn copy_all(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_all(&entry.path(), &target);
        } else {
            copy_file(&entry.path(), &target);
        }
    }
}

/// The server goes on writing meanwhile: a file it has just removed stays out.
fn copy_file(from: &Path, to: &Path) {
    match fs::copy(from, to) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        copied => drop(copied.unwrap()),
    }
}

/// Opens the world `Gone` and returns its index.
pub(super) fn open(server: &mut Server) -> u32 {
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    worlds.open_world(&creator("Gone"), false).unwrap()
}

/// The diamonds in the chests at [`POS`] of the overworld and of the world `gone`.
pub(super) fn diamonds(server: &mut Server, gone: u32) -> [usize; 2] {
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    [0, gone].map(|index| {
        let mut found = 0;
        worlds.with_world(index, &mut |w| {
            let world = w.handle();
            ChunksWrite::load(w, world, 0, 0).unwrap();
            // A moved chest leaves none behind.
            let nbt = BlocksRead::entity_nbt(w, world, POS).unwrap_or_default();
            found = nbt.matches("minecraft:diamond").count();
            status::OK
        });
        found
    })
}

/// The diamonds a server started from the files as they are now finds: what a kill leaves.
pub(super) fn after_a_kill(dir: &Path, toml: &str) -> [usize; 2] {
    let ((), found) = after_a_kill_with(dir, toml, |_| ());
    found
}

/// The files a kill of the server in `dir` leaves now, in a folder of their own.
pub(super) fn killed(dir: &Path, name: &str) -> PathBuf {
    let image = dir.with_extension(name);
    let _ = fs::remove_dir_all(&image);
    // A kill leaves all files as they are at one moment, a copy takes one after the other. The
    // journal goes only once every file has its records: copied first, it still has what a file
    // copied before its write lacks.
    let journal = Path::new("world/soulshale");
    fs::create_dir_all(image.join(journal)).unwrap();
    let log = journal.join("transfer.redo");
    copy_file(&dir.join(&log), &image.join(&log));
    copy_all(dir, &image);
    image
}

/// [`after_a_kill`], and what `read` finds in that server.
pub(super) fn after_a_kill_with<R>(
    dir: &Path,
    toml: &str,
    read: impl FnOnce(&Server) -> R,
) -> (R, [usize; 2]) {
    found_in(&killed(dir, "image"), toml, read)
}

/// The diamonds a server in the folder `image` starts with, and what `read` finds in it. Removes
/// the folder.
pub(super) fn found_in<R>(
    image: &Path,
    toml: &str,
    read: impl FnOnce(&Server) -> R,
) -> (R, [usize; 2]) {
    let mut server = start_in(image, toml);
    let gone = open(&mut server);
    let found = (read(&server), diamonds(&mut server, gone));
    server.shutdown();
    let _ = fs::remove_dir_all(image);
    found
}

/// Neither command nor plugin tells the journal that the item changes worlds.
fn move_diamond(server: &mut Server, gone: u32, by_command: bool, into_gone: bool) {
    let dims = ["minecraft:overworld", "minecraft:gone"];
    let [from, to] = if into_gone { [0, 1] } else { [1, 0] };
    if by_command {
        // The command refuses chunks that are not loaded.
        for dim in dims {
            server.run_console_command(&format!("execute in {dim} run forceload add 8 8"));
        }
        for _ in 0..3 {
            server.step_once();
        }
        server.run_console_command(&format!(
            "clone from {} 8 80 8 8 80 8 to {} 8 80 8 replace move",
            dims[from], dims[to]
        ));
        let deadline = Instant::now() + WAIT;
        while diamonds(server, gone)[to] != 1 {
            assert!(Instant::now() < deadline, "the chest moves");
            server.step_once();
        }
        return;
    }
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    for (dim, items) in [(to, DIAMOND), (from, "")] {
        fill(&mut worlds, [0, gone][dim], items);
    }
}

pub(super) const DIAMOND: &str = "{Slot:0b,id:\"minecraft:diamond\",count:1}";

/// Puts a chest with `items` at [`POS`] of the world `index`, as a plugin that writes the block
/// entity's data: the journal learns of no item.
pub(super) fn fill(worlds: &mut lent::LentWorlds<'_>, index: u32, items: &str) {
    worlds.with_world(index, &mut |w| {
        let world = w.handle();
        ChunksWrite::load(w, world, 0, 0).unwrap();
        let chest = soulshale_data::block::ids::CHEST.default_state().0;
        BlocksWrite::set(w, world, POS, u32::from(chest), 0).unwrap();
        BlocksWrite::merge_entity_nbt(w, world, POS, &format!("{{Items:[{items}]}}")).unwrap();
        status::OK
    });
}

#[test]
fn a_kill_around_an_unload_with_a_save_leaves_a_moved_item_once() {
    let chest = u32::from(soulshale_data::block::ids::CHEST.default_state().0);
    for parallel in [false, true] {
        let toml = format!("[performance.tick]\nparallel-dimensions = {parallel}\n");
        let (dir, mut server) = start(&format!("unload-transfers-{parallel}"), &toml);
        server.set_pause_when_empty(0);
        // No other save may hide what the unload's own leaves behind.
        server.run_console_command("save-off");
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        open_with_block(&mut worlds, chest);
        drop(worlds);
        let writer = server.global.world.level.writer().clone();
        let gone = open(&mut server);
        move_diamond(&mut server, gone, false, false);
        for (by_command, into_gone, while_closing) in [
            (true, true, false),
            (true, false, false),
            (false, true, true),
            (false, false, true),
        ] {
            let case = format!("parallel {parallel}: {by_command} {into_gone} {while_closing}");
            let gone = open(&mut server);
            let id = WorldId(u16::try_from(gone).unwrap());
            let mut worlds = lent::LentWorlds::new(&mut server);
            worlds.lend();
            assert!(worlds.capture_group() && writer.publish_now(), "{case}");
            drop(worlds);
            if while_closing {
                server.unload_later(id, true);
                assert!(writer.barrier(), "{case}");
            }
            move_diamond(&mut server, gone, by_command, into_gone);
            let want = if into_gone { [0, 1] } else { [1, 0] };
            if while_closing {
                let before = if into_gone { [1, 0] } else { [0, 1] };
                assert_eq!(after_a_kill(&dir, &toml), before, "{case}");
            }
            server.unload_later(id, true);
            server.step_until_unloaded(id);
            assert_eq!(after_a_kill(&dir, &toml), want, "{case}");
        }
        server.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}

/// Bukkit's `World.save()` and `save(true)` of one world, also when that world unloads without
/// a save right after it, and the save of every world in a row.
#[test]
fn a_kill_after_a_plugin_saves_one_world_leaves_a_moved_item_once() {
    let chest = u32::from(soulshale_data::block::ids::CHEST.default_state().0);
    for parallel in [false, true] {
        let toml = format!("[performance.tick]\nparallel-dimensions = {parallel}\n");
        let (dir, mut server) = start(&format!("save-transfers-{parallel}"), &toml);
        server.set_pause_when_empty(0);
        // No other save may hide what the plugin's own leaves behind.
        server.run_console_command("save-off");
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        let mut handle = open_with_block(&mut worlds, chest);
        drop(worlds);
        let main = super::handle(&server.services(), WorldId(0));
        let writer = server.global.world.level.writer().clone();
        move_diamond(&mut server, handle.index, false, false);
        let mut into_gone = true;
        for (flush, save_main, unload) in [
            (true, false, false),
            (true, false, false),
            (true, true, false),
            (false, false, false),
            (false, false, false),
            (false, true, false),
            (false, false, true),
            (false, false, true),
        ] {
            let case = format!("parallel {parallel}: {flush} {save_main} {unload} {into_gone}");
            let mut worlds = lent::LentWorlds::new(&mut server);
            worlds.lend();
            assert!(worlds.capture_group() && writer.publish_now(), "{case}");
            drop(worlds);
            move_diamond(&mut server, handle.index, false, into_gone);
            let mut worlds = lent::LentWorlds::new(&mut server);
            worlds.lend();
            let saved = if save_main { main } else { handle };
            worlds.save_now(saved, flush).unwrap();
            if unload {
                worlds.unload_now(handle, false).unwrap();
            }
            drop(worlds);
            if !flush && !unload {
                server.commit_transfers(false);
            }
            assert!(writer.barrier());
            let want = if into_gone { [0, 1] } else { [1, 0] };
            assert_eq!(after_a_kill(&dir, &toml), want, "{case}");
            if unload {
                let gone = open(&mut server);
                let id = WorldId(u16::try_from(gone).unwrap());
                handle = super::handle(&server.services(), id);
            }
            into_gone = !into_gone;
        }
        server.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}

/// `for (World w : getWorlds()) w.save()`: one joint cut after the tick, not one per world.
#[test]
fn saves_of_every_world_share_one_cut() {
    let (dir, mut server) = start("save-series", "");
    server.run_console_command("save-off");
    let handles = server
        .loaded_worlds()
        .into_iter()
        .map(|id| super::handle(&server.services(), id))
        .collect::<Vec<_>>();
    server.commit_transfers(false);
    let journal = server
        .global
        .world
        .level
        .writer()
        .journal()
        .unwrap()
        .clone();
    let mut worlds = lent::LentWorlds::new(&mut server);
    worlds.lend();
    for world in handles {
        worlds.save_now(world, false).unwrap();
    }
    drop(worlds);
    server.commit_transfers(false);
    assert!(server.pending_world_saves.is_empty());
    assert!(!journal.take_explicit(), "nothing is left to save");
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
