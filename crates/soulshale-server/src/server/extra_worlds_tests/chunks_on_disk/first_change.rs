//! `chunks.save_from_first_change`: what happens in a chunk that no save took before is there after
//! a kill of the server, and a chunk without a change is in no file.

use super::*;
use soulshale_base::BlockPos;
use soulshale_storage::region::RegionFile;

/// Lit by a block in the chunk beside it, in no other way changed.
const LIT: ChunkPos = ChunkPos::new(2, 2);
const LAMP: ChunkPos = ChunkPos::new(1, 2);
/// Each changed in one way.
const BLOCK: ChunkPos = ChunkPos::new(6, 2);
const CHEST: ChunkPos = ChunkPos::new(10, 2);
const ITEM: ChunkPos = ChunkPos::new(14, 2);
const MOB: ChunkPos = ChunkPos::new(18, 2);
/// Where the mob comes from.
const STABLE: ChunkPos = ChunkPos::new(17, 2);
const WATCHED: [ChunkPos; 5] = [LIT, BLOCK, CHEST, ITEM, MOB];

/// Loads `chunk` to stay; whether it is saved only from its first change on.
fn make(server: &mut Server, chunk: ChunkPos) -> bool {
    let answer = plugin(server, |w, world| {
        w.load(world, chunk.x, chunk.z).unwrap();
        ChunksWrite::save_from_first_change(w, world, chunk.x, chunk.z).unwrap()
    });
    hold(server, chunk, true);
    answer
}

/// `/save-all flush`.
fn save_flushed(server: &mut Server) {
    let (done, result) = std::sync::mpsc::channel();
    let then = Box::new(move |ok: std::result::Result<(), _>| done.send(ok.is_ok()).unwrap());
    server.save_everything(true, true, Some(then));
    let deadline = Instant::now() + WAIT;
    loop {
        if let Ok(ok) = result.try_recv() {
            assert!(ok, "the save says it is not complete");
            assert!(server.global.world.level.writer().publish_now());
            return;
        }
        assert!(Instant::now() < deadline, "the save waits");
        server.step_once();
    }
}

fn stored(dir: &Path, chunk: ChunkPos) -> bool {
    let file = dir.join("world/dimensions/minecraft/lobby/region/r.0.0.mca");
    let region = RegionFile::open(&file, false).unwrap();
    region.is_some_and(|region| region.contains(chunk))
}

fn run(server: &mut Server, command: &str) {
    server.run_console_command(&format!("execute in minecraft:lobby run {command}"));
}

fn at(chunk: ChunkPos) -> String {
    let at = block_of(chunk);
    format!("{} {} {}", at.x, at.y, at.z)
}

/// The kinds of the entities in `chunk`.
fn kinds(server: &mut Server, chunk: ChunkPos) -> Vec<String> {
    let lobby = lobby(server);
    on(server, lobby, |w| {
        let store = &w.entities().store;
        let here = store.ids().filter_map(|id| store.get(id));
        here.filter(|e| (e.section().x, e.section().z) == (chunk.x, chunk.z))
            .map(|e| e.kind().name().to_owned())
            .collect()
    })
}

#[test]
fn only_changed_chunks_are_saved_and_with_all_that_changed() {
    let toml = format!("[storage]\nworld-format = \"anvil\"\n\n{LOBBY}");
    let (dir, mut server) = start("first-change", &toml);
    server.set_pause_when_empty(0);
    // Before the chunks beside them, which would load them too: only a new chunk can wait.
    for chunk in WATCHED {
        assert!(make(&mut server, chunk), "{chunk:?} is new");
    }
    for chunk in [LAMP, STABLE] {
        hold(&mut server, chunk, true);
    }
    save_flushed(&mut server);
    for chunk in WATCHED {
        assert!(!stored(&dir, chunk), "{chunk:?} did not change");
        assert!(on_disk(&mut server, chunk), "{chunk:?} did not change");
    }

    run(&mut server, &format!("setblock {} glass", at(BLOCK)));
    let items = "{Items:[{Slot:0b,id:\"minecraft:diamond\",count:3}]}";
    run(&mut server, &format!("setblock {} chest{items}", at(CHEST)));
    // It never despawns: the light below may take more ticks than an item lives.
    let item = "{Item:{id:\"minecraft:diamond\",count:3},NoGravity:1b,Age:-32768s}";
    run(&mut server, &format!("summon item {} {item}", at(ITEM)));
    // Before the next step: from there on the server's own saves may write them.
    for chunk in [BLOCK, CHEST, ITEM] {
        assert!(!on_disk(&mut server, chunk), "{chunk:?} changed");
    }
    summon_stand(&mut server, STABLE);
    // The border block of the chunk beside it.
    let lamp = BlockPos::new(LAMP.x * 16 + 15, 100, LAMP.z * 16 + 8);
    run(
        &mut server,
        &format!("setblock {} {} {} glowstone", lamp.x, lamp.y, lamp.z),
    );
    let lobby = lobby(&server);
    let lit = BlockPos::new(LIT.x * 16, 100, LIT.z * 16 + 8);
    let deadline = Instant::now() + WAIT;
    while on(&mut server, lobby, |w| w.level_mut().light(lit).1) != 14 {
        assert!(Instant::now() < deadline, "the light comes over");
        server.step_once();
    }
    on(&mut server, lobby, |w| {
        let store = &mut w.entities_mut().store;
        let stand = store.ids().find(|&id| {
            let section = store.get(id).unwrap().section();
            (section.x, section.z) == (STABLE.x, STABLE.z)
        });
        let to = block_of(MOB);
        let mut stand = store.get_mut(stand.unwrap()).unwrap();
        stand.set_pos(Vec3::new(f64::from(to.x), 101.0, f64::from(to.z)));
    });
    assert!(!on_disk(&mut server, MOB), "the mob came");
    save_flushed(&mut server);
    assert!(!stored(&dir, LIT), "light alone");
    assert!(on_disk(&mut server, LIT), "light alone");

    let killed = new_dir("first-change-killed");
    copy_all(&dir, &killed);
    server.shutdown();
    assert!(!stored(&dir, LIT), "after the stop");

    let mut after = start_in(&killed, &toml);
    after.set_pause_when_empty(0);
    for chunk in WATCHED {
        // Also the one without a record: it is loaded since the start.
        assert!(!make(&mut after, chunk), "{chunk:?} is loaded already");
    }
    let light = on(&mut after, lobby, |w| w.level_mut().light(lit).1);
    assert_eq!(light, 14, "the light of the saved lamp comes over again");
    let glass = u32::from(soulshale_data::block::ids::GLASS.default_state().0);
    let block = plugin(&mut after, |w, world| {
        BlocksRead::get(w, world, block_of(BLOCK)).unwrap()
    });
    assert_eq!(block, glass);
    let chest = on(&mut after, lobby, |w| {
        let at = block_of(CHEST);
        let at = BlockPos::new(at.x, at.y, at.z);
        w.level_mut()
            .block_entity_nbt(at)
            .map(|nbt| format!("{nbt:?}"))
    });
    assert!(chest.unwrap().contains("minecraft:diamond"));
    assert_eq!(kinds(&mut after, ITEM), ["minecraft:item"]);
    assert_eq!(kinds(&mut after, MOB), ["minecraft:armor_stand"]);
    after.shutdown();
    for dir in [&dir, &killed] {
        let _ = fs::remove_dir_all(dir);
    }
}

/// A command generates a chunk and the next one changes it before a plugin's task asks, all in one
/// tick: the change stays.
#[test]
fn a_change_in_the_tick_of_the_generation_is_saved() {
    let toml = format!("[storage]\nworld-format = \"anvil\"\n\n{LOBBY}");
    let (dir, mut server) = start("first-change-same-tick", &toml);
    server.set_pause_when_empty(0);
    let item = "{Item:{id:\"minecraft:diamond\",count:3},NoGravity:1b}";
    let changes = [
        (LIT, None),
        (BLOCK, Some(format!("setblock {} glass", at(BLOCK)))),
        (ITEM, Some(format!("summon item {} {item}", at(ITEM)))),
    ];
    for (chunk, change) in &changes {
        let corner = format!("{} {}", chunk.x * 16, chunk.z * 16);
        run(&mut server, &format!("forceload add {corner}"));
        if let Some(change) = change {
            run(&mut server, change);
        }
        let waits = plugin(&mut server, |w, world| {
            ChunksWrite::save_from_first_change(w, world, chunk.x, chunk.z).unwrap()
        });
        assert_eq!(waits, change.is_none(), "{chunk:?}");
    }
    save_flushed(&mut server);
    for (chunk, change) in &changes {
        assert_eq!(stored(&dir, *chunk), change.is_some(), "{chunk:?}");
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
