//! Turning a plugin on or off, loading and reloading one: the one way for `/soulshale plugins` and
//! for the plugins that ask for it (`lifecycle.set_plugin_enabled`, `load_plugin`).
//!
//! [`plan`] finds out who does it and refuses what cannot work; [`Plan::start`] does it on the
//! server thread between two ticks, after the command or the plugin's call ended. Who asked is
//! told through [`Tell`].

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use soulshale_abi::lifecycle::change_result;
use soulshale_abi::{Status, status};
use soulshale_plugin_host::api::Error;
use soulshale_plugin_host::{
    Change, ChangeEnd, ChangeReply, Sender, SwitchReply, Switched, Target, TargetKind, manager_op,
};

use crate::commands::plugin_switch;
use crate::frame::Frame;
use crate::global::Global;
use crate::server::Server;

/// Why nothing is done.
pub(crate) enum Refusal {
    /// There is no such plugin.
    Unknown(String),
    /// Several plugins have the name.
    Ambiguous(String, Vec<Target>),
    /// The plugin asks to be turned off itself.
    Itself(Target),
    /// The native plugin cannot stop while the server runs, and why.
    StaysOn(Target, String),
    /// Nothing runs plugins of this kind.
    NoManager,
    /// The file is a native plugin.
    NativeFile(String),
    /// The text is no name of a jar in the plugins folder.
    NoJar(String),
}

impl Refusal {
    fn status(&self) -> Status {
        match self {
            Refusal::Unknown(_) => status::NOT_FOUND,
            Refusal::Ambiguous(..) | Refusal::NoJar(_) | Refusal::NativeFile(_) => {
                status::INVALID_ARGUMENT
            }
            Refusal::Itself(_) | Refusal::StaysOn(..) => status::DENIED,
            Refusal::NoManager => status::UNSUPPORTED,
        }
    }
}

/// Who does it.
enum To {
    Native(Target),
    Child(Target),
    /// The plugin that hosts the Java plugins.
    Manager,
}

/// A change that can be started.
pub(crate) struct Plan {
    /// One of [`manager_op`].
    pub(crate) op: u32,
    /// The plugin's name, or the file.
    pub(crate) name: String,
    to: To,
    /// Turning it off leaves the server to operators (`plugins.required`).
    required: bool,
}

/// What happened to a [`Plan`].
pub(crate) enum Told {
    /// It is under way or done.
    Taken {
        /// Only operators can join until the plugin runs again.
        required: bool,
        /// Why the list of the plugins that are off was not changed.
        unsaved: Option<String>,
    },
    /// The end, before or after [`Told::Taken`]. Of plugins others run only when somebody follows
    /// it: their manager answers the sender itself.
    Ended(Switched),
    /// Nothing changed, and why.
    Cannot(String),
}

/// Hears of a change, on any thread.
pub(crate) type Tell = Arc<dyn Fn(Told) + Send + Sync>;

/// Finds the plugin `name` and who does `op` with it. `caller`: the plugin that asks.
pub(crate) fn plan(
    global: &Global,
    op: u32,
    name: &str,
    caller: Option<&str>,
) -> Result<Plan, Refusal> {
    let plugins = &global.plugin.plugins;
    let managed = plugins.plugin_manager().is_some();
    let by_manager = |name: &str, required| {
        let plan = Plan {
            op,
            name: name.to_owned(),
            to: To::Manager,
            required,
        };
        if managed {
            Ok(plan)
        } else {
            Err(Refusal::NoManager)
        }
    };
    if op == manager_op::LOAD {
        if is_native_library(name) {
            return Err(Refusal::NativeFile(name.to_owned()));
        }
        let plan = by_manager(name, false)?;
        return if is_jar_name(name) {
            Ok(plan)
        } else {
            Err(Refusal::NoJar(name.to_owned()))
        };
    }
    if op == manager_op::RELOAD {
        return by_manager(name, false);
    }
    let mut found = plugins.find_targets(name);
    if found.len() > 1 {
        return Err(Refusal::Ambiguous(name.to_owned(), found));
    }
    let Some(target) = found.pop() else {
        // A Java plugin that is not loaded: its layer finds the file.
        return by_manager(name, false).map_err(|_| Refusal::Unknown(name.to_owned()));
    };
    let off = op == manager_op::DISABLE;
    let required = off && plugins.is_required(&target);
    let name = target.name.clone();
    let to = match target.kind {
        TargetKind::Hosted => return by_manager(&target.id, required),
        TargetKind::Child => To::Child(target),
        TargetKind::Native if off && caller == Some(target.id.as_str()) => {
            return Err(Refusal::Itself(target));
        }
        TargetKind::Native => {
            if off && let Some(why) = plugins.stays_on(&target.id) {
                return Err(Refusal::StaysOn(target, why));
            }
            To::Native(target)
        }
    };
    Ok(Plan {
        op,
        name,
        to,
        required,
    })
}

impl Plan {
    /// Whether the manager of the Java plugins does it.
    pub(crate) fn by_manager(&self) -> bool {
        matches!(self.to, To::Manager)
    }

    /// Queues the change for the next global phase; false when the server does not run. `sender`
    /// gets the answers of the plugin that runs the target; `follow`: `tell` hears its end too.
    pub(crate) fn start(self, frame: &Frame, sender: Sender, follow: bool, tell: Tell) -> bool {
        frame.on_server(move |server| {
            tell(match self.run(server, &sender, follow, &tell) {
                Ok(unsaved) => Told::Taken {
                    required: self.required,
                    unsaved,
                },
                Err(why) => Told::Cannot(why),
            });
        })
    }

    fn run(
        &self,
        server: &mut Server,
        sender: &Sender,
        follow: bool,
        tell: &Tell,
    ) -> Result<Option<String>, String> {
        let plugins = server.global().plugin.plugins.clone();
        let on = self.op == manager_op::ENABLE;
        let end = || -> SwitchReply {
            let tell = Arc::clone(tell);
            Box::new(move |end| tell(Told::Ended(end)))
        };
        match &self.to {
            To::Native(target) if on => plugins.turn_on(&target.id, end()),
            To::Native(target) => server.turn_plugin_off(&target.id, end()),
            To::Child(target) => plugins.switch_child(target, on, sender, follow.then(end)),
            To::Manager => {
                // What loads jars from disk checks `plugins.openbukkit.pins` first.
                if self.op != manager_op::DISABLE {
                    server.hosted_jars_pinned()?;
                }
                plugins
                    .manage(self.op, &self.name, sender, follow.then(end))
                    .map(|()| None)
            }
        }
    }
}

/// Whether `file` names a native plugin library, which loads only at the start.
fn is_native_library(file: &str) -> bool {
    Path::new(file).extension().is_some_and(|e| {
        ["so", "dll", "dylib"]
            .iter()
            .any(|n| e.eq_ignore_ascii_case(n))
    })
}

/// Whether `file` is the name of a jar in the plugins folder itself, on every system.
fn is_jar_name(file: &str) -> bool {
    let stem = file
        .len()
        .checked_sub(4)
        .and_then(|at| file.split_at_checked(at))
        .filter(|(_, end)| end.eq_ignore_ascii_case(".jar"));
    stem.is_some_and(|(stem, _)| !stem.is_empty())
        && !file.contains(|c: char| matches!(c, '/' | '\\' | ':') || c.is_control())
}

/// Does `change` for the plugin `caller`; `reply` gets the end unless this fails.
pub(crate) fn for_plugin(
    frame: &Frame,
    change: Change<'_>,
    caller: &str,
    reply: ChangeReply,
) -> Result<(), Error> {
    let (op, name, what) = match change {
        Change::On(name) => (manager_op::ENABLE, name, "Turning on the plugin"),
        Change::Off(name) => (manager_op::DISABLE, name, "Turning off the plugin"),
        Change::Load(file) => (manager_op::LOAD, file, "Loading the plugin file"),
    };
    let plugins = frame.global.plugin.plugins.clone();
    let plan = plan(&frame.global, op, name.trim(), Some(caller)).map_err(|refusal| {
        let text = plugin_switch::refusal_text(op, &refusal).to_string_in(&|_| None);
        Error::new(refusal.status(), plugins.tidy(&text))
    })?;
    log::info!("[{caller}] {what} {}", plan.name);
    let waits = Mutex::new(Waits {
        reply: Some(reply),
        notes: None,
        end: None,
    });
    let tell = Arc::new(move |told| {
        let mut waits = waits.lock().unwrap_or_else(PoisonError::into_inner);
        let ended = waits.hear(op, told);
        drop(waits);
        if let Some((reply, mut end)) = ended {
            end.text = plugins.tidy(&end.text);
            reply(end);
        }
    });
    if plan.start(frame, Sender::default(), true, tell) {
        Ok(())
    } else {
        Err(Error::wrong_phase())
    }
}

/// What a plugin that asked waits for: that the change was taken, and its end, in any order.
struct Waits {
    reply: Option<ChangeReply>,
    notes: Option<Vec<String>>,
    end: Option<Switched>,
}

impl Waits {
    fn hear(&mut self, op: u32, told: Told) -> Option<(ChangeReply, ChangeEnd)> {
        match told {
            Told::Cannot(why) => return Some((self.reply.take()?, ChangeEnd::failed(why))),
            Told::Ended(end) => self.end = Some(end),
            Told::Taken { required, unsaved } => {
                let on = op != manager_op::DISABLE;
                let unsaved = unsaved.map(|e| plugin_switch::not_saved(on, e));
                let required = required.then(plugin_switch::operators_only);
                let notes = unsaved.into_iter().chain(required);
                self.notes = Some(notes.map(|n| n.to_string_in(&|_| None)).collect());
            }
        }
        if self.notes.is_none() || self.end.is_none() {
            return None;
        }
        let end = end_of(self.end.take()?, self.notes.take()?);
        Some((self.reply.take()?, end))
    }
}

fn end_of(end: Switched, mut notes: Vec<String>) -> ChangeEnd {
    let result = match &end {
        Switched::Off { .. } | Switched::StillRuns(_) => change_result::OFF,
        Switched::On { .. } => change_result::ON,
        Switched::NextStart(_) => change_result::NEXT_START,
        Switched::Failed(_) => change_result::FAILED,
    };
    notes.splice(
        0..0,
        plugin_switch::note(end).map(|note| note.to_string_in(&|_| None)),
    );
    ChangeEnd {
        result,
        text: notes.join(" "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_to_load_cannot_leave_the_plugins_folder() {
        for name in ["Shop.jar", "Shop 1.0.JAR", "..jar"] {
            assert!(is_jar_name(name), "{name}");
        }
        for name in [
            "../Shop.jar",
            "sub/Shop.jar",
            "/srv/Shop.jar",
            "..\\Shop.jar",
            "C:Shop.jar",
            "Shop.jar\0.jar",
            "Shop.zip",
            ".jar",
            "jar",
            "äjar",
            "",
        ] {
            assert!(!is_jar_name(name), "{name}");
        }
        assert!(is_native_library("hello.DLL") && is_native_library("libhello.so"));
        assert!(!is_native_library("Chunky.jar"));
    }

    #[test]
    fn a_plugin_hears_the_end_once_whatever_comes_first() {
        let taken = || Told::Taken {
            required: true,
            unsaved: Some("disk full".to_owned()),
        };
        let off = || Told::Ended(Switched::Off { pack: false });
        for told in [[taken(), off()], [off(), taken()]] {
            let mut waits = Waits {
                reply: Some(Box::new(|_| ())),
                notes: None,
                end: None,
            };
            let ends: Vec<ChangeEnd> = told
                .into_iter()
                .chain([off()])
                .filter_map(|told| waits.hear(manager_op::DISABLE, told))
                .map(|(_, end)| end)
                .collect();
            let [end] = &ends[..] else {
                panic!("{ends:?}");
            };
            assert_eq!(end.result, change_result::OFF);
            assert!(end.text.contains("disk full") && end.text.contains("operators"));
        }
    }
}
