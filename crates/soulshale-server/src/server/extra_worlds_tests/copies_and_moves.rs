//! Copies of running worlds beside everything else that takes worlds away or leaves something
//! out of their files: unloads, moves, deletes, backups, chunks saved from their first change on.

use soulshale_base::ChunkPos;
use soulshale_storage::region::RegionFile;

use super::super::leaving_worlds::leaving;
use super::super::new_world_files::CREATOR;
use super::super::travel::on;
use super::*;

const TOML: &str = "[storage]\nworld-format = \"anvil\"\n";
const ARENA: WorldCreator<'static> = WorldCreator {
    generator: "flat",
    generator_settings: r#"{"layers":[{"block":"bedrock","height":1},{"block":"sand","height":3}]}"#,
    ..CREATOR
};
/// Both are saved from their first change on; only the second one changes.
const UNSAVED: ChunkPos = ChunkPos::new(6, 2);
const CHANGED: ChunkPos = ChunkPos::new(10, 2);

fn id(world: WorldHandle) -> WorldId {
    WorldId(u16::try_from(world.index).unwrap())
}

/// The blocks from the bottom up in `chunk` of the world, loaded for it.
fn column(server: &mut Server, world: WorldHandle, chunk: ChunkPos) -> [String; 5] {
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    let mut found = None;
    worlds.with_world(world.index, &mut |w| {
        let world = w.handle();
        ChunksWrite::load(w, world, chunk.x, chunk.z).unwrap();
        found = Some([-64, -63, -62, -61, -60].map(|y| {
            let at = soulshale_abi::BlockPos {
                x: chunk.x * 16,
                y,
                z: chunk.z * 16,
            };
            let state = u16::try_from(BlocksRead::get(w, world, at).unwrap()).unwrap();
            let state = soulshale_data::block::BlockState(state);
            state.block().name().to_owned()
        }));
        status::OK
    });
    found.unwrap()
}

/// The world `name` has its own layers in the chunk no save took, and the block set in the other.
fn assert_whole(server: &mut Server, name: &str) -> WorldHandle {
    let services = server.services();
    let world = open_in(&services, name, 0, environment::NORMAL).unwrap();
    server.step_until_loaded(id(world));
    let sand = "minecraft:sand";
    let layers = ["minecraft:bedrock", sand, sand, sand];
    for (chunk, top) in [
        (UNSAVED, "minecraft:air"),
        (CHANGED, "minecraft:gold_block"),
    ] {
        let found = column(server, world, chunk);
        assert!(found[..4] == layers && found[4] == top, "{name}: {found:?}");
    }
    world
}

fn unload(server: &mut Server, world: WorldHandle) {
    let services = server.services();
    services.unload(&Caller::server(), world, true).unwrap();
    server.step_until_unloaded(id(world));
}

fn has(dir: &Path, name: &str, chunk: ChunkPos) -> bool {
    let file = folder(dir, name).join("region/r.0.0.mca");
    let region = RegionFile::open(&file, false).unwrap();
    region.is_some_and(|region| region.contains(chunk))
}

/// Nobody takes a world of the copy away while it is written, other worlds may go. The copy and
/// the world itself are whole under every name they get, also where no save took a chunk.
#[test]
fn copies_and_moves_keep_worlds_whole() {
    let name = "copies_and_moves_keep_worlds_whole";
    if !own_process::is_own(module_path!(), name) {
        return;
    }
    let (dir, mut server) = start("copy-moves", TOML);
    server.set_pause_when_empty(0);
    listen(&mut server);
    let services = server.services();
    let caller = Caller::server();
    let moved = |from: &str, to: &str| {
        let moved = services.move_world(&caller, from, to);
        moved.map_err(|e| e.code)
    };
    let deleted = |name: &str| services.delete_world(&caller, name).map_err(|e| e.code);
    let mut worlds = lent::LentWorlds::new(&mut server);
    worlds.lend();
    let arena = worlds.open_world(&ARENA, true).unwrap();
    drop(worlds);
    let arena = handle(&services, WorldId(u16::try_from(arena).unwrap()));
    let spare = open_in(&services, "spare", 0, environment::NORMAL).unwrap();
    server.step_until_loaded(id(spare));
    unload(&mut server, spare);
    let mut worlds = lent::LentWorlds::new(&mut server);
    worlds.lend();
    worlds.with_world(arena.index, &mut |w| {
        let world = w.handle();
        for chunk in [UNSAVED, CHANGED] {
            ChunksWrite::load(w, world, chunk.x, chunk.z).unwrap();
            assert!(ChunksWrite::save_from_first_change(w, world, chunk.x, chunk.z).unwrap());
        }
        let gold = soulshale_data::block::ids::GOLD_BLOCK.default_state().0;
        let at = soulshale_abi::BlockPos {
            x: CHANGED.x * 16,
            y: -60,
            z: CHANGED.z * 16,
        };
        BlocksWrite::set(w, world, at, u32::from(gold), 0).unwrap();
        status::OK
    });
    drop(worlds);
    for chunk in [UNSAVED, CHANGED] {
        on(&mut server, id(arena), |w| {
            w.level_mut().set_chunk_forced(chunk, true)
        });
    }
    let uid = server.global.world.dimensions.uid(id(arena));

    let region = folder(&dir, "arena/region");
    fs::create_dir_all(&region).unwrap();
    fs::write(region.join(HELD), "held").unwrap();
    let gate = soulshale_storage::region::gate(HELD);
    snapshot(&server, arena, "copy").unwrap();
    for again in [false, true] {
        if again {
            step_until_held_back(&dir, &mut server);
        }
        for (from, to) in [("arena", "x"), ("copy", "x"), ("spare", "copy")] {
            assert_eq!(moved(from, to), Err(status::DENIED), "{from} to {to}");
        }
        for name in ["arena", "copy"] {
            assert_eq!(deleted(name), Err(status::DENIED), "{name}");
        }
    }
    moved("spare", "other").unwrap();
    deleted("other").unwrap();
    // It waits for the copy, and gets it whole or not at all.
    assert!(server.start_backup(None).is_ok());
    drop(gate);
    let deadline = Instant::now() + WAIT;
    while TOLD.lock().unwrap().is_empty() || server.backup_running() {
        assert!(Instant::now() < deadline, "the copy and the backup end");
        server.step_once();
    }
    let told = std::mem::take(&mut *TOLD.lock().unwrap());
    assert!(told[0].2, "{told:?}");
    fs::remove_file(region.join(HELD)).unwrap();
    fs::remove_file(folder(&dir, "copy/region").join(HELD)).unwrap();
    assert!(!has(&dir, "copy", UNSAVED) && has(&dir, "copy", CHANGED));

    let copy = assert_whole(&mut server, "copy");
    let copy_uid = server.global.world.dimensions.uid(id(copy));
    assert_ne!(copy_uid, uid);
    unload(&mut server, copy);
    unload(&mut server, arena);
    assert!(!has(&dir, "arena", UNSAVED) && has(&dir, "arena", CHANGED));
    // The copy takes the place of its original.
    moved("arena", "kept").unwrap();
    moved("copy", "arena").unwrap();
    for restarted in [false, true] {
        for (name, uid) in [("kept", uid), ("arena", copy_uid)] {
            let world = assert_whole(&mut server, name);
            let dims = &server.global.world.dimensions;
            assert_eq!(dims.uid(id(world)), uid, "{name}");
        }
        server.shutdown();
        if restarted {
            break;
        }
        server = start_in(&dir, TOML);
        server.set_pause_when_empty(0);
    }
    let _ = fs::remove_dir_all(&dir);
}

/// A world that is leaving is not copied any more. The copy of another one starts once it has
/// left: the rest of the leaving world is written first, and nobody who opens it waits for the copy.
#[test]
fn a_copy_waits_for_leaving_worlds() {
    let (dir, mut server, gone, release) = leaving("copy-leaving", "");
    let main = handle(&server.services(), WorldId(0));
    let dims = server.global.world.dimensions.clone();
    assert_eq!(snapshot(&server, gone, "late"), Err(status::NOT_FOUND));
    snapshot(&server, main, "copy").unwrap();
    for _ in 0..20 {
        server.step_once();
    }
    assert!(dims.copies_worlds() && staged(&dir).is_empty());
    let again = open(&server.services(), "Gone", world_create_flag::EXISTING).unwrap();
    assert!(!dims.is_loaded(id(again)), "it still leaves");
    drop(release);
    let deadline = Instant::now() + WAIT;
    while dims.copies_worlds() || !dims.is_loaded(id(again)) {
        assert!(Instant::now() < deadline, "the copy ends, the world opens");
        server.step_once();
    }
    assert!(folder(&dir, "copy").join("level.dat").is_file());
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// A copy that still waits for a leaving world when the server stops leaves nothing.
#[test]
fn a_stop_ends_a_copy_that_waits() {
    let (dir, mut server, _gone, release) = leaving("copy-waiting-stop", "");
    let main = handle(&server.services(), WorldId(0));
    snapshot(&server, main, "copy").unwrap();
    for _ in 0..5 {
        server.step_once();
    }
    drop(release);
    server.shutdown();
    assert!(!folder(&dir, "copy").exists() && staged(&dir).is_empty());
    let _ = fs::remove_dir_all(&dir);
}
