//! A trim call that waits for the world is refused at once where the world's tick may wait for the
//! plugin that makes it, and works everywhere else.

use std::sync::mpsc;
use std::time::Duration;

use soulshale_abi::{WorldHandle, trim::trim_keep};
use soulshale_plugin::prelude::ConcurrentPlugin;
use soulshale_plugin::{Concurrent, ErrorCode, Load, Plugin, Result, event, raw, scheduler};

use super::*;

const HOME: WorldHandle = WorldHandle {
    index: 0,
    generation: 0,
};
/// A chunk that was never made.
const NOWHERE: i64 = 0x28_0000_0028;

/// Its handler is needed by every tick.
struct Trimmer;

impl Plugin for Trimmer {
    fn load(load: &mut Load<Self>) -> Result<Self> {
        load.on::<event::TickStart>().handle(|_, _, _| Ok(()))?;
        Ok(Self)
    }
}

impl ConcurrentPlugin for Trimmer {
    fn load(load: &mut Load<Self, Concurrent>) -> Result<Self> {
        load.on::<event::TickStart>().handle(|_, _, _| Ok(()))?;
        Ok(Self)
    }
}

extern "C" fn serialized() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Trimmer>>()
}

extern "C" fn concurrent() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Trimmer>>()
}

/// A call by its name.
type Call = (&'static str, fn() -> Result<()>);

fn code<T>(result: Result<T>) -> std::result::Result<T, ErrorCode> {
    result.map_err(|e| e.code())
}

/// Every call that waits, those with a time limit first: without the refusal the test then fails
/// instead of hanging. The names of the ones that were not refused.
fn not_refused() -> Vec<&'static str> {
    let calls: [Call; 6] = [
        ("run_create", || raw::trim::run_create(HOME).map(drop)),
        ("places", || raw::trim::places(HOME, 1, 1, &mut |_| ())),
        ("remove", || {
            raw::trim::remove(HOME, "x", &[NOWHERE], &[0], 0).map(drop)
        }),
        ("remove_chosen", || {
            raw::trim::remove_chosen(HOME, "x", &[NOWHERE], &mut [0]).map(drop)
        }),
        ("restore", || raw::trim::restore(HOME, "x", 0).map(drop)),
        ("backup", || raw::trim::backup("x")),
    ];
    let refused = |call: fn() -> Result<()>| code(call()) == Err(ErrorCode::WrongOwner);
    let mut open = Vec::new();
    for (name, call) in calls {
        if !refused(call) {
            open.push(name);
            break;
        }
    }
    open
}

/// A trim from its start to its end; what became of a chunk that is not there.
fn trims() -> std::result::Result<u32, ErrorCode> {
    let run = code(raw::trim::run_create(HOME))?;
    code(raw::trim::places(HOME, 1, 1, &mut |_| ()))?;
    let removed = code(raw::trim::remove(HOME, &run, &[NOWHERE], &[0], 0))?;
    assert_eq!((removed.removed, removed.gone), (0, 0));
    let mut results = [u32::MAX];
    code(raw::trim::remove_chosen(
        HOME,
        &run,
        &[NOWHERE],
        &mut results,
    ))?;
    let restored = code(raw::trim::restore(HOME, &run, 0)).map(drop);
    assert_eq!(restored, Err(ErrorCode::NotFound), "no undo file");
    let backup = code(raw::trim::backup("x"));
    assert_eq!(backup, Err(ErrorCode::Unsupported), "not set up");
    code(raw::trim::run_remove(HOME, &run))?;
    Ok(results[0])
}

/// Ticks the server until `work`, which `begin` starts elsewhere, is done.
fn while_ticking<T: Send + 'static>(
    server: &mut Server,
    work: fn() -> T,
    begin: impl FnOnce(Box<dyn FnOnce() + Send>),
) -> T {
    let (begun, begins) = mpsc::channel();
    let (tx, rx) = mpsc::channel();
    begin(Box::new(move || {
        begun.send(()).unwrap();
        // The tick is at the plugin's handler then.
        soulshale_platform::thread::sleep(Duration::from_millis(100));
        let _ = tx.send(work());
    }));
    begins.recv_timeout(WAIT).expect("the work begins");
    let deadline = Instant::now() + WAIT;
    loop {
        server.step_once();
        match rx.try_recv() {
            Ok(done) => return done,
            Err(e) => assert_eq!(e, mpsc::TryRecvError::Empty, "the work failed"),
        }
        assert!(Instant::now() < deadline, "the work ends");
    }
}

fn own_thread(work: Box<dyn FnOnce() + Send>) {
    soulshale_platform::thread::named("trimmer".to_owned())
        .spawn(work)
        .unwrap();
}

fn started(
    name: &str,
    threading: &str,
    entry: soulshale_plugin::abi::EntryFn,
) -> (PathBuf, Server) {
    let (dir, mut server) = start(name, "");
    let host = server.global.plugin.plugins.clone();
    let manifest = format!(
        "id = \"trimmer\"\nname = \"trimmer\"\nversion = \"1.0.0\"\napi = \"1.0\"\n\
         library = \"trimmer\"\nthreading = \"{threading}\"\n"
    );
    host.load_linked(&manifest, entry)
        .expect("the plugin loads");
    host.enable_linked("trimmer", &mut lent::LentWorlds::new(&mut server));
    drop(std::panic::take_hook());
    server.set_pause_when_empty(0);
    (dir, server)
}

#[test]
fn a_task_with_the_plugins_lock_is_refused_and_one_without_trims() {
    let name = "a_task_with_the_plugins_lock_is_refused_and_one_without_trims";
    if !own_process::is_own(module_path!(), name) {
        return;
    }
    let (dir, mut server) = started("trim-locked", "serialized", serialized);
    let since = Instant::now();
    let open = while_ticking(&mut server, not_refused, |work| {
        scheduler::run_async(work).unwrap();
    });
    assert_eq!(open, [""; 0]);
    assert!(since.elapsed() < Duration::from_secs(30), "at once");
    assert!(!dir.join(soulshale_storage::trim::DIR).exists(), "no trim");

    let missing = Ok(trim_keep::MISSING);
    let done = while_ticking(&mut server, trims, |work| {
        scheduler::run_concurrent(work).unwrap();
    });
    assert_eq!(done, missing, "run_concurrent");
    assert_eq!(while_ticking(&mut server, trims, own_thread), missing);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_task_of_a_concurrent_plugin_trims() {
    let name = "a_task_of_a_concurrent_plugin_trims";
    if !own_process::is_own(module_path!(), name) {
        return;
    }
    let (dir, mut server) = started("trim-concurrent", "concurrent", concurrent);
    let done = while_ticking(&mut server, trims, |work| {
        scheduler::run_async(work).unwrap();
    });
    assert_eq!(done, Ok(trim_keep::MISSING));
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
