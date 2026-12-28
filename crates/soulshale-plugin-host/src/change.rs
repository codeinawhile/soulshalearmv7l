//! `lifecycle.set_plugin_enabled` and `load_plugin`: what a plugin asks for, and how it hears the
//! end. The server does the work, the same way as for `/soulshale plugins`
//! ([`ServerHost::change_plugin`](crate::ServerHost::change_plugin)).

use std::ffi::c_void;
use std::sync::{Arc, PoisonError};

use soulshale_abi::lifecycle::{ChangeFn, ChangeSpec, PluginChange, change_result};
use soulshale_abi::{self as abi, Status, Str, status};

use crate::api::{Caller, Error, Result};
use crate::interop::{contained, global_owner, schedule};
use crate::lockcheck::CheckedMutex;
use crate::user::UserData;
use crate::{Inner, Plugin};

/// A change of the plugins ([`crate::ServerHost::change_plugin`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change<'a> {
    /// Turns the plugin of this id, name or key on.
    On(&'a str),
    /// Turns it off.
    Off(&'a str),
    /// Loads this file of the plugins folder.
    Load(&'a str),
}

/// How a change ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangeEnd {
    /// One of [`change_result`].
    pub result: u32,
    /// What the operator would be told beside it.
    pub text: String,
}

/// Gets the end of a [`Change`], on any thread.
pub type ChangeReply = Box<dyn FnOnce(ChangeEnd) + Send>;

/// The longest id, name or file name in bytes.
const MAX_NAME: usize = 256;

/// The calling plugin's side of a change.
struct Asker {
    inner: Arc<Inner>,
    plugin: Arc<Plugin>,
    done: ChangeFn,
    user: UserData,
}

struct EndTask {
    asker: Asker,
    end: ChangeEnd,
}

impl Asker {
    /// Runs the plugin's `done` as its task on the global owner.
    fn tell(self, end: ChangeEnd) {
        let (inner, plugin) = (Arc::clone(&self.inner), Arc::clone(&self.plugin));
        if plugin.takes_calls() {
            let task = Box::new(EndTask { asker: self, end });
            let _ = schedule(&inner, &plugin, global_owner(), (run_end, drop_end), task);
        }
    }
}

unsafe extern "C" fn run_end(user: *mut c_void, ctx: abi::Ctx) -> Status {
    // SAFETY: the scheduler passes the box of `Asker::tell`, which it keeps until the drop.
    let task = unsafe { &*user.cast::<EndTask>() };
    let end = PluginChange {
        size: abi::size_of::<PluginChange>(),
        result: task.end.result,
        text: Str::new(&task.end.text),
    };
    // SAFETY: the plugin's function with its data; the record and the context live for the call.
    unsafe { (task.asker.done)(task.asker.user.ptr(), ctx, &raw const end) }
}

unsafe extern "C" fn drop_end(user: *mut c_void) {
    // SAFETY: the scheduler hands the box of `Asker::tell` back once.
    let task = unsafe { Box::from_raw(user.cast::<EndTask>()) };
    contained(|| {
        drop(task);
        status::OK
    });
}

impl Inner {
    /// Asks the server for `change` in the name of `plugin`; `spec` gets the end unless this
    /// fails.
    pub(crate) fn change_plugin(
        self: &Arc<Self>,
        plugin: &Arc<Plugin>,
        change: Change<'_>,
        spec: &ChangeSpec,
    ) -> Result<()> {
        if (spec.size as usize) < size_of::<ChangeSpec>() {
            return Err(Error::invalid("the change record is too small"));
        }
        let (Change::On(name) | Change::Off(name) | Change::Load(name)) = change;
        if name.trim().is_empty() || name.len() > MAX_NAME {
            return Err(Error::invalid("a plugin's name has 1 to 256 bytes"));
        }
        let server = self.server().ok_or_else(Error::wrong_phase)?;
        let asker = Asker {
            inner: Arc::clone(self),
            plugin: Arc::clone(plugin),
            done: spec.done,
            user: UserData::new(plugin, spec.user, spec.drop, "dropping a change's data"),
        };
        // Here until the end takes it: a refused change gives the data back.
        let asker = Arc::new(CheckedMutex::new("host.change", Some(asker)));
        let of_end = Arc::clone(&asker);
        let take = |from: &CheckedMutex<Option<Asker>>| {
            from.lock().unwrap_or_else(PoisonError::into_inner).take()
        };
        let reply = Box::new(move |end| {
            if let Some(asker) = take(&of_end) {
                asker.tell(end);
            }
        });
        let asked = server.change_plugin(&Caller::new(plugin), change, reply);
        if asked.is_err()
            && let Some(asker) = take(&asker)
        {
            asker.user.refuse();
        }
        asked
    }
}

impl ChangeEnd {
    /// It did not work, and why.
    pub fn failed(why: impl Into<String>) -> ChangeEnd {
        ChangeEnd {
            result: change_result::FAILED,
            text: why.into(),
        }
    }
}
