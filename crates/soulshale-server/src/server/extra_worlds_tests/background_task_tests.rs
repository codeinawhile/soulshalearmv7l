//! A background task of a serialized plugin that does not return does not hold up the world.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::mpsc;

use soulshale_plugin::{Command, Load, Plugin, event, scheduler};

use super::*;

/// The tick events and the commands the plugin got.
static TICKS: AtomicU32 = AtomicU32::new(0);
static COMMANDS: AtomicU32 = AtomicU32::new(0);

struct Waiter;

impl Plugin for Waiter {
    fn load(load: &mut Load<Self>) -> soulshale_plugin::Result<Self> {
        load.on::<event::TickStart>().handle(|_, _, _| {
            TICKS.fetch_add(1, Relaxed);
            Ok(())
        })?;
        load.command(Command::literal("waiter").executes(|_, _, _| {
            COMMANDS.fetch_add(1, Relaxed);
            Ok(1)
        }))?;
        Ok(Self)
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Waiter>>()
}

#[test]
fn events_and_commands_run_beside_a_concurrent_task() {
    let name = "events_and_commands_run_beside_a_concurrent_task";
    if !own_process::is_own(module_path!(), name) {
        return;
    }
    let (dir, mut server) = start("concurrent-tasks", "");
    let host = server.global.plugin.plugins.clone();
    let manifest = "id = \"waiter\"\nname = \"waiter\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"waiter\"\n";
    host.load_linked(manifest, entry).expect("the plugin loads");
    host.enable_linked("waiter", &mut lent::LentWorlds::new(&mut server));
    // The SDK's hook logs panics in the plugin's name: this test's own would not be seen.
    drop(std::panic::take_hook());

    let (started, runs) = mpsc::channel();
    let (release, wait) = mpsc::channel::<()>();
    let (ended, end) = mpsc::channel();
    scheduler::run_concurrent(move || {
        started.send(()).unwrap();
        // Gives up in the end: a server that waits for the task fails instead of hanging.
        ended.send(wait.recv_timeout(WAIT).is_ok()).unwrap();
    })
    .unwrap();
    runs.recv_timeout(WAIT).expect("the task runs");
    let before = TICKS.load(Relaxed);
    server.step_once();
    server.run_console_command("waiter");
    assert!(TICKS.load(Relaxed) > before, "the event runs");
    assert_eq!(COMMANDS.load(Relaxed), 1, "the command runs");
    let _ = release.send(());
    assert_eq!(end.recv_timeout(WAIT), Ok(true), "the task still ran");
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
