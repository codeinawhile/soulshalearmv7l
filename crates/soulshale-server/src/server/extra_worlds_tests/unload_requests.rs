//! Open chunk requests of plugins do not keep a world from unloading: they end with it, each
//! exactly once. An unload that is refused ends none.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use soulshale_plugin::{Concurrent, ConcurrentPlugin, Event as _, Load, World, event};
use soulshale_plugin_host::GlobalWorlds as _;

use super::super::*;

/// More than get a ticket at once, so that some are still open when the world goes.
const REQUESTS: usize = 600;

static REFUSE: AtomicBool = AtomicBool::new(false);
/// How often the callback of each request ran, and how many found their chunk loaded.
static RAN: [AtomicU32; REQUESTS] = [const { AtomicU32::new(0) }; REQUESTS];
static LOADED: AtomicU32 = AtomicU32::new(0);

struct Asks;

impl ConcurrentPlugin for Asks {
    fn load(load: &mut Load<Self, Concurrent>) -> soulshale_plugin::Result<Self> {
        load.on::<event::WorldUnload>().handle(|_, _, e| {
            if REFUSE.load(Ordering::Relaxed) {
                e.cancel();
            }
            Ok(())
        })?;
        Ok(Self)
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Asks>>()
}

/// Requests far chunks that must be generated; every other one with a hold that is dropped at
/// once.
fn ask(world: World) {
    LOADED.store(0, Ordering::Relaxed);
    for (i, ran) in (0i32..).zip(&RAN) {
        ran.store(0, Ordering::Relaxed);
        let (x, z) = (100 + 3 * (i % 30), 100 + 3 * (i / 30));
        let done = move |ctx: &soulshale_plugin::Ctx<'_>| {
            ran.fetch_add(1, Ordering::Relaxed);
            if ctx.world(world.0).is_chunk_loaded(x, z).unwrap_or(false) {
                LOADED.fetch_add(1, Ordering::Relaxed);
            }
            Ok(())
        };
        if i % 2 == 0 {
            world.request_chunk(x, z, true, done).unwrap();
        } else {
            drop(world.hold_chunk(x, z, true, done).unwrap());
        }
    }
}

fn ran() -> u32 {
    RAN.iter().map(|r| r.load(Ordering::Relaxed)).sum()
}

fn each_ran_once() -> bool {
    RAN.iter().all(|r| r.load(Ordering::Relaxed) == 1)
}

#[test]
fn open_chunk_requests_end_with_their_world() {
    let name = "open_chunk_requests_end_with_their_world";
    if own_process::is_own(module_path!(), name) {
        check(false);
    }
}

#[test]
fn open_chunk_requests_end_with_their_world_with_world_threads() {
    let name = "open_chunk_requests_end_with_their_world_with_world_threads";
    if own_process::is_own(module_path!(), name) {
        check(true);
    }
}

fn check(parallel: bool) {
    let (dir, mut server) = start(
        &format!("unload-requests-{parallel}"),
        &format!(
            "[performance.tick]\nparallel-dimensions = {parallel}\n\n\
                 [extra-worlds.gone]\ngenerator = \"flat\"\n"
        ),
    );
    server.set_pause_when_empty(0);
    let host = server.global.plugin.plugins.clone();
    let manifest =
        "id = \"asks\"\nname = \"asks\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"asks\"\n";
    host.load_linked(manifest, entry).expect("the plugin loads");
    host.enable_linked("asks", &mut lent::LentWorlds::new(&mut server));
    drop(std::panic::take_hook());
    server.step_once();
    let gone = World::find("minecraft:gone").unwrap();
    let id = WorldId(u16::try_from(gone.0.index).unwrap());
    let spec =
        crate::worlds::WorldSpec::from_config(&soulshale_config::ExtraWorld::new("gone")).unwrap();

    // Refused: the requests go on and all get their chunks.
    REFUSE.store(true, Ordering::Relaxed);
    ask(gone);
    let before = ran();
    assert!(server.unload_world(id, true).is_err());
    assert_eq!(ran(), before, "a refused unload ends no request");
    let deadline = Instant::now() + WAIT;
    while !each_ran_once() {
        assert!(Instant::now() < deadline, "{} ran", ran());
        server.step_once();
    }
    assert_eq!(LOADED.load(Ordering::Relaxed), 600);
    REFUSE.store(false, Ordering::Relaxed);

    // At once and queued, dropping the changes and saving them.
    for (at_once, save) in [(true, false), (true, true), (false, false), (false, true)] {
        let case = format!("parallel {parallel}, at once {at_once}, save {save}");
        let gone = World::find("minecraft:gone").unwrap();
        assert!(World::all().unwrap().contains(&gone));
        let count = World::all().unwrap().len();
        ask(gone);
        if at_once {
            server.unload_world(id, save).expect(&case);
        } else {
            // Some are being generated now.
            server.step_once();
            server.unload_later(id, save);
            server.step_until_unloaded(id);
        }
        let left = World::all().unwrap();
        assert_eq!(left.len(), count - 1, "{case}: only loaded worlds");
        assert!(left.iter().all(|w| w.0.index != gone.0.index), "{case}");
        for _ in 0..3 {
            server.step_once();
        }
        assert!(each_ran_once(), "{case}: {} ran", ran());
        assert!(LOADED.load(Ordering::Relaxed) < 600, "{case}");
        // The next load of the world has nothing of them, and its chunks can be read.
        assert_eq!(server.open_world(&spec, false).unwrap(), id);
        for _ in 0..3 {
            server.step_once();
        }
        assert!(each_ran_once(), "{case}: {} ran", ran());
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        let read = worlds.with_world(gone.0.index, &mut |w| {
            use soulshale_plugin_host::api::ChunksWrite;
            let world = w.handle();
            ChunksWrite::load(w, world, 100, 100).map_or_else(|e| e.code, |()| status::OK)
        });
        assert_eq!(read, status::OK, "{case}");
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
