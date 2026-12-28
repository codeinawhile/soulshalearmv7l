//! The managers of the plugins that run inside other plugins: the services [`MANAGER_SERVICE`]
//! (Java plugins) and [`CHILD_MANAGER_SERVICE`] (child plugins). The host asks a manager to turn
//! a plugin on or off, and since version 2 of the services it hears how that ended.
//!
//! A request that is not answered yet is one entry of [`Managed`], and while there is one the
//! plugin is busy. Whoever takes the entry out answers it, so it ends exactly once: the manager,
//! the restart of its plugin, or the look per tick that finds the manager gone.

use std::ffi::c_void;
use std::sync::PoisonError;
use std::sync::atomic::{AtomicBool, Ordering};

use soulshale_abi::lifecycle::plugin_state;
use soulshale_abi::{self as abi, Status, status};
use soulshale_platform::time::{Duration, Instant};

use crate::list::{PluginEntry, PluginState};
use crate::lockcheck::CheckedMutex;
use crate::switch::{BUSY, SwitchReply, Switched, TargetKind};
use crate::{Inner, Plugin, PluginHost, Sender};

/// Name of the service a plugin that hosts plugins offers to manage them (version 1 or 2:
/// [`ManagerTable`]). Offering it also tells the server that the plugin can be restarted.
pub const MANAGER_SERVICE: &str = "soulshale.plugin-manager";

/// Name of the service a plugin that runs child plugins offers to turn them on and off
/// (version 1 or 2: [`ManagerTable`] with [`manager_op::ENABLE`], which loads or resumes the
/// child, and [`manager_op::DISABLE`], which stops and removes it). The name of a request is
/// the child's id.
pub const CHILD_MANAGER_SERVICE: &str = "soulshale.child-manager";

/// The version of the services since which a manager calls [`ManagerRequest::done`] and has
/// [`ManagerTable::plugins`].
const REPORTS: u32 = 2;

/// How long a request may stay unanswered.
const LATE: Duration = Duration::from_secs(300);

/// The table of a manager. A table of version 1 ends before `plugins`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ManagerTable {
    /// Size of this record in bytes.
    pub size: u32,
    /// Starts an operation of [`manager_op`] on a plugin, from any thread. The manager answers
    /// the sender itself, also later; it returns [`status::OK`] once it took the request, an
    /// error status when it cannot. In version 2 it then calls [`ManagerRequest::done`] once.
    pub run: unsafe extern "C" fn(request: *const ManagerRequest) -> Status,
    /// Since version 2. Hands a record per plugin the manager knows to `push`, also of those
    /// that did not load. Called from any thread, without the lock of a serialized plugin and
    /// also during another call of it: it must not wait and answers from what it noted before.
    pub plugins: unsafe extern "C" fn(state: *mut c_void, push: PushManaged),
}

/// The size of a table of version 1.
const FIRST_TABLE: usize = std::mem::offset_of!(ManagerTable, plugins);

/// Takes a record of [`ManagerTable::plugins`], valid for the call.
pub type PushManaged = unsafe extern "C" fn(state: *mut c_void, plugin: *const ManagedPlugin);

/// A request to a manager; valid for the call.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ManagerRequest {
    /// Size of this record in bytes.
    pub size: u32,
    /// One of [`manager_op`].
    pub op: u32,
    /// The plugin's name (a child's id), or the file name of a jar for [`manager_op::LOAD`].
    pub name: abi::Str,
    /// Who asked; the manager answers it.
    pub sender: *const abi::commands::Sender,
    /// Since version 2. Passed to `done`.
    pub ticket: u64,
    /// Since version 2. Tells the server how the operation ended, from any thread, once.
    pub done: unsafe extern "C" fn(ticket: u64, end: *const ManagerEnd),
}

/// How an operation ended ([`ManagerRequest::done`]); valid for the call.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ManagerEnd {
    /// Size of this record in bytes.
    pub size: u32,
    /// One of [`manager_end`].
    pub result: u32,
    /// Why it failed; the plugin's name with [`manager_end::RELOADS`].
    pub text: abi::Str,
}

/// What a manager tells of a plugin it runs ([`ManagerTable::plugins`]).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ManagedPlugin {
    /// Size of this record in bytes.
    pub size: u32,
    /// One of [`plugin_state`].
    pub state: u32,
    /// The name of a hosted plugin, the id of a child.
    pub id: abi::Str,
    /// Its name.
    pub name: abi::Str,
    /// Its version; may be empty.
    pub version: abi::Str,
    /// The section `/plugins` lists it under.
    pub group: abi::Str,
    /// Why it does not run; may be empty.
    pub reason: abi::Str,
    /// Its file; may be empty.
    pub file: abi::Str,
}

/// The operations of [`ManagerRequest::op`].
pub mod manager_op {
    /// Enables a disabled plugin (loads it first when it is not loaded).
    pub const ENABLE: u32 = 1;
    /// Disables a plugin and the plugins that need it.
    pub const DISABLE: u32 = 2;
    /// Loads a plugin, and the plugins that need it, anew from disk.
    pub const RELOAD: u32 = 3;
    /// Loads and enables a plugin file that is not loaded yet.
    pub const LOAD: u32 = 4;
}

/// The ends of [`ManagerEnd::result`].
pub mod manager_end {
    /// The plugin is off.
    pub const OFF: u32 = 0;
    /// It runs.
    pub const ON: u32 = 1;
    /// Nothing changed, or it does not run.
    pub const FAILED: u32 = 2;
    /// The manager itself is loaded anew with the plugin (`soulshale plugins reload`), which it
    /// asked the server for. The server answers after that. When the reload is refused, the
    /// manager calls `done` again with [`FAILED`].
    pub const RELOADS: u32 = 3;
}

/// A manager an enabled plugin offers.
#[derive(Clone, Copy)]
pub(crate) struct Manager {
    pub(crate) local: u32,
    /// Its first fields; the whole table when it reports.
    run: unsafe extern "C" fn(request: *const ManagerRequest) -> Status,
    plugins: Option<unsafe extern "C" fn(state: *mut c_void, push: PushManaged)>,
}

/// The requests managers have not answered.
#[derive(Default)]
pub(crate) struct Managed {
    /// Whether there are any, read once per tick.
    active: AtomicBool,
    state: CheckedMutex<Waits>,
}

#[derive(Default)]
struct Waits {
    last: u32,
    open: Vec<Wait>,
}

struct Wait {
    ticket: u64,
    manager: u32,
    op: u32,
    /// The name asked for.
    name: String,
    /// The manager is loaded anew with this plugin.
    reloads: Option<String>,
    since: Instant,
    reply: Option<SwitchReply>,
}

impl Managed {
    fn with<R>(&self, f: impl FnOnce(&mut Waits) -> R) -> R {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let result = f(&mut state);
        self.active.store(!state.open.is_empty(), Ordering::Release);
        result
    }

    /// Whether `manager` works on the plugin `name` right now.
    pub(crate) fn busy(&self, manager: u32, name: &str) -> bool {
        self.with(|state| state.busy(manager, name))
    }

    /// The plugin that `manager` was asked to turn off or load anew and did not answer for yet;
    /// one atomic load while nobody was asked.
    pub(crate) fn turning_off(&self, manager: u32) -> Option<String> {
        if !self.active.load(Ordering::Acquire) {
            return None;
        }
        self.with(|state| {
            let mut open = state.open.iter();
            let ends = |op| op == manager_op::DISABLE || op == manager_op::RELOAD;
            open.find(|w| w.manager == manager && ends(w.op))
                .map(|w| w.name.clone())
        })
    }

    fn take(&self, ticket: u64) -> Option<Wait> {
        self.with(|state| {
            let at = state.open.iter().position(|w| w.ticket == ticket)?;
            Some(state.open.swap_remove(at))
        })
    }

    /// Forgets a request its manager refused; whether it was still open.
    fn take_refused(&self, ticket: u64, result: Status) -> bool {
        result != status::OK && self.take(ticket).is_some()
    }

    fn take_all(&self, mut which: impl FnMut(&Wait) -> bool) -> Vec<Wait> {
        self.with(|state| state.open.extract_if(.., |w| which(w)).collect())
    }
}

impl Waits {
    fn busy(&self, manager: u32, name: &str) -> bool {
        let same = |n: &str| n.eq_ignore_ascii_case(name);
        self.open.iter().any(|w| {
            w.manager == manager && (same(&w.name) || w.reloads.as_deref().is_some_and(same))
        })
    }
}

impl Wait {
    fn end(self, end: Switched) {
        if let Some(reply) = self.reply {
            reply(end);
        }
    }
}

impl PluginHost {
    /// The id of the enabled plugin that offers [`MANAGER_SERVICE`], if any.
    pub fn plugin_manager(&self) -> Option<String> {
        let local = self.manager_named(MANAGER_SERVICE, None)?.local;
        self.inner.plugin(local).map(|p| p.id().to_owned())
    }

    /// The manager an enabled plugin (`local`, when given) offers as the service `name`.
    pub(crate) fn manager_named(&self, name: &str, local: Option<u32>) -> Option<Manager> {
        let services = self
            .inner
            .services
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        let service = services.iter().find(|s| {
            s.name == name && s.version >= 1 && local.is_none_or(|local| s.plugin == local)
        })?;
        let plugin = self.inner.plugin(service.plugin)?;
        if !plugin.enabled.load(Ordering::Acquire) {
            return None;
        }
        let table = service.table.0.cast::<ManagerTable>();
        // SAFETY: the plugin offers a table of this layout under this name and version; the
        // size is checked before the functions are read.
        let size = unsafe { table.cast::<u32>().read() } as usize;
        if size < FIRST_TABLE {
            return None;
        }
        let reports = service.version >= REPORTS && size >= size_of::<ManagerTable>();
        Some(Manager {
            local: service.plugin,
            // SAFETY: as above, the table is large enough.
            run: unsafe { (&raw const (*table).run).read() },
            // SAFETY: as above.
            plugins: reports.then(|| unsafe { (&raw const (*table).plugins).read() }),
        })
    }

    /// Hands an operation of [`manager_op`] on the hosted plugin (or jar file) `name` to the
    /// plugin manager, which answers `sender` itself. `reply` gets the end, on any thread; with
    /// `None` nobody waits for it.
    ///
    /// # Errors
    /// When no plugin offers the manager, it refused the request, it works on the plugin
    /// already, or it cannot tell the end `reply` waits for.
    pub fn manage(
        &self,
        op: u32,
        name: &str,
        sender: &Sender,
        reply: Option<SwitchReply>,
    ) -> Result<(), String> {
        let manager = self
            .manager_named(MANAGER_SERVICE, None)
            .ok_or("no plugin manages plugins on this server")?;
        self.ask_manager(manager, op, name, sender, reply)
    }

    pub(crate) fn ask_manager(
        &self,
        manager: Manager,
        op: u32,
        name: &str,
        sender: &Sender,
        reply: Option<SwitchReply>,
    ) -> Result<(), String> {
        let inner = &self.inner;
        let plugin = inner
            .plugin(manager.local)
            .ok_or("the plugin manager is gone")?;
        let mut ticket = 0;
        if manager.plugins.is_some() {
            // A refused one drops after the lock.
            let mut reply = Some(reply);
            ticket = inner.managed.with(|state| {
                if state.busy(manager.local, name) {
                    return Err(BUSY);
                }
                state.last = state.last.wrapping_add(1);
                let ticket = (u64::from(plugin.abi_id) << 32) | u64::from(state.last);
                state.open.push(Wait {
                    ticket,
                    manager: manager.local,
                    op,
                    name: name.to_owned(),
                    reloads: None,
                    since: soulshale_platform::time::now(),
                    reply: reply.take().flatten(),
                });
                Ok(ticket)
            })?;
        } else if reply.is_some() {
            return Err(format!(
                "{} is too old to say when it is done: update it",
                plugin.id()
            ));
        }
        let raw_sender = crate::commands::encode_sender(inner, sender);
        let request = ManagerRequest {
            size: abi::size_of::<ManagerRequest>(),
            op,
            name: abi::Str::new(name),
            sender: &raw const raw_sender,
            ticket,
            done: manager_done,
        };
        // SAFETY: the plugin's function with a request that lives for the call.
        let result = plugin.call("the plugin manager", || unsafe {
            (manager.run)(&raw const request)
        });
        // One that was answered already is not refused as well.
        let open = inner.managed.take_refused(ticket, result);
        if result == status::OK || (manager.plugins.is_some() && !open) {
            Ok(())
        } else {
            Err(format!("the plugin manager refused it (status {result})"))
        }
    }

    /// Ends the requests whose manager went away or never answered. Call once per tick; one
    /// atomic load while there are none.
    pub(crate) fn finish_managed(&self) {
        let inner = &self.inner;
        if !inner.managed.active.load(Ordering::Acquire) {
            return;
        }
        let restarting = inner.restart.reloading().map(|(local, _)| local);
        let live: Vec<bool> = inner
            .plugins
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|p| p.enabled.load(Ordering::Acquire))
            .collect();
        let gone = |local: u32| {
            let runs = usize::try_from(local).ok().and_then(|i| live.get(i));
            Some(local) != restarting && runs != Some(&true)
        };
        let ended = inner
            .managed
            .take_all(|w| gone(w.manager) || w.since.elapsed() >= LATE);
        for wait in ended {
            let why = if gone(wait.manager) {
                "the plugin that runs it stopped before it was done"
            } else {
                "the plugin that runs it did not say in time how it ended"
            };
            wait.end(Switched::Failed(why.to_owned()));
        }
    }

    /// The restart of the plugin `local` ended: answers what it was asked before, by what its
    /// plugins do now.
    pub(crate) fn manager_restarted(&self, local: u32, result: &Result<(), String>) {
        let waits = self.inner.managed.take_all(|w| w.manager == local);
        if waits.is_empty() {
            return;
        }
        let running: Vec<String> = {
            let hosted = self.inner.hosted.read();
            let hosted = hosted.unwrap_or_else(PoisonError::into_inner);
            let own = hosted.iter().filter(|(host, _)| *host == local);
            own.flat_map(|(_, entries)| entries.iter().filter(|e| e.enabled))
                .map(|e| e.name.clone())
                .collect()
        };
        for wait in waits {
            let name = wait.reloads.as_deref().unwrap_or(&wait.name);
            let runs = running.iter().any(|n| n.eq_ignore_ascii_case(name));
            let end = match result {
                Err(e) => Switched::Failed(format!("the Java plugins did not load anew: {e}")),
                Ok(()) if wait.op == manager_op::DISABLE && !runs => Switched::Off { pack: false },
                Ok(()) if wait.op != manager_op::DISABLE && runs => Switched::On { pack: false },
                Ok(()) => Switched::Failed(
                    "all Java plugins were loaded anew before it was done; the server log says more"
                        .to_owned(),
                ),
            };
            wait.end(end);
        }
    }

    /// The manager cannot be loaded anew ([`manager_end::RELOADS`]).
    pub fn manager_not_restarted(&self, why: &str) {
        for wait in self.inner.managed.take_all(|w| w.reloads.is_some()) {
            wait.end(Switched::Failed(why.to_owned()));
        }
    }

    /// Completes `list` with what the managers know of their plugins.
    pub(crate) fn add_managed(&self, list: &mut Vec<PluginEntry>) {
        for (service, kind) in [
            (CHILD_MANAGER_SERVICE, TargetKind::Child),
            (MANAGER_SERVICE, TargetKind::Hosted),
        ] {
            let Some(manager) = self.manager_named(service, None) else {
                continue;
            };
            let (Some(tell), Some(plugin)) = (manager.plugins, self.inner.plugin(manager.local))
            else {
                continue;
            };
            let mut told: Vec<PluginEntry> = Vec::new();
            let state = (&raw mut told).cast();
            // SAFETY: the manager's function; the list outlives the call.
            plugin.call_told(|| unsafe {
                tell(state, push_managed);
                status::OK
            });
            for mut one in told {
                one.kind = kind;
                merge(list, one);
            }
        }
    }
}

/// Adds what a manager told of a plugin to its entry, or the plugin when it is not listed.
fn merge(list: &mut Vec<PluginEntry>, told: PluginEntry) {
    let known = list
        .iter_mut()
        .find(|e| e.kind == told.kind && e.id.eq_ignore_ascii_case(&told.id));
    let Some(entry) = known else {
        if told.state != PluginState::Running {
            list.push(told);
        }
        return;
    };
    entry.file = told.file;
    // The list of the plugins that are off is the server's for children.
    let unknown = entry.state == PluginState::Failed || entry.kind == TargetKind::Hosted;
    if entry.state != PluginState::Running && told.state != PluginState::Running && unknown {
        entry.state = told.state;
        if entry.reason.is_empty() || !told.reason.is_empty() {
            entry.reason = told.reason;
        }
    }
}

unsafe extern "C" fn push_managed(state: *mut c_void, plugin: *const ManagedPlugin) {
    // SAFETY: the list of `add_managed`, alive during the manager's call, and the manager's
    // record, valid for this one.
    let (list, raw) = unsafe { (state.cast::<Vec<PluginEntry>>().as_mut(), plugin.as_ref()) };
    let (Some(list), Some(raw)) = (list, raw) else {
        return;
    };
    if (raw.size as usize) < size_of::<ManagedPlugin>()
        || list.len() >= abi::hosting::hosting_limits::MAX_HOSTED_PLUGINS as usize
    {
        return;
    }
    // SAFETY: the record's strings are valid for the call.
    let text = |s: abi::Str| unsafe { s.to_str() }.unwrap_or_default().to_owned();
    let state = PluginState::from_abi(raw.state);
    list.push(PluginEntry {
        id: text(raw.id),
        name: text(raw.name),
        version: text(raw.version),
        group: Some(text(raw.group)).filter(|g| !g.is_empty()),
        enabled: state == PluginState::Running,
        state,
        reason: text(raw.reason),
        file: text(raw.file),
        ..PluginEntry::default()
    });
}

/// [`ManagerRequest::done`].
unsafe extern "C" fn manager_done(ticket: u64, end: *const ManagerEnd) {
    let end = || {
        // SAFETY: the manager's record, valid for the call.
        let end = unsafe { end.as_ref() }?;
        if (end.size as usize) < size_of::<ManagerEnd>() {
            return None;
        }
        let (inner, _) = Inner::resolve_stopped(u32::try_from(ticket >> 32).ok()?)?;
        // SAFETY: as above.
        let text = unsafe { end.text.to_str() }.unwrap_or_default().to_owned();
        if end.result == manager_end::RELOADS {
            inner.managed.with(|state| {
                if let Some(wait) = state.open.iter_mut().find(|w| w.ticket == ticket) {
                    wait.reloads = Some(text);
                }
            });
            return None;
        }
        let wait = inner.managed.take(ticket)?;
        wait.end(match end.result {
            manager_end::OFF => Switched::Off { pack: false },
            manager_end::ON => Switched::On { pack: false },
            _ => Switched::Failed(text),
        });
        Some(())
    };
    crate::interop::contained(|| {
        end();
        status::OK
    });
}

impl Plugin {
    /// A call for what the plugin noted ([`ManagerTable::plugins`]): without the lock of a
    /// serialized plugin, also nested in another call of it.
    fn call_told(&self, f: impl FnOnce() -> Status) -> Status {
        if !self.takes_calls() {
            return status::DISABLED;
        }
        self.enter(
            "its list of plugins",
            Some((u32::MAX, true)),
            false,
            (),
            |()| f(),
        )
    }
}

impl PluginState {
    fn from_abi(state: u32) -> PluginState {
        match state {
            plugin_state::RUNNING => PluginState::Running,
            plugin_state::DISABLED => PluginState::Disabled,
            plugin_state::NEXT_START => PluginState::NextStart,
            plugin_state::STARTING => PluginState::Starting,
            _ => PluginState::Failed,
        }
    }
}

#[cfg(test)]
#[path = "manager_tests.rs"]
mod tests;
