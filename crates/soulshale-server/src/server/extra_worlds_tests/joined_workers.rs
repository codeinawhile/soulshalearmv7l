//! A plugin whose `disable` joins its own threads while they wait for a world's owner: the owner
//! lends the world to the queued calls, and each write runs exactly once.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use soulshale_block::StateExt;
use soulshale_data::block::ids::{AIR, GLASS, STONE};
use soulshale_plugin::chunk::{ChunkRead, ChunkSection, ChunkSections, ChunkWrite};
use soulshale_plugin::{
    BlockState, Concurrent, ConcurrentPlugin, Ctx, Load, Plugin, Result, World, abi, event,
};

use super::*;

const LOADED: soulshale_base::BlockPos = soulshale_base::BlockPos::new(24, 100, 8);
/// In a chunk that was never made.
const UNLOADED: soulshale_base::BlockPos = soulshale_base::BlockPos::new(808, 100, 8);
const WORLD: World = World(abi::WorldHandle {
    index: 0,
    generation: 0,
});

/// Stops its threads in `disable` and joins them.
struct Editor {
    threads: Mutex<Vec<(Sender<()>, JoinHandle<()>)>>,
}

/// What the threads did, for the test.
static DONE: Mutex<Vec<Result<()>>> = Mutex::new(Vec::new());
/// Lets the first thread start its call before `disable`.
static START: Mutex<Option<Sender<()>>> = Mutex::new(None);

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Turns the air at `at` into glass, the glass into stone: a second run shows.
fn edit(at: soulshale_base::BlockPos) -> Result<()> {
    let mut sections = ChunkSections::new();
    let (x, z) = (at.x >> 4, at.z >> 4);
    let read = ChunkRead::new().load();
    WORLD.read_chunk_queued(x, z, [at.y >> 4], read, &mut sections)?;
    let section = sections.section(at.y >> 4);
    let index = ChunkSection::index(at.x & 15, at.y & 15, at.z & 15);
    let state = |id: soulshale_data::block::BlockId| BlockState(u32::from(id.default_state().0));
    let next = if section.block(index) == Some(state(AIR)) {
        GLASS
    } else {
        STONE
    };
    let next = section.palette_index(state(next))?;
    section.indices_mut().expect("the blocks read")[index] = next;
    WORLD.write_chunk_queued(x, z, &mut sections, ChunkWrite::new().load())?;
    Ok(())
}

fn capture() -> Result<()> {
    WORLD.capture_chunks(&[(1, 0), (1, 1)]).map(drop)
}

impl ConcurrentPlugin for Editor {
    fn load(_: &mut Load<Self, Concurrent>) -> Result<Self> {
        Ok(Self {
            threads: Mutex::default(),
        })
    }

    fn enable(&self, _: &Ctx<'_>) -> Result<()> {
        let spawn = |work: fn(&Receiver<()>)| {
            let (go, started) = mpsc::channel();
            let name = "editor".to_owned();
            let thread = soulshale_platform::thread::named(name)
                .spawn(move || work(&started))
                .expect("the thread starts");
            (go, thread)
        };
        let waiting = spawn(|start| {
            let _ = start.recv();
            lock(&DONE).push(capture());
        });
        let later = spawn(|disable| {
            let _ = disable.recv();
            for done in [capture(), edit(LOADED), edit(UNLOADED)] {
                lock(&DONE).push(done);
            }
        });
        *lock(&START) = Some(waiting.0.clone());
        lock(&self.threads).extend([waiting, later]);
        Ok(())
    }

    fn disable(&self, _: &Ctx<'_>) -> Result<()> {
        for (go, thread) in lock(&self.threads).drain(..).rev() {
            let _ = go.send(());
            let _ = thread.join();
        }
        Ok(())
    }
}

extern "C" fn editor() -> *const abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Editor>>()
}

/// [`Editor`] as a serialized plugin that hears of its own edits: the handler needs the lock
/// `disable` holds.
struct Listener(Editor);

impl Plugin for Listener {
    fn load(load: &mut Load<Self>) -> Result<Self> {
        load.on::<event::BlocksEdited>()
            .nested()
            .handle(|_, _, _| Ok(()))?;
        Ok(Self(Editor {
            threads: Mutex::default(),
        }))
    }

    fn enable(&mut self, ctx: &Ctx<'_>) -> Result<()> {
        ConcurrentPlugin::enable(&self.0, ctx)
    }

    fn disable(&mut self, ctx: &Ctx<'_>) -> Result<()> {
        ConcurrentPlugin::disable(&self.0, ctx)
    }
}

extern "C" fn listener() -> *const abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Listener>>()
}

fn block(server: &mut Server, at: soulshale_base::BlockPos) -> soulshale_data::block::BlockState {
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    let level = worlds.world(0).unwrap().level_mut();
    level.load_chunk(at.chunk());
    level.block(at)
}

fn check(name: &str, toml: &str, stop: bool) {
    check_plugin(name, toml, stop, ("concurrent", editor));
}

type Entry = extern "C" fn() -> *const abi::PluginInfo;

fn check_plugin(name: &str, toml: &str, stop: bool, (threading, entry): (&str, Entry)) {
    let dir = new_dir(name);
    let mut server = start_in(&dir, toml);
    // The server's hook would end the process without the message of a failed check.
    drop(std::panic::take_hook());
    let host = server.global.plugin.plugins.clone();
    let manifest = format!(
        "id = \"editor\"\nname = \"editor\"\nversion = \"1.0.0\"\napi = \"1.0\"\n\
         library = \"editor\"\nthreading = \"{threading}\"\n"
    );
    host.load_linked(&manifest, entry)
        .expect("the plugin loads");
    host.enable_linked("editor", &mut lent::LentWorlds::new(&mut server));
    assert!(block(&mut server, LOADED).is(AIR));

    // Its call waits: the owner runs nothing until the plugin is disabled.
    lock(&START).take().expect("enabled").send(()).unwrap();
    soulshale_platform::thread::sleep(Duration::from_millis(100));
    let (ended, end) = mpsc::channel();
    let watch = soulshale_platform::thread::named("watch".to_owned());
    let watching = watch.spawn(move || {
        if end.recv_timeout(WAIT).is_err() {
            eprintln!("the plugin's threads hang");
            soulshale_platform::process::exit(101);
        }
    });
    watching.expect("the thread starts");
    if stop {
        // As the stop does it, without the test's short limit: a slow save would run into that.
        host.disable_all(&mut lent::LentWorlds::new(&mut server));
        ended.send(()).unwrap();
        server.shutdown();
        server = start_in(&dir, toml);
        drop(std::panic::take_hook());
    } else {
        let mut worlds = lent::LentWorlds::new(&mut server);
        // A restarted plugin takes calls until its `disable` is over.
        if threading == "serialized" {
            assert_eq!(host.restart("editor", &mut worlds), Ok(()));
        } else {
            let off = host.turn_off("editor", &mut worlds, Box::new(|_| {}));
            assert_eq!(off, Ok(None));
        }
        drop(worlds);
        ended.send(()).unwrap();
        // What the calls left in the world's queue does not run again.
        for _ in 0..5 {
            server.step_once();
        }
    }
    let done = std::mem::take(&mut *lock(&DONE));
    assert_eq!(done.len(), 4);
    for call in done {
        assert!(call.is_ok(), "{call:?}");
    }
    for at in [LOADED, UNLOADED] {
        assert!(block(&mut server, at).is(GLASS), "written once at {at:?}");
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

const PARALLEL: &str = "[performance.tick]\nparallel-dimensions = true\n";
const SEQUENTIAL: &str = "[performance.tick]\nparallel-dimensions = false\n";

#[test]
fn a_stop_serves_the_threads_it_waits_for() {
    let name = "a_stop_serves_the_threads_it_waits_for";
    if own_process::is_own(module_path!(), name) {
        check(name, SEQUENTIAL, true);
    }
}

#[test]
fn a_parallel_stop_serves_the_threads_it_waits_for() {
    let name = "a_parallel_stop_serves_the_threads_it_waits_for";
    if own_process::is_own(module_path!(), name) {
        check(name, PARALLEL, true);
    }
}

#[test]
fn a_live_disable_serves_the_threads_it_waits_for() {
    let name = "a_live_disable_serves_the_threads_it_waits_for";
    if own_process::is_own(module_path!(), name) {
        check(name, SEQUENTIAL, false);
    }
}

#[test]
fn a_parallel_live_disable_serves_the_threads_it_waits_for() {
    let name = "a_parallel_live_disable_serves_the_threads_it_waits_for";
    if own_process::is_own(module_path!(), name) {
        check(name, PARALLEL, false);
    }
}

#[test]
fn a_restart_ends_though_an_edit_of_a_joined_thread_waits_for_the_plugin() {
    let name = "a_restart_ends_though_an_edit_of_a_joined_thread_waits_for_the_plugin";
    if own_process::is_own(module_path!(), name) {
        check_plugin(name, SEQUENTIAL, false, ("serialized", listener));
    }
}
