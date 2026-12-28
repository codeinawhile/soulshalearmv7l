//! `soulshale.worlds.snapshot`: a copy of a running world has one single state of it, and an
//! error, a stop or a kill leaves no part of one.

use std::sync::atomic::Ordering;

use soulshale_plugin::{Load, Plugin, event};
use soulshale_plugin_host::GlobalWorlds as _;
use soulshale_plugin_host::api::{BlocksRead, BlocksWrite, ChunksWrite};
use soulshale_storage::deleted;

use super::unload_transfers::{after_a_kill_with, open as open_gone};
use super::unload_writes::open_with_block;
use super::*;

#[path = "copies_and_moves.rs"]
mod copies_and_moves;

/// Chests in chunks of two region files.
const CHESTS: [soulshale_abi::BlockPos; 2] = [
    soulshale_abi::BlockPos { x: 8, y: 80, z: 8 },
    soulshale_abi::BlockPos {
        x: 520,
        y: 80,
        z: 8,
    },
];

/// A region file no server opens: whoever holds its gate stops a copy among the chunk records.
const HELD: &str = "r.99.99.swr";

/// What the event told: the copied dimension, the name, whether it is there, and why not.
static TOLD: Mutex<Vec<(String, String, bool, String)>> = Mutex::new(Vec::new());

struct Listener;

impl Plugin for Listener {
    fn load(load: &mut Load<Self>) -> soulshale_plugin::Result<Self> {
        load.on::<event::WorldSnapshotFinish>().handle(|_, _, e| {
            TOLD.lock().unwrap().push((
                e.dimension().to_owned(),
                e.name().to_owned(),
                e.ok(),
                e.reason().to_owned(),
            ));
            Ok(())
        })?;
        Ok(Self)
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Listener>>()
}

fn listen(server: &mut Server) {
    let host = server.global.plugin.plugins.clone();
    let manifest = "id = \"listener\"\nname = \"listener\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"listener\"\n";
    host.load_linked(manifest, entry).expect("the plugin loads");
    host.enable_linked("listener", &mut lent::LentWorlds::new(server));
    drop(std::panic::take_hook());
}

/// Brings the world `index` to the state `n`: the items of both chests and the world border, which
/// is in the saved data.
fn write_state(server: &mut Server, index: u32, n: u32) {
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    worlds.with_world(index, &mut |w| {
        let world = w.handle();
        let chest = u32::from(soulshale_data::block::ids::CHEST.default_state().0);
        for pos in CHESTS {
            ChunksWrite::load(w, world, pos.x >> 4, pos.z >> 4).unwrap();
            BlocksWrite::set(w, world, pos, chest, 0).unwrap();
            let item = format!("{{Items:[{{Slot:0b,id:\"minecraft:stone\",count:{n}}}]}}");
            BlocksWrite::merge_entity_nbt(w, world, pos, &item).unwrap();
        }
        status::OK
    });
    let world = worlds.world(index as usize).unwrap();
    world.level_mut().border.set_size(f64::from(1000 + n));
}

/// The state the world `index` has in its chests and its border.
fn read_state(server: &mut Server, index: u32) -> [u32; 3] {
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    let mut found = [0; 3];
    worlds.with_world(index, &mut |w| {
        let world = w.handle();
        for (pos, found) in CHESTS.into_iter().zip(&mut found) {
            ChunksWrite::load(w, world, pos.x >> 4, pos.z >> 4).unwrap();
            let nbt = BlocksRead::entity_nbt(w, world, pos).unwrap();
            *found = (1..=64)
                .find(|n| {
                    nbt.contains(&format!("count:{n},")) || nbt.contains(&format!("count:{n}}}"))
                })
                .unwrap_or(0);
        }
        status::OK
    });
    let border = worlds.world(index as usize).unwrap().level().border.size();
    found[2] = border.to_string().parse::<u32>().unwrap() - 1000;
    found
}

/// Opens the world `Gone` with the state 1, all of it saved.
fn prepared(name: &str, toml: &str) -> (PathBuf, Server, WorldHandle) {
    let (dir, mut server) = start(name, toml);
    server.set_pause_when_empty(0);
    let mut worlds = lent::LentWorlds::new(&mut server);
    worlds.lend();
    let gone = open_with_block(&mut worlds, 0);
    drop(worlds);
    write_state(&mut server, gone.index, 1);
    (dir, server, gone)
}

fn snapshot(server: &Server, world: WorldHandle, name: &str) -> Result<(), i32> {
    let copied = server.services().snapshot(&Caller::server(), world, name);
    copied.map_err(|e| e.code)
}

/// The folders of unfinished copies.
fn staged(dir: &Path) -> Vec<PathBuf> {
    let folder = dir.join("world").join(deleted::DIR);
    fs::read_dir(folder).map_or_else(|_| Vec::new(), |f| f.map(|e| e.unwrap().path()).collect())
}

fn folder(dir: &Path, name: &str) -> PathBuf {
    dir.join("world/dimensions/minecraft").join(name)
}

/// Ticks until the copy is among the chunk records, where the gate of [`HELD`] holds it.
fn step_until_held_back(dir: &Path, server: &mut Server) {
    let deadline = Instant::now() + WAIT;
    while !staged(dir).iter().any(|copy| copy.join("region").is_dir()) {
        assert!(Instant::now() < deadline, "the copy starts");
        server.step_once();
    }
}

fn copied_under_load(parallel: bool) {
    let toml = format!("[performance.tick]\nparallel-dimensions = {parallel}\n");
    let (dir, mut server, gone) = prepared(&format!("copy-{parallel}"), &toml);
    listen(&mut server);
    let services = server.services();
    fs::create_dir_all(folder(&dir, "files").join("region")).unwrap();
    for (name, code) in [
        ("gone", status::DENIED),
        ("world", status::DENIED),
        ("world_nether", status::DENIED),
        ("files", status::DENIED),
        ("../copy", status::INVALID_ARGUMENT),
    ] {
        assert_eq!(snapshot(&server, gone, name), Err(code), "{name}");
    }
    let main = handle(&services, WorldId(0));
    let uid = |server: &Server, w: WorldHandle| {
        let id = WorldId(u16::try_from(w.index).unwrap());
        server.global.world.dimensions.uid(id)
    };
    // The state changes in every tick, before, during and after the copy.
    let (asked, mut n) = (5, 1);
    let mut copying = false;
    // The count starts again at 1 when the copies take long.
    let mut again = false;
    let deadline = Instant::now() + WAIT;
    loop {
        let done = TOLD.lock().unwrap().len() == 2;
        if n > asked && done {
            break;
        }
        assert!(Instant::now() < deadline, "the copies end");
        again |= n == 60;
        n = n % 60 + 1;
        write_state(&mut server, gone.index, n);
        write_state(&mut server, 0, n);
        if n == asked && !copying {
            snapshot(&server, gone, "copy").unwrap();
            snapshot(&server, main, "main_copy").unwrap();
            assert_eq!(snapshot(&server, gone, "copy"), Err(status::DENIED));
            assert!(open(&services, "copy", 0).is_err());
            // Refused in the next global phase: the world goes on below.
            services.unload(&Caller::server(), gone, true).unwrap();
            copying = true;
        }
        server.step_once();
    }
    let mut told = std::mem::take(&mut *TOLD.lock().unwrap());
    told.sort();
    let fine = |from: &str, name: &str| (from.to_owned(), name.to_owned(), true, String::new());
    let want = [
        fine("minecraft:gone", "copy"),
        fine("minecraft:overworld", "main_copy"),
    ];
    assert_eq!(told, want);
    assert_eq!(staged(&dir), [] as [PathBuf; 0]);
    let last = n;
    // A server without Vanilla's data does not store the main world's: it has another one later.
    let seeds = [WorldId(0), WorldId(u16::try_from(gone.index).unwrap())]
        .map(|id| server.global.world.dimensions.seed(id));
    // The copies stay as they are whatever happens to the worlds they are of.
    for restarted in [false, true] {
        for (name, of, seed) in [("copy", gone, seeds[1]), ("main_copy", main, seeds[0])] {
            let copy = open_in(&server.services(), name, 0, environment::NORMAL).unwrap();
            server.step_until_loaded(WorldId(u16::try_from(copy.index).unwrap()));
            let [state, other, border] = read_state(&mut server, copy.index);
            assert!(
                (state >= asked || again) && state == other && state == border,
                "{name}: {state}, {other}, border {border}, asked at {asked}, now {last}"
            );
            let source = if restarted && of == gone {
                open_gone(&mut server)
            } else {
                of.index
            };
            assert_eq!(read_state(&mut server, source), [last; 3], "{name}");
            let of = handle(&server.services(), WorldId(u16::try_from(source).unwrap()));
            assert_ne!(uid(&server, copy), uid(&server, of), "{name}");
            let id = |w: WorldHandle| WorldId(u16::try_from(w.index).unwrap());
            let dims = &server.global.world.dimensions;
            let case = format!("{name}, restarted {restarted}");
            assert_eq!(dims.seed(id(copy)), seed, "{case}");
            assert_eq!(dims.generator(id(copy)), dims.generator(id(of)), "{case}");
        }
        server.shutdown();
        server = start_in(&dir, &toml);
        server.set_pause_when_empty(0);
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_copy_has_the_state_of_one_tick() {
    if own_process::is_own(module_path!(), "a_copy_has_the_state_of_one_tick") {
        copied_under_load(false);
    }
}

#[test]
fn a_copy_has_the_state_of_one_tick_with_parallel_worlds() {
    let name = "a_copy_has_the_state_of_one_tick_with_parallel_worlds";
    if own_process::is_own(module_path!(), name) {
        copied_under_load(true);
    }
}

/// A kill in the middle of a copy, a folder that takes its place meanwhile and a stop: nothing of
/// the copy is left, and the world it is of has all its changes.
#[test]
fn an_unfinished_copy_leaves_nothing() {
    let name = "an_unfinished_copy_leaves_nothing";
    if !own_process::is_own(module_path!(), name) {
        return;
    }
    let (dir, mut server, gone) = prepared("copy-ends", "");
    listen(&mut server);
    let region = folder(&dir, "gone/region");
    fs::create_dir_all(&region).unwrap();
    fs::write(region.join(HELD), "held").unwrap();

    let gate = soulshale_storage::region::gate(HELD);
    snapshot(&server, gone, "copy").unwrap();
    step_until_held_back(&dir, &mut server);
    let ((), _) = after_a_kill_with(&dir, "", |server| {
        let level = server.dir.join("world");
        assert!(!level.join("dimensions/minecraft/copy").exists());
        assert!(!level.join(deleted::DIR).exists());
    });
    // Somebody puts files there.
    fs::create_dir_all(folder(&dir, "copy").join("region")).unwrap();
    drop(gate);
    let deadline = Instant::now() + WAIT;
    while TOLD.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "the copy fails");
        server.step_once();
    }
    let told = std::mem::take(&mut *TOLD.lock().unwrap());
    assert!(told.len() == 1 && !told[0].2 && !told[0].3.is_empty());
    assert!(staged(&dir).is_empty() && !folder(&dir, "copy/data").exists());

    // Lets the copy go on once the server stops.
    let (held, holds) = std::sync::mpsc::channel();
    let frame = Arc::clone(server.frame());
    let hold = move || {
        let _gate = soulshale_storage::region::gate(HELD);
        held.send(()).unwrap();
        while !frame.operator.copies.stopping.load(Ordering::Relaxed) {
            soulshale_platform::thread::sleep(Duration::from_millis(1));
        }
    };
    let holder = soulshale_platform::thread::named("holder".to_owned()).spawn(hold);
    holds.recv().unwrap();
    snapshot(&server, gone, "late").unwrap();
    step_until_held_back(&dir, &mut server);
    write_state(&mut server, gone.index, 9);
    server.shutdown();
    holder.unwrap().join().unwrap();
    assert!(!folder(&dir, "late").exists());
    assert_eq!(staged(&dir), [] as [PathBuf; 0]);
    let mut server = start_in(&dir, "");
    let gone = open_gone(&mut server);
    assert_eq!(read_state(&mut server, gone), [9; 3]);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// Nobody can save all worlds together when a plugin keeps the players' data.
#[test]
fn no_copy_without_a_common_save() {
    let dir = new_dir("copy-unsupported");
    write_config(&dir, "");
    let mut server = start_with(&dir, true, |builder| {
        let files = Box::new(soulshale_storage::player_data::PlayerFilesProvider);
        builder.player_data(files).unwrap();
    })
    .unwrap();
    let main = handle(&server.services(), WorldId(0));
    assert_eq!(snapshot(&server, main, "copy"), Err(status::UNSUPPORTED));
    server.step_once();
    assert!(!folder(&dir, "copy").exists() && staged(&dir).is_empty());
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
