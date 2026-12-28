//! `world_create_flag::ONLY_NEW`: a world is created only where nothing is, by one caller.

use soulshale_plugin_host::GlobalWorlds as _;
use soulshale_plugin_host::api::Result as ApiResult;

use super::unload_writes::creator;
use super::*;

/// Every file (its contents and time) and folder below `dir`.
type Tree = Vec<(
    PathBuf,
    Option<(Vec<u8>, soulshale_platform::time::SystemTime)>,
)>;

fn tree(dir: &Path) -> Tree {
    let mut found = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path.clone());
                found.push((path, None));
            } else {
                let changed = fs::metadata(&path).unwrap().modified().unwrap();
                found.push((path.clone(), Some((fs::read(&path).unwrap(), changed))));
            }
        }
    }
    found.sort();
    found
}

/// The record of a plugin that wants the world `name` only new.
fn record(name: &str, flags: u32) -> WorldCreate {
    WorldCreate {
        size: soulshale_abi::size_of::<WorldCreate>(),
        name: Str::new(name),
        environment: environment::NORMAL,
        generator: Str::new("void"),
        seed: 7,
        flags: flags | world_create_flag::SEED | world_create_flag::SPAWN,
        dimension_type: Str::EMPTY,
        spawn: Vec3 {
            x: 0.0,
            y: 80.0,
            z: 0.0,
        },
        spawn_yaw: 0.0,
        generator_settings: Str::EMPTY,
        replaces: Str::EMPTY,
        spawn_pitch: 0.0,
    }
}

/// `worlds.create` and `worlds.open` of the world `name`.
fn both(server: &mut Server, name: &str) -> [std::result::Result<(), i32>; 2] {
    let services = server.services();
    let create = services.create(
        &Caller::server(),
        &record(name, world_create_flag::ONLY_NEW),
    );
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    let new = WorldCreator {
        only_new: true,
        ..creator(name)
    };
    let open: ApiResult<u32> = worlds.open_world(&new, true);
    [create.map(drop), open.map(drop)].map(|r| r.map_err(|e| e.code))
}

#[test]
fn what_is_there_stays_as_it_is() {
    let dir = new_dir("only-new");
    let dimensions = dir.join("world/dimensions/minecraft");
    // A folder without a world, an empty one, and what a stopped creation leaves.
    for folder in ["notes", "empty", "torn"] {
        fs::create_dir_all(dimensions.join(folder)).unwrap();
    }
    fs::write(dimensions.join("notes/readme.txt"), "mine").unwrap();
    fs::write(dimensions.join("torn/soulshale-unfinished-world"), "").unwrap();
    fs::write(dimensions.join("torn/level.dat"), "").unwrap();
    // A folder of its own beside the server, and one of a plugin's key from an older version.
    fs::create_dir_all(dir.join("Beside")).unwrap();
    fs::create_dir_all(dir.join("sky_isles")).unwrap();
    let mut server = start_in(&dir, "");
    let refused = [Err(status::DENIED); 2];

    let saved = {
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        WorldId(u16::try_from(worlds.open_world(&creator("saved"), true).unwrap()).unwrap())
    };
    server.step_once();
    assert_eq!(both(&mut server, "Saved"), refused, "loaded");
    server.unload_later(saved, true);
    assert_eq!(both(&mut server, "saved"), refused, "on its way out");
    server.step_until_unloaded(saved);
    assert!(server.global.world.level.writer().barrier());

    let before = tree(&dimensions);
    for name in [
        "saved",
        "SAVED",
        "notes",
        "empty",
        "torn",
        "beside",
        "sky:isles",
        "world",
    ] {
        assert_eq!(both(&mut server, name), refused, "{name}");
    }
    assert_eq!(tree(&dimensions), before);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn one_of_many_calls_creates_the_world() {
    let (dir, mut server) = start("only-new-race", "");
    server.step_once();
    let services = server.services();
    let start = std::sync::Barrier::new(8);
    let created: Vec<ApiResult<WorldHandle>> = std::thread::scope(|s| {
        let calls: Vec<_> = (0..8)
            .map(|_| {
                s.spawn(|| {
                    let spec = record("fresh", world_create_flag::ONLY_NEW);
                    start.wait();
                    services.create(&Caller::server(), &spec)
                })
            })
            .collect();
        calls.into_iter().map(|c| c.join().unwrap()).collect()
    });
    let (won, lost): (Vec<_>, Vec<_>) = created.into_iter().partition(ApiResult::is_ok);
    assert_eq!((won.len(), lost.len()), (1, 7));
    assert!(
        lost.into_iter()
            .all(|e| e.unwrap_err().code == status::DENIED)
    );
    // Nobody else's settings get into it before its files are there.
    let other = services.create(&Caller::server(), &record("fresh", 0));
    assert!(other.is_err());

    let world = WorldId(u16::try_from(won[0].as_ref().unwrap().index).unwrap());
    server.step_until_loaded(world);
    let again = services.create(&Caller::server(), &record("fresh", 0));
    assert_eq!(again.unwrap().index, u32::from(world.0));
    assert_eq!(both(&mut server, "fresh"), [Err(status::DENIED); 2]);

    // At once, too.
    let mut worlds = lent::LentWorlds::new(&mut server);
    worlds.lend();
    let new = WorldCreator {
        only_new: true,
        ..creator("second")
    };
    assert!(worlds.open_world(&new, true).is_ok());
    drop(worlds);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
