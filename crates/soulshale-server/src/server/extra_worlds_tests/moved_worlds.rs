//! Extra worlds plugins give another name: whole under exactly one of them, whatever happens.

use soulshale_abi::BlockPos;
use soulshale_base::ChunkPos;
use soulshale_plugin_host::GlobalWorlds as _;
use soulshale_plugin_host::api::{BlocksRead, BlocksWrite, ChunksWrite};
use soulshale_storage::level_dat::LevelData;
use soulshale_storage::trim::{DIR, trash};

use super::super::chosen_chunks::{aside, let_go};
use super::*;

const EDITOR: &str = "editor";
const UUIDS: &str = "soulshale-world-uuids.json";
const NOTE: &str = "world/soulshale/world-move.json";
/// The chunk whose block a trim takes, and the one whose block stays.
const TRIMMED: BlockPos = BlockPos {
    x: 648,
    y: 100,
    z: 648,
};
const KEPT: BlockPos = BlockPos {
    x: 1160,
    y: 100,
    z: 1160,
};

fn move_world(services: &crate::plugins::Services, name: &str, to: &str) -> Result<(), i32> {
    let moved = services.move_world(&Caller::server(), name, to);
    moved.map_err(|e| e.code)
}

fn id(world: WorldHandle) -> WorldId {
    WorldId(u16::try_from(world.index).unwrap())
}

/// The block at `pos`, its chunk loaded for it, after setting it to `block`.
fn block(server: &mut Server, world: WorldHandle, pos: BlockPos, block: Option<u32>) -> u32 {
    let mut found = 0;
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    worlds.with_world(world.index, &mut |w| {
        let world = w.handle();
        ChunksWrite::load(w, world, pos.x >> 4, pos.z >> 4).unwrap();
        if let Some(block) = block {
            let mode = soulshale_abi::blocks::set_mode::NO_PHYSICS;
            BlocksWrite::set(w, world, pos, block, mode).unwrap();
        }
        found = BlocksRead::get(w, world, pos).unwrap();
        status::OK
    });
    found
}

fn gold() -> u32 {
    let gold = soulshale_data::block::ids::GOLD_BLOCK;
    u32::from(gold.default_state().0)
}

/// A world that is moved, and what has to stay the same.
struct Moved {
    dir: PathBuf,
    /// Its folder is one of its own.
    own: bool,
    uid: u128,
    seed: Option<i64>,
    run: String,
    generator: soulshale_storage::level_dat::GeneratorRecord,
}

impl Moved {
    fn folder(&self, name: &str) -> PathBuf {
        if self.own {
            self.dir.join(name)
        } else {
            self.dir.join("world/dimensions/minecraft").join(name)
        }
    }

    /// Creates the world `arena`: a block in it, another one in the undo store of a trim, a UUID
    /// it has from before Soulshale read Paper's.
    fn create(dir: &Path, server: &mut Server, own: bool) -> Moved {
        const UID: u128 = 0xA7E4;
        let services = server.services();
        let mut moved = Moved {
            dir: dir.to_path_buf(),
            own,
            uid: UID,
            seed: None,
            run: String::new(),
            generator: soulshale_storage::level_dat::GeneratorRecord::default(),
        };
        let folder = moved.folder("arena");
        if own {
            let keys = ("minecraft:arena", "minecraft:overworld");
            let air = serde_json::json!({
                "type": "minecraft:flat",
                "settings": { "layers": [], "biome": "minecraft:the_void" },
            });
            crate::world_setup::WorldGen::create_single(
                &folder,
                keys,
                Some(&air),
                7,
                (false, false),
            )
            .unwrap();
            LevelData::new("arena").write(&folder).unwrap();
        }
        let first = load(server, &services, "arena", environment::NORMAL);
        let paper = server.global.world.dimensions.uid(id(first));
        unload(server, &services, first);
        let [uuid, paper] = [UID, paper].map(|u| soulshale_protocol::types::Uuid(u).to_string());
        let kept = serde_json::json!({
            "worlds": { "minecraft:arena": { "uuid": uuid, "paper": paper } },
        });
        for place in [dir.join("world"), folder.clone()] {
            fs::write(place.join(UUIDS), kept.to_string()).unwrap();
            if !own {
                break;
            }
        }

        let world = load(server, &services, "arena", environment::NORMAL);
        assert_eq!(server.global.world.dimensions.uid(id(world)), UID);
        moved.seed = server.global.world.dimensions.seed(id(world));
        for pos in [TRIMMED, KEPT] {
            assert_eq!(block(server, world, pos, Some(gold())), gold());
        }
        let trimmed = ChunkPos::new(TRIMMED.x >> 4, TRIMMED.z >> 4);
        let_go(server, id(world), &[trimmed]);
        moved.run = aside(server, move |trim| {
            let run = trim.run_create(EDITOR, id(world)).unwrap();
            let mut results = [u32::MAX];
            let region = (trimmed.x >> 5, trimmed.z >> 5);
            let done = trim
                .remove_chosen(EDITOR, id(world), &run, region, &[trimmed], &mut results)
                .unwrap();
            assert_eq!(done.removed, 1, "{results:?}");
            run
        });
        unload(server, &services, world);
        moved.generator = LevelData::read(&folder)
            .unwrap()
            .unwrap()
            .generator("minecraft:arena")
            .expect("its generator choice");
        moved
    }

    /// The world is whole as `name`, nothing of it is left as `gone`; not loaded afterwards.
    fn check(&self, server: &mut Server, name: &str, gone: &str) {
        let at = format!("{name}, own folder: {}", self.own);
        assert!(!self.folder(gone).exists(), "{at}");
        assert!(!self.dir.join(NOTE).exists(), "{at}");
        let key = |name: &str| soulshale_data::registry::qualify(name).into_owned();
        let runs = |name: &str| trash::dimension_dir(&self.dir.join(DIR), &key(name));
        assert!(!runs(gone).exists(), "{at}");
        let level = LevelData::read(&self.folder(name)).unwrap().unwrap();
        assert_eq!(level.generator(&key(name)).as_ref(), Some(&self.generator));
        assert_eq!(level.generator(&key(gone)), None, "{at}");

        let services = server.services();
        let world = open_in(
            &services,
            name,
            world_create_flag::EXISTING,
            environment::NORMAL,
        );
        let world = world.expect("the world is there");
        server.step_until_loaded(id(world));
        let dims = server.global.world.dimensions.clone();
        assert_eq!(dims.uid(id(world)), self.uid, "{at}");
        assert_eq!(dims.seed(id(world)), self.seed, "{at}");
        let (_, _, _, _, chunks) = info(&services, id(world));
        let inner = format!("dimensions/minecraft/{name}");
        let place = if self.own { name } else { "world" };
        assert_eq!(chunks, format!("{place}/{inner}"));
        assert_eq!(block(server, world, KEPT, None), gold(), "{at}");
        let run = self.run.clone();
        aside(server, move |trim| {
            let runs = trim.runs(EDITOR, id(world)).unwrap();
            assert!(runs.iter().eq([&run]), "{runs:?}");
            assert_eq!(trim.undo_files(EDITOR, id(world), &run).unwrap(), 1);
        });
        unload(server, &services, world);
    }
}

/// There and back again in both places a world can lie: the same UUID, chunks and generator, and
/// its trim can be undone. A new world under the free name has nothing of it.
#[test]
fn a_world_moves_there_and_back() {
    for own in [false, true] {
        let (dir, mut server) = start(&format!("moved-{own}"), "");
        server.set_pause_when_empty(0);
        let services = server.services();
        let moved = Moved::create(&dir, &mut server, own);
        assert_eq!(move_world(&services, "arena", "kept"), Ok(()));
        moved.check(&mut server, "kept", "arena");

        let new = load(&mut server, &services, "arena", environment::NORMAL);
        assert_ne!(server.global.world.dimensions.uid(id(new)), moved.uid);
        for pos in [TRIMMED, KEPT] {
            assert_eq!(block(&mut server, new, pos, None), 0, "air");
        }
        let runs = aside(&mut server, move |trim| trim.runs(EDITOR, id(new)).unwrap());
        assert!(runs.is_empty(), "{runs:?}");
        assert_eq!(move_world(&services, "kept", "arena"), Err(status::DENIED));
        unload(&mut server, &services, new);
        assert_eq!(move_world(&services, "kept", "arena"), Err(status::DENIED));
        assert_eq!(delete(&services, "arena"), Ok(()));

        assert_eq!(move_world(&services, "kept", "arena"), Ok(()));
        moved.check(&mut server, "arena", "kept");
        let world = load(&mut server, &services, "arena", environment::NORMAL);
        let run = moved.run.clone();
        let done = aside(&mut server, move |trim| {
            trim.restore(EDITOR, id(world), &run, 0).unwrap()
        });
        assert_eq!((done.restored, done.damaged, done.gone), (1, 0, 0));
        assert_eq!(block(&mut server, world, TRIMMED, None), gold());
        server.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}

/// A server that stops after any step of a move has the whole world under the new name after its
/// next start.
#[test]
fn a_stopped_move_is_finished_at_the_next_start() {
    for own in [false, true] {
        let (dir, mut server) = start(&format!("stopped-move-{own}"), "");
        server.set_pause_when_empty(0);
        let moved = Moved::create(&dir, &mut server, own);
        let mut names = ("arena", "kept");
        for steps in 0.. {
            let global = &server.global;
            let more = crate::worlds::stop_move_after(global, &dir, "world", names, steps);
            let more = more.map_err(|e| e.message().to_owned()).unwrap();
            server.shutdown();
            assert!(dir.join(NOTE).exists());
            server = start_in(&dir, "");
            server.set_pause_when_empty(0);
            moved.check(&mut server, names.1, names.0);
            names = (names.1, names.0);
            if !more {
                assert!(steps >= 4, "{steps}");
                break;
            }
        }
        server.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}

/// Whatever is refused or fails leaves the world as it is.
#[test]
fn refused_moves_change_nothing() {
    let (dir, mut server) = start(
        "refused-moves",
        "[extra-worlds.lobby]\ngenerator = \"void\"\n",
    );
    server.set_pause_when_empty(0);
    let services = server.services();
    let dims = server.global.world.dimensions.clone();
    let moved = Moved::create(&dir, &mut server, false);
    let folder = moved.folder("arena");
    let refused = Err(status::DENIED);

    let world = load(&mut server, &services, "arena", environment::NORMAL);
    assert_eq!(move_world(&services, "arena", "kept"), refused, "loaded");
    unload(&mut server, &services, world);
    let copying = dims.copying();
    assert_eq!(move_world(&services, "arena", "kept"), refused, "backup");
    drop(copying);
    for taken in [dir.join("Kept"), moved.folder("kept")] {
        fs::create_dir_all(&taken).unwrap();
        assert_eq!(move_world(&services, "arena", "kept"), refused, "{taken:?}");
        fs::remove_dir(&taken).unwrap();
    }
    fs::create_dir_all(folder.join("inner")).unwrap();
    fs::write(folder.join("inner/level.dat"), "another world").unwrap();
    assert_eq!(move_world(&services, "arena", "kept"), refused, "inside");
    fs::remove_dir_all(folder.join("inner")).unwrap();
    if fs::symlink(&dir, &folder.join("link"), true).is_ok() {
        assert_eq!(move_world(&services, "arena", "kept"), refused, "a link");
        fs::remove_file(folder.join("link")).unwrap();
    }
    for (name, to, code) in [
        ("arena", "Arena", status::INVALID_ARGUMENT),
        ("arena", "../kept", status::INVALID_ARGUMENT),
        ("arena", "world_nether", status::DENIED),
        ("arena", "overworld", status::DENIED),
        ("arena", "lobby", status::DENIED),
        ("world", "kept", status::DENIED),
        ("lobby", "kept", status::DENIED),
        ("none", "kept", status::NOT_FOUND),
    ] {
        assert_eq!(move_world(&services, name, to), Err(code), "{name} {to}");
    }

    // Its trims cannot follow: everything that did goes back.
    let blocked = trash::dimension_dir(&dir.join(DIR), "minecraft:kept");
    fs::write(&blocked, "in the way").unwrap();
    assert_eq!(move_world(&services, "arena", "kept"), Err(status::ERROR));
    fs::remove_file(&blocked).unwrap();
    moved.check(&mut server, "arena", "kept");

    // With a namespace, and among trims of another world with the same ids.
    let ids = trash::dimension_dir(&dir.join(DIR), "plots:kept/a").join(&moved.run);
    fs::create_dir_all(&ids).unwrap();
    fs::write(ids.join(trash::RUN_FILE), r#"{"world-uuid":"another"}"#).unwrap();
    assert_eq!(move_world(&services, "arena", "plots:kept/a"), Ok(()));
    assert!(
        dir.join("world/dimensions/plots/kept/a/level.dat")
            .is_file()
    );
    let inside = move_world(&services, "plots:kept/a", "plots:kept/a/b");
    assert_eq!(inside, refused);
    assert_eq!(move_world(&services, "plots:kept/a", "arena"), Ok(()));
    let new = format!("{}-1", moved.run);
    let runs = trash::RunDir::list(&dir.join(DIR), "minecraft:arena");
    assert_eq!(
        runs.iter().map(trash::RunDir::id).collect::<Vec<_>>(),
        [new]
    );
    assert!(ids.join(trash::RUN_FILE).is_file());
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
