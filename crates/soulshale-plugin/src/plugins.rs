//! The other plugins: which there are, whether they run or not, and turning them on and off.
//!
//! ```no_run
//! use soulshale_plugin::plugins::{self, ChangeResult, PluginState};
//!
//! # fn run() -> soulshale_plugin::Result<()> {
//! for plugin in plugins::all()? {
//!     if plugin.state == PluginState::Failed {
//!         soulshale_plugin::warn!("{} does not run: {}", plugin.name, plugin.reason);
//!     }
//! }
//! plugins::set_enabled("shop", false, |_ctx, end| {
//!     if end.result == ChangeResult::Failed {
//!         soulshale_plugin::warn!("The shop stays on: {}", end.text);
//!     }
//!     Ok(())
//! })?;
//! # Ok(())
//! # }
//! ```
//!
//! They need `soulshale.lifecycle` 1.3; on an older server they answer
//! [`ErrorCode::Unsupported`](crate::ErrorCode::Unsupported). A WebAssembly plugin cannot turn
//! plugins on or off or load them.

use std::ffi::c_void;
use std::sync::{Mutex, PoisonError};

use soulshale_abi::lifecycle::{
    ChangeSpec, PluginChange, PluginStatus, change_result, plugin_state,
};
use soulshale_abi::{self as abi, Status, status};

pub use crate::calls::PluginKind;
use crate::ctx::Ctx;
use crate::entry::{Handover, drop_box, guard, report};
use crate::error::Result;
use crate::raw;
use crate::text::str;

/// A plugin on this server ([`all`]).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct PluginInfo {
    /// Its id; the name of a Java plugin.
    pub id: String,
    /// Names it for [`set_enabled`] also when another kind has a plugin of the same id:
    /// `native:<id>`, `wasm:<id>` or `java:<name>`.
    pub key: String,
    /// Its name.
    pub name: String,
    /// Its version.
    pub version: String,
    /// What it is.
    pub kind: PluginKind,
    /// The section `/plugins` lists it under (`WASM`, `Bukkit`, `Paper`); empty for a native one.
    pub group: String,
    /// What it does.
    pub state: PluginState,
    /// Why it does not run, or what of a running one failed; empty when nothing is known.
    pub reason: String,
    /// Its file or folder, as a path in the plugins folder; empty when it is not known.
    pub file: String,
}

/// What a plugin does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PluginState {
    /// It runs.
    Running,
    /// It is turned off.
    Disabled,
    /// It did not start, or crashed.
    Failed,
    /// It starts with the next start of the server.
    NextStart,
    /// It loads right now.
    Starting,
    /// A state this version of the SDK does not know.
    Unknown,
}

/// How a change of a plugin ended.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChangeEnd {
    /// What the plugin does now.
    pub result: ChangeResult,
    /// The reason after [`ChangeResult::Failed`], else what to know about it; may be empty.
    pub text: String,
}

/// What came of a change of a plugin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ChangeResult {
    /// It is off, also after a restart.
    Off,
    /// It runs.
    On,
    /// It runs from the next start of the server on.
    NextStart,
    /// It was not turned on, off or loaded.
    Failed,
}

/// Every plugin, whether it runs or not: native ones, WebAssembly ones and Java plugins.
pub fn all() -> Result<Vec<PluginInfo>> {
    let mut out = Vec::new();
    raw::lifecycle::all_plugins(&mut |p: &PluginStatus| {
        // SAFETY: the host's strings are valid during the push.
        let text = |s| unsafe { str(s) }.to_owned();
        out.push(PluginInfo {
            id: text(p.id),
            key: text(p.key),
            name: text(p.name),
            version: text(p.version),
            kind: PluginKind::from_raw(p.kind),
            group: text(p.group),
            state: match p.state {
                plugin_state::RUNNING => PluginState::Running,
                plugin_state::DISABLED => PluginState::Disabled,
                plugin_state::FAILED => PluginState::Failed,
                plugin_state::NEXT_START => PluginState::NextStart,
                plugin_state::STARTING => PluginState::Starting,
                _ => PluginState::Unknown,
            },
            reason: text(p.reason),
            file: text(p.file),
        });
    })?;
    Ok(out)
}

/// Turns a plugin on or off, also for the next starts, as `/soulshale plugins enable` and
/// `disable` do. `plugin` is its id, name or [`PluginInfo::key`].
///
/// It happens between two ticks, after the current call of this plugin ended. `done` gets the end
/// on the global owner, once, unless this plugin or the server stops before.
///
/// # Errors
/// `Denied` for this plugin itself and when `commands.blocked` has the command, `NotFound` for an
/// unknown plugin, `InvalidArgument` when several have the name. `done` does not run then.
pub fn set_enabled(
    plugin: &str,
    on: bool,
    done: impl FnOnce(&Ctx<'_>, ChangeEnd) -> Result<()> + Send + 'static,
) -> Result<()> {
    change(Box::new(done), |spec| {
        // SAFETY: the functions match `user`, which stays valid until the host drops it.
        unsafe { raw::lifecycle::set_plugin_enabled(plugin, on, spec) }
    })
}

/// Loads and enables a Java plugin whose jar was put into the plugins folder, as
/// `/soulshale plugins load` does. `file` is the name of the jar (`Shop.jar`), without a folder.
/// New native plugins load at the next start.
///
/// # Errors
/// As [`set_enabled`]; `InvalidArgument` for anything that is no name of a jar and `Unsupported`
/// on a server without the Open Bukkit Layer.
pub fn load(
    file: &str,
    done: impl FnOnce(&Ctx<'_>, ChangeEnd) -> Result<()> + Send + 'static,
) -> Result<()> {
    change(Box::new(done), |spec| {
        // SAFETY: as in `set_enabled`.
        unsafe { raw::lifecycle::load_plugin(file, spec) }
    })
}

type Done = Box<dyn FnOnce(&Ctx<'_>, ChangeEnd) -> Result<()> + Send>;
type User = Mutex<Option<Done>>;

fn change(done: Done, ask: impl FnOnce(&ChangeSpec) -> Result<()>) -> Result<()> {
    let user = Handover::<User>::new(Mutex::new(Some(done)));
    let spec = ChangeSpec {
        size: abi::size_of::<ChangeSpec>(),
        done: run_done,
        drop: Some(drop_box::<User>),
        user: user.user(),
    };
    let asked = ask(&spec);
    user.settle(asked)
}

unsafe extern "C" fn run_done(
    user: *mut c_void,
    ctx: abi::Ctx,
    end: *const PluginChange,
) -> Status {
    guard(|| {
        // SAFETY: `user` is the box of `change`, alive until the host drops it; the record is valid
        // for the call.
        let (Some(done), Some(end)) = (unsafe { (user.cast::<User>().as_ref(), end.as_ref()) })
        else {
            return status::INVALID_ARGUMENT;
        };
        let end = ChangeEnd {
            result: match end.result {
                change_result::OFF => ChangeResult::Off,
                change_result::ON => ChangeResult::On,
                change_result::NEXT_START => ChangeResult::NextStart,
                _ => ChangeResult::Failed,
            },
            // SAFETY: as above.
            text: unsafe { str(end.text) }.to_owned(),
        };
        let done = done.lock().unwrap_or_else(PoisonError::into_inner).take();
        let ctx = Ctx::new(ctx);
        report("the end of a plugin change", done.map(|f| f(&ctx, end)))
    })
}
