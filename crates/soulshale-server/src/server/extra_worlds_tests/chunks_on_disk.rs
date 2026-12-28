//! `chunks.on_disk`: whether everything that changed in a chunk survives a kill of the server.

use super::travel::on;
use super::unload_transfers::copy_all;
use super::*;
use soulshale_abi::Uuid;
use soulshale_abi::chunks::{chunk_limits, chunk_state};
use soulshale_base::{ChunkPos, Vec3};
use soulshale_game::hooks::{
    DamageReductions, DamageWorld, DamagedBy, Event, EventKind, GameHooks, HookWorld,
};
use soulshale_plugin_host::GlobalWorlds as _;
use soulshale_plugin_host::api::{BlocksRead, BlocksWrite, ChunksRead, ChunksWrite, Result, World};

mod first_change;
mod save_marks;

/// A void world: no mob or block changes on its own.
const LOBBY: &str = "[extra-worlds.lobby]\ngenerator = \"void\"\n";
/// The chunks the test changes, in regions of their own.
const PLOT: ChunkPos = ChunkPos::new(2, 2);
const FULL_DISK: ChunkPos = ChunkPos::new(40, 40);
/// Never generated.
const UNTOUCHED: ChunkPos = ChunkPos::new(500, 500);

fn lobby(server: &Server) -> WorldId {
    let dimensions = &server.global.world.dimensions;
    dimensions.world("minecraft:lobby").unwrap()
}

/// Runs `f` as a plugin's callback on the lobby.
fn plugin<R>(server: &mut Server, f: impl FnOnce(&mut dyn World, WorldHandle) -> R) -> R {
    let index = u32::try_from(lobby(server).index()).unwrap();
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    let (mut f, mut done) = (Some(f), None);
    worlds.with_world(index, &mut |w| {
        let world = w.handle();
        done = f.take().map(|f| f(w, world));
        status::OK
    });
    done.unwrap()
}

fn ask(server: &mut Server, chunks: &[i64], answers: usize) -> Result<Vec<bool>> {
    plugin(server, |w, world| {
        let mut out = vec![7; answers];
        ChunksRead::on_disk(w, world, chunks, &mut out)?;
        assert!(out.iter().all(|&b| b < 2));
        Ok(out.into_iter().map(|b| b == 1).collect())
    })
}

fn on_disk(server: &mut Server, chunk: ChunkPos) -> bool {
    ask(server, &[chunk.as_long()], 1).unwrap()[0]
}

/// Ticks and saves until `chunk` is on the disk. The steps of a test leave no time for the save
/// rounds that write entities on a server. Each save ends before the next one starts: its records
/// would replace those still on their way to the disk, again and again where a step is fast.
#[track_caller]
fn until_on_disk(server: &mut Server, chunk: ChunkPos) {
    let deadline = Instant::now() + WAIT;
    while !on_disk(server, chunk) {
        assert!(Instant::now() < deadline, "{chunk:?} gets on the disk");
        let (done, saved) = std::sync::mpsc::channel();
        let then = Box::new(move |_: std::result::Result<(), _>| {
            let _ = done.send(());
        });
        server.save_everything(false, true, Some(then));
        while saved.try_recv().is_err() {
            assert!(Instant::now() < deadline, "the save ends");
            server.step_once();
        }
    }
}

/// Loads `chunk` with its entities and keeps it loaded.
fn hold(server: &mut Server, chunk: ChunkPos, held: bool) {
    let lobby = lobby(server);
    on(server, lobby, |w| {
        w.level_mut().set_chunk_forced(chunk, held)
    });
    for _ in 0..5 {
        server.step_once();
    }
}

fn block_of(chunk: ChunkPos) -> soulshale_abi::BlockPos {
    soulshale_abi::BlockPos {
        x: chunk.x * 16 + 8,
        y: 100,
        z: chunk.z * 16 + 8,
    }
}

fn set_glass(server: &mut Server, chunk: ChunkPos) {
    let glass = u32::from(soulshale_data::block::ids::GLASS.default_state().0);
    let mode = soulshale_abi::blocks::set_mode::NO_PHYSICS;
    plugin(server, |w, world| {
        BlocksWrite::set(w, world, block_of(chunk), glass, mode).unwrap();
    });
}

fn summon_stand(server: &mut Server, chunk: ChunkPos) {
    let at = block_of(chunk);
    server.run_console_command(&format!(
        "execute in minecraft:lobby run summon minecraft:armor_stand {} 101 {} {{NoGravity:1b}}",
        at.x, at.z
    ));
}

fn stands(server: &mut Server) -> usize {
    let lobby = lobby(server);
    on(server, lobby, |w| w.entities().store.ids().count())
}

/// A block, then an entity alone: 0 from the change on, 1 once a server killed then has it.
#[test]
fn a_chunk_on_the_disk_survives_a_kill() {
    for format in ["anvil", "soulshale"] {
        let toml = format!("[storage]\nworld-format = \"{format}\"\n\n{LOBBY}");
        let (dir, mut server) = start(&format!("on-disk-{format}"), &toml);
        server.set_pause_when_empty(0);
        hold(&mut server, PLOT, true);
        until_on_disk(&mut server, PLOT);

        set_glass(&mut server, PLOT);
        assert!(!on_disk(&mut server, PLOT), "{format}: a block changed");
        until_on_disk(&mut server, PLOT);

        summon_stand(&mut server, PLOT);
        assert!(!on_disk(&mut server, PLOT), "{format}: an entity came");
        until_on_disk(&mut server, PLOT);

        let killed = new_dir(&format!("on-disk-{format}-killed"));
        copy_all(&dir, &killed);
        // The next change takes the answer back for the next call.
        summon_stand(&mut server, PLOT);
        assert!(!on_disk(&mut server, PLOT), "{format}: one more entity");
        server.shutdown();

        let mut after = start_in(&killed, &toml);
        after.set_pause_when_empty(0);
        hold(&mut after, PLOT, true);
        let glass = u32::from(soulshale_data::block::ids::GLASS.default_state().0);
        let block = plugin(&mut after, |w, world| {
            BlocksRead::get(w, world, block_of(PLOT)).unwrap()
        });
        assert_eq!((block, stands(&mut after)), (glass, 1), "{format}");
        after.shutdown();
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&killed);
    }
}

/// The file of a chunk's entities cannot be written: never 1 until it is, also after the chunk
/// unloaded.
#[test]
fn a_failed_write_is_never_on_the_disk() {
    for format in ["anvil", "soulshale"] {
        let toml = format!("[storage]\nworld-format = \"{format}\"\n\n{LOBBY}");
        let (dir, mut server) = start(&format!("on-disk-failed-{format}"), &toml);
        server.set_pause_when_empty(0);
        hold(&mut server, FULL_DISK, true);
        until_on_disk(&mut server, FULL_DISK);
        let (x, z) = FULL_DISK.region();
        let extension = if format == "anvil" { "mca" } else { "swr" };
        let blocked = dir.join(format!(
            "world/dimensions/minecraft/lobby/entities/r.{x}.{z}.{extension}"
        ));
        fs::create_dir_all(&blocked).unwrap();

        summon_stand(&mut server, FULL_DISK);
        server.save_everything(false, true, None);
        for _ in 0..50 {
            server.step_once();
            assert!(!on_disk(&mut server, FULL_DISK), "{format}: refused");
        }
        hold(&mut server, FULL_DISK, false);
        plugin(&mut server, |w, world| {
            ChunksWrite::unload(w, world, FULL_DISK.x, FULL_DISK.z, true).unwrap();
        });
        for _ in 0..50 {
            server.step_once();
            assert!(!on_disk(&mut server, FULL_DISK), "{format}: unloaded");
        }
        let state = plugin(&mut server, |w, world| {
            ChunksRead::state(w, world, FULL_DISK.x, FULL_DISK.z).unwrap()
        });
        assert_eq!(state, chunk_state::UNLOADED, "{format}");

        fs::remove_dir(&blocked).unwrap();
        until_on_disk(&mut server, FULL_DISK);
        assert!(blocked.is_file(), "{format}");
        server.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn each_chunk_gets_its_answer_within_the_limits() {
    let (dir, mut server) = start("on-disk-limits", LOBBY);
    server.set_pause_when_empty(0);
    hold(&mut server, PLOT, true);
    until_on_disk(&mut server, PLOT);
    set_glass(&mut server, PLOT);
    let chunks = [UNTOUCHED.as_long(), PLOT.as_long(), UNTOUCHED.as_long()];
    assert_eq!(ask(&mut server, &chunks, 3).unwrap(), [true, false, true]);
    assert_eq!(ask(&mut server, &[], 0).unwrap(), [] as [bool; 0]);

    let most = chunk_limits::MAX_ON_DISK_BATCH as usize;
    let many = vec![UNTOUCHED.as_long(); most + 1];
    assert!(ask(&mut server, &many[..most], most).is_ok());
    let mut refused = |chunks: &[i64], answers| ask(&mut server, chunks, answers).unwrap_err().code;
    assert_eq!(refused(&many, most + 1), status::LIMIT);
    assert_eq!(refused(&chunks, 2), status::INVALID_ARGUMENT);
    let outside = ChunkPos::new(i32::MAX, 0).as_long();
    assert_eq!(refused(&[outside], 1), status::INVALID_ARGUMENT);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// Listens to every event and lets it go on; takes one item off a stack that gets hurt.
struct TakesOne;

impl GameHooks for TakesOne {
    fn wants(&self, _: EventKind) -> bool {
        true
    }

    fn event(&self, _: HookWorld<'_>, _: &mut Event) {}

    fn entity_damage(
        &self,
        world: DamageWorld<'_>,
        entity: u128,
        _: &str,
        _: &str,
        amount: f32,
        _: &DamageReductions,
        _: &DamagedBy,
    ) -> Option<f32> {
        let DamageWorld::Split(_, entities) = world else {
            panic!("the item's tick lends the entities");
        };
        let id = entities.store.by_uuid(entity).unwrap();
        entities.item_mut(id).unwrap().stack.count -= 1;
        Some(amount)
    }
}

/// What lies still changes nothing, also where its tick works on a copy: an item while plugins
/// listen to its events, a trident and an arrow in a block. What a tick, a handler or anybody
/// else changes of the stack does.
#[test]
fn a_chunk_with_resting_items_stays_on_the_disk() {
    const ITEM: u128 = 0xA1;
    let (dir, mut server) = start("on-disk-resting", LOBBY);
    server.set_pause_when_empty(0);
    hold(&mut server, PLOT, true);
    set_glass(&mut server, PLOT);
    let lobby = lobby(&server);
    let at = block_of(PLOT);
    on(&mut server, lobby, |w| {
        let level = w.level_mut();
        level.set_hooks(Arc::new(TakesOne));
        for (uuid, y, data) in [
            (
                ITEM,
                101.0,
                r#"id:"minecraft:item",Age:-32768s,Item:{id:"minecraft:diamond",count:10}"#,
            ),
            (
                0xA2,
                100.9,
                r#"id:"minecraft:trident",life:-32768s,inGround:1b"#,
            ),
            (
                0xA3,
                100.9,
                r#"id:"minecraft:arrow",life:-32768s,inGround:1b"#,
            ),
        ] {
            let nbt = format!("{{{data},Pos:[{}.5d,{y}d,{}.5d]}}", at.x, at.z);
            let nbt = soulshale_nbt::snbt::parse_compound(&nbt).unwrap();
            assert!(level.load_entity(nbt.with("UUID", soulshale_nbt::Tag::uuid(uuid))));
        }
    });
    let item = |server: &mut Server, f: &dyn Fn(&mut soulshale_game::item_entity::ItemData)| {
        on(server, lobby, |w| {
            let entities = w.entities_mut();
            let id = entities.store.by_uuid(ITEM).unwrap();
            let item = entities.item_mut(id).unwrap();
            f(item);
            (item.stack.count, item.tick_count)
        })
    };
    let rests = |server: &mut Server, count: i32| {
        // In few ticks: the entities do not live for ever.
        let deadline = Instant::now() + WAIT;
        while !on_disk(server, PLOT) {
            assert!(Instant::now() < deadline, "it gets on the disk");
            server.save_everything(false, true, None);
            for _ in 0..5 {
                server.step_once();
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let before = item(server, &|_| {});
        for _ in 0..30 {
            server.step_once();
            assert!(on_disk(server, PLOT), "nothing changed");
            let cut = on(server, lobby, |w| w.entities().cut_chunks());
            assert!(cut.is_empty(), "{cut:?}");
        }
        let after = item(server, &|_| {});
        assert_eq!((before.0, after.0), (count, count));
        assert!(after.1 >= before.1 + 30, "it ticks");
        assert_eq!(on(server, lobby, |w| w.entities().store.ids().count()), 3);
    };
    rests(&mut server, 10);

    item(&mut server, &|item| item.stack.count = 7);
    for _ in 0..3 {
        server.step_once();
        assert!(!on_disk(&mut server, PLOT), "changed before the tick");
    }
    // Every cut is compared with a full one in tests.
    rests(&mut server, 7);

    item(&mut server, &|item| item.fire_ticks = 20);
    assert!(on_disk(&mut server, PLOT), "no item changed yet");
    server.step_once();
    assert_eq!(item(&mut server, &|_| {}).0, 6);
    assert!(!on_disk(&mut server, PLOT), "a handler changed it");
    rests(&mut server, 6);
    server.shutdown();

    let mut after = start_in(&dir, LOBBY);
    after.set_pause_when_empty(0);
    hold(&mut after, PLOT, true);
    assert_eq!(item(&mut after, &|_| {}).0, 6);
    after.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// What the marks of a journal cut do not tell: a plugin's write without items, entities a step
/// has out of the world, and an entity that only crossed a chunk nobody loaded.
#[test]
fn no_answer_comes_too_early() {
    let (dir, mut server) = start("on-disk-early", LOBBY);
    server.set_pause_when_empty(0);
    hold(&mut server, PLOT, true);
    until_on_disk(&mut server, PLOT);
    summon_stand(&mut server, PLOT);
    until_on_disk(&mut server, PLOT);

    let lobby = lobby(&server);
    let stand = on(&mut server, lobby, |w| {
        let store = &w.entities().store;
        let id = store.ids().next().unwrap();
        (id, store.get(id).unwrap().uuid())
    });
    plugin(&mut server, |w, _| w.wrote(Uuid::from_u128(stand.1)));
    assert!(!on_disk(&mut server, PLOT), "a plugin's write");
    until_on_disk(&mut server, PLOT);

    let lent = on(&mut server, lobby, |w| {
        let level = w.level_mut();
        let entities = level.lend_entities();
        let answers = level.chunks_on_disk(&[PLOT, UNTOUCHED]);
        level.return_entities(entities);
        answers
    });
    assert_eq!(lent, [false, false], "a step has the entities");
    assert!(on_disk(&mut server, PLOT));

    let mut go = |to: ChunkPos| {
        let at = block_of(to);
        on(&mut server, lobby, |w| {
            let mut stand = w.entities_mut().store.get_mut(stand.0).unwrap();
            stand.set_pos(Vec3::new(f64::from(at.x), 101.0, f64::from(at.z)));
        });
        on_disk(&mut server, UNTOUCHED)
    };
    assert!(!go(UNTOUCHED), "it is there now");
    assert!(go(PLOT), "it only passed");
    assert!(!on_disk(&mut server, PLOT));
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
