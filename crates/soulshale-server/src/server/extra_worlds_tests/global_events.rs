//! Events the global owner fires for no world of a tick (backups, restarts, pregenerations,
//! worlds that open or fail, permissions): their handlers read and write a world, also where the
//! server thread ticks every world itself.

use soulshale_plugin::{BlockState, Event, Load, Plugin, World, event};
use soulshale_plugin_host::GlobalWorlds as _;
use soulshale_plugin_host::api::{BlocksRead, CommandsGlobal, ServerGlobal};

use super::*;

/// The events since the last look, with what went wrong in their handler.
static TOLD: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The event whose handler runs, for the message when it does not return.
static RUNS: Mutex<Option<(&str, Instant)>> = Mutex::new(None);

/// How long a handler may take: one that waits for its own thread never returns.
const LIMIT: Duration = Duration::from_secs(30);

const SPAWN: soulshale_abi::BlockPos = soulshale_abi::BlockPos { x: 0, y: 100, z: 0 };

const STONE: BlockState = BlockState(1);

/// Why the last world was not loaded, as the event tells it.
static REASON: Mutex<String> = Mutex::new(String::new());

struct Reader;

/// Writes a block of the overworld at its spawn and reads it.
fn use_world(ctx: &soulshale_plugin::Ctx<'_>) -> soulshale_plugin::Result<BlockState> {
    let world = ctx.world(World::find("overworld")?.0);
    let air = world.block(SPAWN)?;
    world.set_block(SPAWN, STONE)?;
    let written = world.block(SPAWN)?;
    world.set_block(SPAWN, air)?;
    Ok(written)
}

fn told(name: &'static str, ctx: &soulshale_plugin::Ctx<'_>) {
    *RUNS.lock().unwrap() = Some((name, Instant::now()));
    let used = use_world(ctx);
    *RUNS.lock().unwrap() = None;
    TOLD.lock().unwrap().push(match used {
        Ok(STONE) => name.to_owned(),
        other => format!("{name}: {other:?}"),
    });
}

macro_rules! listen {
    ($load:ident: $($kind:ident)*) => {
        $($load.on::<event::$kind>().handle(|_, ctx, _| {
            told(stringify!($kind), ctx);
            Ok(())
        })?;)*
    };
}

impl Plugin for Reader {
    fn load(load: &mut Load<Self>) -> soulshale_plugin::Result<Self> {
        listen!(load: ServerRestartSchedule ServerRestartCancel ServerBackupStart
            ServerBackupFinish WorldPregenStart WorldPregenFinish WorldLoadFailed
            WorldUnloadFailed WorldInit WorldLoad WorldSnapshotFinish PermissionsChanged
            PluginEnable PluginDisable);
        load.on::<event::WorldLoadFailed>().handle(|_, _, e| {
            *REASON.lock().unwrap() = e.reason().to_owned();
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
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Reader>>()
}

/// Ends the test process when a handler does not return.
fn watch() {
    let watch = || {
        loop {
            soulshale_platform::thread::sleep(Duration::from_millis(200));
            if let Some((name, since)) = *RUNS.lock().unwrap()
                && since.elapsed() > LIMIT
            {
                eprintln!("the handler of {name} waits for a world for ever");
                soulshale_platform::process::exit(101);
            }
        }
    };
    soulshale_platform::thread::named("Handler watch".to_owned())
        .spawn(watch)
        .expect("a thread");
}

fn spawn_is_loaded(server: &mut Server) -> bool {
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    let mut loaded = false;
    worlds.with_world(0, &mut |world| {
        loaded = BlocksRead::get(world, world.handle(), SPAWN).is_ok();
        status::OK
    });
    loaded
}

/// Every event once, its handler reaching the overworld.
fn handlers_use_worlds(name: &str, parallel: bool) {
    let toml = format!(
        "[performance.tick]\nparallel-dimensions = {parallel}\n\n\
         [extra-worlds.lobby]\ngenerator = \"void\"\n"
    );
    let (dir, mut server) = start(name, &toml);
    let host = server.global.plugin.plugins.clone();
    let manifest = "id = \"reader\"\nname = \"reader\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"reader\"\n";
    host.load_linked(manifest, entry).expect("the plugin loads");
    host.enable_linked("reader", &mut lent::LentWorlds::new(&mut server));
    // The SDK's hook logs panics in the plugin's name: this test's own would not be seen.
    drop(std::panic::take_hook());
    watch();
    let _inbound = server.join_unread("Bob", 2, None, 2);
    // Until the chunk the handlers use is there.
    let end = Instant::now() + WAIT;
    while !spawn_is_loaded(&mut server) {
        assert!(Instant::now() < end, "the spawn chunk loads");
        server.step_once();
    }
    let (services, caller) = (server.services(), Caller::server());
    let dims = server.global.world.dimensions.clone();
    let lobby = handle(&services, dims.world("minecraft:lobby").unwrap());
    for _ in 0..3 {
        server.step_once();
    }
    TOLD.lock().unwrap().clear();
    let expect = |server: &mut Server, expected: &[&str]| {
        let end = Instant::now() + WAIT;
        while TOLD.lock().unwrap().len() < expected.len() && Instant::now() < end {
            server.step_once();
        }
        // None comes twice.
        for _ in 0..3 {
            server.step_once();
        }
        assert_eq!(std::mem::take(&mut *TOLD.lock().unwrap()), expected);
    };

    server.run_console_command("soulshale restart 3600 later");
    expect(&mut server, &["ServerRestartSchedule"]);
    server.run_console_command("soulshale restart cancel");
    expect(&mut server, &["ServerRestartCancel"]);
    services.schedule_restart(&caller, 3600, "").unwrap();
    expect(&mut server, &["ServerRestartSchedule"]);
    services.cancel_restart(&caller).unwrap();
    expect(&mut server, &["ServerRestartCancel"]);

    services.start_backup(&caller).unwrap();
    expect(&mut server, &["ServerBackupStart", "ServerBackupFinish"]);
    services.start_pregen(&caller, lobby, 0, 0, 1).unwrap();
    expect(&mut server, &["WorldPregenStart", "WorldPregenFinish"]);

    services.snapshot(&caller, lobby, "copy").unwrap();
    expect(&mut server, &["WorldSnapshotFinish"]);

    services.unload(&caller, lobby, true).unwrap();
    expect(&mut server, &["WorldUnloadFailed"]);
    // Its folder is in use when the server gets to it.
    open_in(&services, "arena", 0, environment::NORMAL).unwrap();
    let folder = dir.join("world/dimensions/minecraft/arena");
    fs::create_dir_all(&folder).unwrap();
    let lock = crate::server::lock_world(&folder).unwrap();
    expect(&mut server, &["WorldLoadFailed"]);
    drop(lock);
    // No path of the server's machine.
    let reason = REASON.lock().unwrap().clone();
    assert!(
        reason.contains("(world/dimensions/minecraft/arena/"),
        "{reason}"
    );
    assert!(!reason.contains(&*dir.to_string_lossy()), "{reason}");
    open_in(&services, "arena", 0, environment::NORMAL).unwrap();
    expect(&mut server, &["WorldInit", "WorldLoad"]);

    let bob = Uuid::from_u128(2);
    let grant = CommandsGlobal::grant(&services, &caller, bob, "a.b", true, 0).unwrap();
    expect(&mut server, &["PermissionsChanged"]);
    CommandsGlobal::revoke(&services, &caller, grant).unwrap();
    expect(&mut server, &["PermissionsChanged"]);
    server.run_console_command("op Bob");
    expect(&mut server, &["PermissionsChanged"]);

    let manifest = "id = \"guest\"\nname = \"guest\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"guest\"\n";
    host.load_empty(manifest).expect("the plugin loads");
    host.enable_linked("guest", &mut lent::LentWorlds::new(&mut server));
    expect(&mut server, &["PluginEnable"]);
    let mut worlds = lent::LentWorlds::new(&mut server);
    let off = host.turn_off("guest", &mut worlds, Box::new(|_| {}));
    drop(worlds);
    assert!(off.is_ok(), "{off:?}");
    expect(&mut server, &["PluginDisable"]);

    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn global_event_handlers_use_worlds_that_tick_in_turn() {
    let name = "global_event_handlers_use_worlds_that_tick_in_turn";
    if own_process::is_own(module_path!(), name) {
        handlers_use_worlds("global-events", false);
    }
}

#[test]
fn global_event_handlers_use_worlds_that_tick_in_parallel() {
    let name = "global_event_handlers_use_worlds_that_tick_in_parallel";
    if own_process::is_own(module_path!(), name) {
        handlers_use_worlds("global-events-parallel", true);
    }
}
