//! Worlds converted while the server runs, and the reasons plugins get for worlds that do not
//! load or unload.

use soulshale_plugin::{Event as _, Load, Plugin, event};
use soulshale_plugin_host::GlobalWorlds as _;
use soulshale_plugin_host::api::{BlocksRead, BlocksWrite, ChunksWrite};

use super::*;
use crate::server::backup::Began;
use crate::server::world_convert::Converting;

const AT: soulshale_abi::BlockPos = soulshale_abi::BlockPos { x: 8, y: 80, z: 8 };
const ANVIL: &str = "[storage]\nworld-format = \"anvil\"\n";
const CONVERT: &str = "[storage]\nconvert-world = true\n";
const ARENA: WorldCreator<'static> = WorldCreator {
    name: "arena",
    environment: environment::NORMAL,
    generator: "void",
    generator_settings: "",
    seed: Some(7),
    structures: false,
    bonus_chest: false,
    dimension_type: "",
    spawn: None,
    base: "",
    replaces: None,
    only_new: false,
};

fn stone() -> u32 {
    u32::from(soulshale_data::block::ids::STONE.default_state().0)
}

/// Runs `f` with the world `index` and its chunk 0, 0 loaded.
fn with_chunk<R>(
    server: &mut Server,
    index: u32,
    f: impl Fn(&mut dyn soulshale_plugin_host::api::World, WorldHandle) -> R,
) -> R {
    let mut result = None;
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    worlds.with_world(index, &mut |w| {
        let world = w.handle();
        ChunksWrite::load(w, world, 0, 0).unwrap();
        result = Some(f(w, world));
        status::OK
    });
    result.expect("the world is loaded")
}

/// A server folder with the Anvil world `arena`, which has a stone at [`AT`]; its region file.
fn anvil_world(name: &str) -> (PathBuf, PathBuf) {
    let (dir, mut server) = start(name, ANVIL);
    let index = lent::LentWorlds::new(&mut server)
        .open_world(&ARENA, true)
        .unwrap();
    with_chunk(&mut server, index, |w, world| {
        BlocksWrite::set(w, world, AT, stone(), 0).unwrap();
    });
    server.shutdown();
    let region = dir.join("world/dimensions/minecraft/arena/region/r.0.0.mca");
    assert!(region.is_file());
    (dir, region)
}

fn has_stone(server: &mut Server, index: u32) -> bool {
    with_chunk(server, index, |w, world| {
        BlocksRead::get(w, world, AT).unwrap() == stone()
    })
}

/// The files below `dir` with the extension `mca`.
fn anvil_files(dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| match e.path() {
            path if path.is_dir() => anvil_files(&path),
            path => usize::from(path.extension().is_some_and(|x| x == "mca")),
        })
        .sum()
}

/// The world is converted while the others tick; a backup starts when that is done, and a
/// plugin that opens the world waits for it. The originals are kept.
#[test]
fn worlds_convert_off_the_server_thread() {
    for (parallel, waits) in [(false, false), (true, false), (false, true), (true, true)] {
        let (dir, region) = anvil_world(&format!("convert-{parallel}-{waits}"));
        let toml = format!("[performance.tick]\nparallel-dimensions = {parallel}\n{CONVERT}");
        let mut server = start_in(&dir, &toml);
        let spec = crate::worlds::WorldSpec::from_creator(&ARENA).unwrap();
        let arena = server.open_world_in_background(&spec, false).unwrap();
        assert!(!server.global.world.dimensions.is_loaded(arena));
        assert_eq!(server.converting.len(), 1);
        assert_eq!(server.start_backup(None), Ok(Began::Waits));
        // However long the conversion takes. One that no thread has begun leaves the files alone.
        let end = Instant::now() + WAIT;
        while !server.converting.values().all(Converting::moving) && Instant::now() < end {
            std::thread::yield_now();
        }
        server.waiting_backup.as_mut().unwrap().until = Instant::now();
        let backups = || soulshale_storage::backup::list(&dir.join("backups"), "world");
        assert!(backups().is_empty(), "files change their place");
        let index = u32::from(arena.0);
        if waits {
            let mut worlds = lent::LentWorlds::new(&mut server);
            worlds.lend();
            assert_eq!(worlds.open_world(&ARENA, false), Ok(index));
            drop(worlds);
            assert!(server.global.world.dimensions.is_loaded(arena));
        } else {
            server.step_until_loaded(arena);
        }
        assert!(has_stone(&mut server, index));
        assert!(!region.exists() && region.with_extension("swr").is_file());
        assert!(anvil_files(&dir.join("world-format-backup")) > 0);
        // The thread's own end comes later when a plugin did not wait for its turn.
        let end = Instant::now() + WAIT;
        while server.preparations.counts() != (0, 0) && Instant::now() < end {
            server.step_once();
        }
        assert_eq!(server.preparations.counts(), (0, 0));
        assert!(server.converting.is_empty() && server.preparing.is_empty());
        while server.backup_running() && Instant::now() < end {
            server.step_once();
        }
        let copy = dir.join("copy");
        soulshale_storage::backup::restore(&backups()[0].path, &copy, false).unwrap();
        let copied = copy.join(region.strip_prefix(&dir).unwrap());
        assert!(!copied.exists() && copied.with_extension("swr").is_file());
        server.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}

/// A conversion that fails, or whose server stops meanwhile, loses nothing.
#[test]
fn worlds_survive_failed_and_stopped_conversions() {
    let (dir, region) = anvil_world("convert-stopped");
    let intact = fs::read(&region).unwrap();
    let spec = crate::worlds::WorldSpec::from_creator(&ARENA).unwrap();

    // A chunk with an unknown compression.
    let mut damaged = intact.clone();
    let sector = usize::from(damaged[1]) * 256 + usize::from(damaged[2]);
    damaged[sector * 4096 + 4] = 99;
    fs::write(&region, &damaged).unwrap();
    let mut server = start_in(&dir, CONVERT);
    let arena = server.open_world_in_background(&spec, false).unwrap();
    server.step_until_loaded(arena);
    server.shutdown();
    assert_eq!(fs::read(&region).unwrap(), damaged, "the original stays");
    assert!(!region.with_extension("swr").exists());

    fs::write(&region, &intact).unwrap();
    let mut server = start_in(&dir, CONVERT);
    server.open_world_in_background(&spec, false).unwrap();
    server.shutdown();
    // The conversion goes on without a server and holds the folder until it ends.
    let mut server = start_in(&dir, CONVERT);
    let end = Instant::now() + WAIT;
    let arena = loop {
        match server.open_world(&spec, false) {
            Ok(id) => break id,
            Err(e) => assert!(Instant::now() < end, "{e}"),
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(has_stone(&mut server, u32::from(arena.0)));
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

static TOLD: Mutex<Vec<(&str, String, String)>> = Mutex::new(Vec::new());

struct Listener;

impl Plugin for Listener {
    fn load(load: &mut Load<Self>) -> soulshale_plugin::Result<Self> {
        load.on::<event::WorldLoadFailed>().handle(|_, _, e| {
            let told = ("load", e.dimension().to_owned(), e.reason().to_owned());
            TOLD.lock().unwrap().push(told);
            Ok(())
        })?;
        load.on::<event::WorldUnloadFailed>().handle(|_, _, e| {
            let told = ("unload", e.dimension().to_owned(), e.reason().to_owned());
            TOLD.lock().unwrap().push(told);
            Ok(())
        })?;
        load.on::<event::ServerBackupFinish>().handle(|_, _, e| {
            assert_eq!(e.ok(), e.reason().is_empty());
            let told = ("backup", e.path().to_owned(), e.reason().to_owned());
            TOLD.lock().unwrap().push(told);
            Ok(())
        })?;
        load.on::<event::WorldUnload>().handle(|_, _, e| {
            e.cancel();
            Ok(())
        })?;
        Ok(Self)
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Listener>>()
}

/// A refused call has its reason; what fails after the call is told as an event.
#[test]
fn plugins_learn_why_worlds_do_not_load_or_unload() {
    let name = "plugins_learn_why_worlds_do_not_load_or_unload";
    if !own_process::is_own(module_path!(), name) {
        return;
    }
    let (dir, mut server) = start("reasons", "[extra-worlds.lobby]\ngenerator = \"void\"\n");
    let host = server.global.plugin.plugins.clone();
    let manifest = "id = \"listener\"\nname = \"listener\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"listener\"\n";
    host.load_linked(manifest, entry).expect("the plugin loads");
    host.enable_linked("listener", &mut lent::LentWorlds::new(&mut server));
    drop(std::panic::take_hook());
    let services = server.services();
    let dims = server.global.world.dimensions.clone();
    let lobby = handle(&services, dims.world("minecraft:lobby").unwrap());
    let until_told = |server: &mut Server| {
        let end = Instant::now() + WAIT;
        while TOLD.lock().unwrap().is_empty() && Instant::now() < end {
            server.step_once();
        }
        std::mem::take(&mut *TOLD.lock().unwrap())
    };

    for save in [true, false] {
        services.unload(&Caller::server(), lobby, save).unwrap();
        let told = until_told(&mut server);
        let cancelled = "a plugin cancelled it".to_owned();
        assert_eq!(told, [("unload", "minecraft:lobby".to_owned(), cancelled)]);
        assert!(dims.world("minecraft:lobby").is_some());
    }
    let mut worlds = lent::LentWorlds::new(&mut server);
    worlds.lend();
    let refused = worlds.unload_now(lobby, true).unwrap_err();
    assert_eq!(refused.message(), "a plugin cancelled it");
    drop(worlds);

    // Its folder is in use when the server gets to it.
    let arena = open_in(&services, "arena", 0, environment::NORMAL).unwrap();
    let folder = dir.join("world/dimensions/minecraft/arena");
    fs::create_dir_all(&folder).unwrap();
    let lock = crate::server::lock_world(&folder).unwrap();
    let told = until_told(&mut server);
    assert_eq!((told[0].0, &*told[0].1), ("load", "minecraft:arena"));
    assert!(told[0].2.contains("in use"), "{told:?}");
    assert_eq!(
        told.len(),
        1,
        "once, and not for the refused call: {told:?}"
    );
    drop(lock);
    let again = open_in(&services, "arena", 0, environment::NORMAL).unwrap();
    assert_eq!(again.index, arena.index);
    server.step_until_loaded(WorldId(u16::try_from(again.index).unwrap()));
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn plugins_learn_why_a_backup_failed() {
    if !own_process::is_own(module_path!(), "plugins_learn_why_a_backup_failed") {
        return;
    }
    let (dir, mut server) = start("failed-backups", "backup.directory = \"copies\"\n");
    let host = server.global.plugin.plugins.clone();
    let manifest = "id = \"listener\"\nname = \"listener\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"listener\"\n";
    host.load_linked(manifest, entry).expect("the plugin loads");
    host.enable_linked("listener", &mut lent::LentWorlds::new(&mut server));
    drop(std::panic::take_hook());
    let mut backup = || {
        assert!(server.start_backup(None).is_ok());
        let end = Instant::now() + WAIT;
        while (TOLD.lock().unwrap().is_empty() || server.backup_running()) && Instant::now() < end {
            server.step_once();
        }
        let told = std::mem::take(&mut *TOLD.lock().unwrap());
        assert_eq!(told.len(), 1, "{told:?}");
        told.into_iter().next().unwrap()
    };

    // A file is where the backup folder belongs.
    fs::write(dir.join("copies"), "").unwrap();
    let (_, path, reason) = backup();
    assert_eq!(path, "");
    assert!(reason.contains("os error"), "{reason}");
    fs::remove_file(dir.join("copies")).unwrap();
    let (_, path, reason) = backup();
    assert!(path.contains("copies"), "{path}");
    assert_eq!(reason, "");
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// A plugin's `createWorld` gets its world at once also while a thread makes the generator for an
/// earlier `create`, and that thread changes nothing about it afterwards.
#[test]
fn a_world_opens_at_once_while_its_generator_is_made() {
    let (dir, mut server) = start("generator-ahead", "");
    let dims = server.global.world.dimensions.clone();
    for (round, name) in ["Early", "Late"].into_iter().enumerate() {
        let mut spec =
            crate::worlds::WorldSpec::from_config(&soulshale_config::ExtraWorld::new(name))
                .unwrap();
        spec.seed = Some(5);
        let key = crate::worlds::dimension_key(name).unwrap();
        let id = server.open_world_in_background(&spec, true).unwrap();
        assert!(!dims.is_loaded(id) && server.converting.contains_key(&key));
        assert!(!server.factory.terrains.lock().unwrap().contains_key(&key));
        if round == 1 {
            std::thread::sleep(Duration::from_millis(200));
        }
        assert_eq!(server.open_world(&spec, false).unwrap(), id);
        assert!(dims.is_loaded(id));
        let generation = dims.generation(id);
        let deadline = Instant::now() + WAIT;
        while server.preparations.counts() != (0, 0) {
            assert!(Instant::now() < deadline, "the thread ends");
            server.step_once();
        }
        assert!(server.converting.is_empty() && server.preparing.is_empty());
        assert!(dims.is_loaded(id) && dims.generation(id) == generation);
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
