//! Changes other plugins make (`soulshale.plugin-manager`): each ends exactly once, whoever goes
//! away, and what is known of the plugins says nothing of the server's folders.

#![allow(clippy::expect_used, reason = "a test: a failed step fails it")]

use std::sync::Arc;
use std::sync::atomic::AtomicU32;

use soulshale_abi::lifecycle::{ChangeSpec, PluginChange, change_result};
use soulshale_abi::{Str, size_of};

use super::*;
use crate::api::HostCall;
use crate::api::lifecycle::LifecycleHost as _;
use crate::api::route::tests::Server;
use crate::interop::tests::{on, running, serialized};
use crate::{NoWorlds, ServerHost, Settings};

type Done = unsafe extern "C" fn(u64, *const ManagerEnd);
type Ends = Arc<CheckedMutex<Vec<Switched>>>;

/// The requests the manager of the tests took, by the plugin's name.
static ASKED: CheckedMutex<Vec<(String, u64, Done)>> = CheckedMutex::new("test.asked", Vec::new());

/// Refuses `refuse`, does `at once` during the call and keeps the others.
unsafe extern "C" fn run(request: *const ManagerRequest) -> Status {
    // SAFETY: the host's request, valid for the call.
    let (request, name) = unsafe {
        let request = &*request;
        (request, request.name.to_str().expect("UTF-8"))
    };
    match name {
        "refuse" => return status::ERROR,
        "at once" => end(request.ticket, request.done, manager_end::ON, ""),
        _ => ASKED
            .lock()
            .expect("the list")
            .push((name.to_owned(), request.ticket, request.done)),
    }
    status::OK
}

fn end(ticket: u64, done: Done, result: u32, text: &str) {
    let end = ManagerEnd {
        size: size_of::<ManagerEnd>(),
        result,
        text: Str::new(text),
    };
    // SAFETY: the host's function with a record that lives for the call.
    unsafe { done(ticket, &raw const end) };
}

/// Ends the request for `name` from another thread, as managers do.
fn finish(name: &str, result: u32, text: &str) {
    let asked = ASKED.lock().expect("the list");
    let found = asked.iter().rev().find(|(n, ..)| n == name);
    let (_, ticket, done) = *found.expect("the manager was asked");
    drop(asked);
    std::thread::scope(|scope| {
        scope.spawn(|| end(ticket, done, result, text));
    });
}

/// `Broken` did not load, `Shop` runs.
unsafe extern "C" fn plugins(state: *mut c_void, push: PushManaged) {
    for (name, on, reason) in [
        ("Shop", plugin_state::RUNNING, ""),
        (
            "Broken",
            plugin_state::FAILED,
            "/srv/mc/plugins/Broken.jar: /srv/mc/x is no jar\nat Secret.java",
        ),
    ] {
        let file = format!("/srv/mc/plugins/{name}.jar");
        let plugin = ManagedPlugin {
            size: size_of::<ManagedPlugin>(),
            state: on,
            id: Str::new(name),
            name: Str::new(name),
            version: Str::new("1"),
            group: Str::new("Bukkit"),
            reason: Str::new(reason),
            file: Str::new(&file),
        };
        // SAFETY: the host's function and state; the record lives for the call.
        unsafe { push(state, &raw const plugin) };
    }
}

static TABLE: ManagerTable = ManagerTable {
    size: size_of::<ManagerTable>(),
    run,
    plugins,
};

/// A table as version 1 has it: its size ends before `plugins`.
#[expect(clippy::cast_possible_truncation, reason = "the offset of a field")]
static FIRST: ManagerTable = ManagerTable {
    size: std::mem::offset_of!(ManagerTable, plugins) as u32,
    ..TABLE
};

fn offer(host: &PluginHost, table: &'static ManagerTable, version: u32) -> Arc<Plugin> {
    let layer = serialized(host, "java");
    let table = std::ptr::from_ref(table).cast_mut().cast();
    let offered = on(host, &layer).provide_service(MANAGER_SERVICE, version, table);
    assert!(offered.is_ok());
    layer
}

fn ask(host: &PluginHost, op: u32, name: &str, ends: &Ends) -> Result<(), String> {
    let ends = Arc::clone(ends);
    let reply: SwitchReply = Box::new(move |end| ends.lock().expect("the ends").push(end));
    host.manage(op, name, &Sender::default(), Some(reply))
}

fn take(ends: &Ends) -> Vec<Switched> {
    std::mem::take(&mut ends.lock().expect("the ends"))
}

const ON: Switched = Switched::On { pack: false };

#[test]
fn a_change_ends_once_and_only_one_runs_per_plugin() {
    let host = running();
    let layer = offer(&host, &TABLE, REPORTS);
    let ends = Ends::default();
    let enable = |name: &str| ask(&host, manager_op::ENABLE, name, &ends);
    assert_eq!(enable("Slow"), Ok(()));
    assert_eq!(enable("slow"), Err(BUSY.to_owned()));
    assert_eq!(
        host.manage(manager_op::DISABLE, "Slow", &Sender::default(), None),
        Err(BUSY.to_owned()),
        "the command waits for the plugin's change too"
    );
    assert_eq!(enable("at once"), Ok(()));
    assert_eq!(take(&ends), [ON]);
    assert!(enable("refuse").is_err());
    host.finish_managed();
    assert_eq!(take(&ends), [], "only the slow one is open");

    // The manager tells the end from another thread while the host runs a call of it.
    layer.call("a call", || {
        finish("Slow", manager_end::ON, "");
        finish("Slow", manager_end::FAILED, "twice");
        status::OK
    });
    assert_eq!(take(&ends), [ON]);
    assert_eq!(enable("Slow"), Ok(()));

    // The manager stops before it answered; its late answer is nobody's.
    layer.enabled.store(false, Ordering::Release);
    host.finish_managed();
    finish("Slow", manager_end::ON, "");
    let ends = take(&ends);
    assert!(matches!(&ends[..], [Switched::Failed(_)]), "{ends:?}");
}

#[test]
fn a_change_that_loads_the_manager_anew_ends_after_that() {
    let host = running();
    let layer = offer(&host, &TABLE, REPORTS);
    let ends = Ends::default();
    let load = |file: &str| ask(&host, manager_op::LOAD, file, &ends);
    let restart = |running: &'static str| {
        let restart = &host.inner.restart;
        restart.begin_for_test(Arc::clone(&layer), soulshale_platform::time::now());
        layer.enabled.store(false, Ordering::Release);
        host.finish_managed();
        assert_eq!(take(&ends), [], "it waits for the restart");
        restart.end_for_test();
        layer.enabled.store(true, Ordering::Release);
        let hosted = PluginEntry {
            name: running.to_owned(),
            enabled: true,
            ..PluginEntry::default()
        };
        host.inner.set_hosted(layer.local, vec![hosted]);
        host.manager_restarted(layer.local, &Ok(()));
        take(&ends)
    };
    assert_eq!(load("Shop-1.jar"), Ok(()));
    finish("Shop-1.jar", manager_end::RELOADS, "Shop");
    assert_eq!(load("shop"), Err(BUSY.to_owned()));
    assert_eq!(restart("Shop"), [ON]);

    assert_eq!(load("Gone-1.jar"), Ok(()));
    finish("Gone-1.jar", manager_end::RELOADS, "Gone");
    let failed = restart("Shop");
    assert!(matches!(&failed[..], [Switched::Failed(_)]), "{failed:?}");

    assert_eq!(load("Late-1.jar"), Ok(()));
    finish("Late-1.jar", manager_end::RELOADS, "Late");
    host.manager_not_restarted("players are joining");
    let refused = Switched::Failed("players are joining".to_owned());
    assert_eq!(take(&ends), [refused]);
}

#[test]
fn a_manager_of_version_1_does_what_the_command_asks() {
    let host = running();
    offer(&host, &FIRST, 1);
    let ends = Ends::default();
    let refused = ask(&host, manager_op::ENABLE, "Old", &ends);
    assert!(refused.is_err_and(|e| e.contains("update it")));
    for _ in 0..2 {
        let command = host.manage(manager_op::ENABLE, "Old", &Sender::default(), None);
        assert_eq!(command, Ok(()));
    }
    assert_eq!(take(&ends), []);
    assert!(host.overview().iter().all(|p| p.name != "Broken"));
}

#[test]
fn the_overview_tells_why_a_plugin_does_not_run_but_no_folder() {
    let host = PluginHost::new("/srv/mc/plugins".into(), Settings::default());
    host.inner.phase.store(crate::RUNNING, Ordering::Release);
    let layer = offer(&host, &TABLE, REPORTS);
    let shop = PluginEntry {
        id: "Shop".to_owned(),
        name: "Shop".to_owned(),
        kind: TargetKind::Hosted,
        state: PluginState::Running,
        enabled: true,
        ..PluginEntry::default()
    };
    host.inner.set_hosted(layer.local, vec![shop]);
    // A layer asks for it from inside its own calls as well.
    let mut list = Vec::new();
    layer.call("a call", || {
        list = host.overview();
        status::OK
    });
    let told: Vec<_> = list
        .iter()
        .map(|p| (p.key(), p.state, &*p.file, &*p.reason))
        .collect();
    assert_eq!(
        told,
        [
            ("native:java".to_owned(), PluginState::Running, "", ""),
            ("java:Shop".to_owned(), PluginState::Running, "Shop.jar", ""),
            (
                "java:Broken".to_owned(),
                PluginState::Failed,
                "Broken.jar",
                "plugins/Broken.jar: x is no jar"
            ),
        ]
    );
}

/// What a plugin that asked heard, and how often its data was dropped.
static HEARD: CheckedMutex<Vec<(u32, String)>> = CheckedMutex::new("test.heard", Vec::new());
static DROPPED: AtomicU32 = AtomicU32::new(0);

unsafe extern "C" fn heard(_: *mut c_void, ctx: abi::Ctx, end: *const PluginChange) -> Status {
    assert!(!ctx.is_null());
    // SAFETY: the host's record, valid for the call.
    let (result, text) = unsafe { ((*end).result, (*end).text.to_str().expect("UTF-8")) };
    HEARD
        .lock()
        .expect("the list")
        .push((result, text.to_owned()));
    status::OK
}

unsafe extern "C" fn dropped(_: *mut c_void) {
    DROPPED.fetch_add(1, Ordering::SeqCst);
}

#[test]
fn a_plugin_hears_the_end_in_a_later_call_and_its_data_drops_once() {
    let host = running();
    let server = Arc::new(Server::default());
    host.set_server(Arc::clone(&server) as Arc<dyn ServerHost>);
    let shop = serialized(&host, "shop");
    let call: HostCall<'_> = on(&host, &shop);
    let spec = ChangeSpec {
        size: size_of::<ChangeSpec>(),
        done: heard,
        drop: Some(dropped),
        user: std::ptr::null_mut(),
    };
    let refused = call.set_plugin_enabled("shop", false, &spec);
    assert_eq!(refused.map_err(|e| e.code), Err(status::DENIED));
    let empty = call.load_plugin(" ", &spec);
    assert_eq!(empty.map_err(|e| e.code), Err(status::INVALID_ARGUMENT));
    assert_eq!(DROPPED.load(Ordering::SeqCst), 0, "the caller keeps it");

    let reply = |end| {
        let reply = server.changes.lock().expect("the changes").remove(0);
        reply(end);
    };
    assert!(call.set_plugin_enabled("gui", false, &spec).is_ok());
    shop.call("a call", || {
        reply(crate::ChangeEnd {
            result: change_result::OFF,
            text: "saved".to_owned(),
        });
        assert!(HEARD.lock().expect("the list").is_empty());
        status::OK
    });
    host.run_global_tasks(1, &mut NoWorlds);
    let heard = HEARD.lock().expect("the list").clone();
    assert_eq!(heard, [(change_result::OFF, "saved".to_owned())]);
    assert_eq!(DROPPED.load(Ordering::SeqCst), 1);

    // The plugin that asked is off by then: it hears nothing, its data goes.
    assert!(call.load_plugin("Gui.jar", &spec).is_ok());
    shop.enabled.store(false, Ordering::Release);
    reply(crate::ChangeEnd::failed("late"));
    host.run_global_tasks(2, &mut NoWorlds);
    assert_eq!(HEARD.lock().expect("the list").len(), 1);
    assert_eq!(DROPPED.load(Ordering::SeqCst), 2);
}

/// Tells that the server would save and end.
struct Ending(std::sync::mpsc::SyncSender<()>);

impl crate::StuckDisable for Ending {
    fn begins(&self) {}

    fn ended(&self) {}

    fn tell(&self) -> Duration {
        Duration::from_millis(20)
    }

    fn limit(&self) -> Option<Duration> {
        Some(Duration::from_millis(100))
    }

    fn stop_asked(&self) -> bool {
        false
    }

    fn end(&self) {
        let _ = self.0.send(());
    }
}

extern "C" fn hangs(_: *mut c_void, _: abi::Ctx) -> Status {
    loop {
        std::thread::park();
    }
}

/// The Java layer turns a plugin off in a task of its own: the server ends without one that
/// never returns there, too.
#[test]
fn a_plugin_its_manager_cannot_turn_off_ends_the_server() {
    let host = running();
    let layer = offer(&host, &TABLE, REPORTS);
    let (ending, ended) = std::sync::mpsc::sync_channel(1);
    host.on_stuck_disable(Box::new(Ending(ending)));
    let disable = manager_op::DISABLE;
    assert_eq!(
        host.manage(disable, "Hangs", &Sender::default(), None),
        Ok(())
    );
    let spec = abi::scheduler::TaskSpec {
        size: size_of::<abi::scheduler::TaskSpec>(),
        owner: abi::Owner {
            kind: abi::owner::EXCLUSIVE,
            world: abi::WorldHandle::NONE,
            pos: abi::BlockPos { x: 0, y: 0, z: 0 },
            entity: abi::Uuid::from_u128(0),
        },
        delay_ticks: 0,
        period_ticks: 0,
        run: hangs,
        drop: None,
        user: std::ptr::null_mut(),
        retired: None,
        flags: 0,
    };
    let request = crate::scheduler::Request::new(&host.inner, &spec, 0).expect("a valid task");
    let task = host.inner.tasks.schedule(&host.inner, &layer, &request);
    assert!(task.is_ok());
    // Stays in the task until the test's process ends.
    let thread = soulshale_platform::thread::named("Server thread".to_owned());
    let stuck = thread.spawn(move || {
        for tick in 1..4 {
            host.run_global_tasks(tick, &mut NoWorlds);
        }
    });
    assert!(stuck.is_ok());
    let ended = ended.recv_timeout(Duration::from_secs(20));
    assert_eq!(ended, Ok(()), "the server saves and ends");
}
