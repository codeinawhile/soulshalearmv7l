//! A plugin that turns others on and off (`lifecycle.set_plugin_enabled`): under the rules of
//! `/soulshale plugins`, and only after its own call ended.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use soulshale_abi::hosting::ChildPlugin;
use soulshale_abi::lifecycle::{ChangeSpec, Lifecycle, PluginChange};
use soulshale_abi::{self as abi, HostRoot, PluginId, Status, Str, size_of, status};
use soulshale_plugin::plugins::{self, ChangeResult, PluginKind, PluginState};
use soulshale_plugin::{Command, ErrorCode, Load, Plugin, raw};
use soulshale_plugin_host::{
    CHILD_MANAGER_SERVICE, ManagedPlugin, ManagerEnd, ManagerRequest, ManagerTable, Switched,
    manager_end,
};

use super::*;

/// What the plugin turns on (or off) with its next command.
static ASKS: Mutex<(&str, bool)> = Mutex::new(("", false));
/// The answers to it, and the ends it heard of.
static ANSWERS: Mutex<Vec<Result<(), ErrorCode>>> = Mutex::new(Vec::new());
static ENDS: Mutex<Vec<ChangeResult>> = Mutex::new(Vec::new());
/// Whether the command runs right now, and how often the guest's manager was asked meanwhile.
static IN_COMMAND: AtomicBool = AtomicBool::new(false);
static EARLY: AtomicU32 = AtomicU32::new(0);
/// The server's functions, and the guest's number.
static ROOT: OnceLock<&HostRoot> = OnceLock::new();
static GUEST: AtomicU32 = AtomicU32::new(0);

/// A plugin that runs another one in a sandbox and turns plugins on and off.
struct Layer;

unsafe extern "C" fn manage(request: *const ManagerRequest) -> Status {
    if IN_COMMAND.load(Ordering::Relaxed) {
        EARLY.fetch_add(1, Ordering::Relaxed);
    }
    let end = ManagerEnd {
        size: size_of::<ManagerEnd>(),
        result: manager_end::OFF,
        text: Str::EMPTY,
    };
    // SAFETY: the server's request and function; the records live for the call.
    unsafe { ((*request).done)((*request).ticket, &raw const end) };
    status::OK
}

unsafe extern "C" fn no_plugins(
    _: *mut std::ffi::c_void,
    _: unsafe extern "C" fn(*mut std::ffi::c_void, *const ManagedPlugin),
) {
}

static MANAGER: ManagerTable = ManagerTable {
    size: size_of::<ManagerTable>(),
    run: manage,
    plugins: no_plugins,
};

impl Plugin for Layer {
    fn load(load: &mut Load<Self>) -> soulshale_plugin::Result<Self> {
        load.command(Command::literal("turn").executes(|_, _, _| {
            IN_COMMAND.store(true, Ordering::Relaxed);
            let (id, on) = *ASKS.lock().unwrap();
            let answer = plugins::set_enabled(id, on, |_, end| {
                ENDS.lock().unwrap().push(end.result);
                Ok(())
            });
            ANSWERS.lock().unwrap().push(answer.map_err(|e| e.code()));
            let guest = plugins::all()?.into_iter().find(|p| p.id == "guest");
            let guest = guest.expect("the guest is listed");
            assert_eq!(guest.kind, PluginKind::Sandboxed);
            assert_eq!(guest.state, PluginState::Running, "not during this call");
            IN_COMMAND.store(false, Ordering::Relaxed);
            Ok(1)
        }))?;
        soulshale_plugin::provide_service(CHILD_MANAGER_SERVICE, 2, &MANAGER)?;
        let guest = ChildPlugin {
            size: size_of::<ChildPlugin>(),
            id: Str::new("guest"),
            name: Str::new("guest"),
            version: Str::new("1"),
            description: Str::EMPTY,
            authors: Str::EMPTY,
            website: Str::EMPTY,
            group: Str::EMPTY,
            flags: 0,
            sha256: Str::EMPTY,
        };
        // SAFETY: the record and its strings live during the call.
        let guest = unsafe { raw::hosting::add_child(&guest) }?;
        GUEST.store(guest, Ordering::Relaxed);
        Ok(Self)
    }
}

/// The SDK's `load`, which notes the server's functions first.
unsafe extern "C" fn load(root: *const HostRoot, id: PluginId) -> Status {
    // SAFETY: the server's table lives as long as the process.
    let _ = ROOT.set(unsafe { &*root });
    // SAFETY: the arguments of this call.
    unsafe { ((*sdk()).load)(root, id) }
}

fn sdk() -> *const abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Layer>>()
}

extern "C" fn entry() -> *const abi::PluginInfo {
    // SAFETY: the SDK's record is static.
    Box::leak(Box::new(abi::PluginInfo {
        load,
        ..unsafe { *sdk() }
    }))
}

unsafe extern "C" fn never(
    _: *mut std::ffi::c_void,
    _: abi::Ctx,
    _: *const PluginChange,
) -> Status {
    panic!("a refused change ends nowhere");
}

/// What the server answers the guest that asks itself.
fn asked_by_the_guest() -> Status {
    let guest = GUEST.load(Ordering::Relaxed);
    let root = ROOT.get().expect("the plugin loaded");
    let mut minor = 0;
    // SAFETY: the server's functions; the records live for the calls.
    unsafe {
        let name = Str::new(Lifecycle::NAME);
        let table = (root.interface)(guest, name, Lifecycle::MAJOR, 3, &raw mut minor);
        let spec = ChangeSpec {
            size: size_of::<ChangeSpec>(),
            done: never,
            drop: None,
            user: std::ptr::null_mut(),
        };
        let table = &*table.cast::<Lifecycle>();
        (table.set_plugin_enabled)(guest, Str::new("layer"), 0, &raw const spec)
    }
}

#[test]
fn a_plugin_turns_others_off_under_the_rules_of_the_command() {
    if !own_process::is_own(
        module_path!(),
        "a_plugin_turns_others_off_under_the_rules_of_the_command",
    ) {
        return;
    }
    let blocked = "[commands]\nblocked = [\"soulshale plugins enable\"]\n";
    let (dir, mut server) = start("plugin-switching", blocked);
    let host = server.global.plugin.plugins.clone();
    let manifest =
        "id = \"layer\"\nname = \"layer\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"l\"\n";
    host.load_linked(manifest, entry).expect("the plugin loads");
    let on = host.enable_linked("layer", &mut lent::LentWorlds::new(&mut server));
    assert_eq!(on, Switched::On { pack: false });
    server.step_once();

    let mut turn = |id, on| {
        *ASKS.lock().unwrap() = (id, on);
        server.handle().plugin_console("turn".to_owned(), false);
        for _ in 0..4 {
            server.step_once();
        }
        let answers = std::mem::take(&mut *ANSWERS.lock().unwrap());
        (answers, std::mem::take(&mut *ENDS.lock().unwrap()))
    };
    let refused = |code| (vec![Err(code)], Vec::new());
    assert_eq!(turn("guest", true), refused(ErrorCode::Denied), "blocked");
    assert_eq!(turn("layer", false), refused(ErrorCode::Denied), "itself");
    assert_eq!(turn("nobody", false), refused(ErrorCode::NotFound));
    assert_eq!(asked_by_the_guest(), status::DENIED);
    let off = turn("guest", false);
    assert_eq!(off, (vec![Ok(())], vec![ChangeResult::Off]));
    assert_eq!(EARLY.load(Ordering::Relaxed), 0);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
