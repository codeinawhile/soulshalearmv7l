//! `soulshale plugins enable|disable|load <plugin>` and `reload <plugin>` for plugins of every
//! kind: the name says which. [`crate::operator::plugin_change`] does it; this has the texts.

use std::sync::Arc;

use soulshale_command::Arg as ErrArg;
use soulshale_command::error::CommandError;
use soulshale_plugin_host::{Switched, Target, TargetKind, manager_op};
use soulshale_protocol::text::{Arg, Component, style};

use super::plugin_manager::{err, no_manager, started, t, value};
use super::soulshale_cmd::hinted;
use super::source::CommandSource;
use crate::global::Global;
use crate::operator::plugin_change::{Refusal, Told, plan};

/// Does `op` ([`manager_op`]) with the plugin or file `name`.
pub(super) fn run(
    op: u32,
    name: &str,
    source: &CommandSource,
    frame: &crate::frame::Frame,
) -> Result<i32, CommandError> {
    let global = &*frame.global;
    let plan = plan(global, op, name, None).map_err(|refusal| {
        let text = refusal_text(op, &refusal);
        CommandError::new("%s", vec![ErrArg::Component(Box::new(text))])
    })?;
    if frame.handle.get().is_none() {
        return Err(err("not_running", "The server is not running.", vec![]));
    }
    source.answer(&global.parts(), [started(op, &plan.name)]);
    let (to, name, by_manager) = (source.clone(), plan.name.clone(), plan.by_manager());
    let on = op != manager_op::DISABLE;
    let tell = move |told| match told {
        Told::Ended(end) => to.answer(&to.global(), ended(&name, end)),
        Told::Taken { required, unsaved } => {
            let required = required.then(|| {
                style::text(t(
                    "required",
                    "%s is in plugins.required, only operators can join until it runs again.",
                    vec![value(name.clone())],
                ))
            });
            for line in unsaved
                .map(|e| not_saved(on, e))
                .into_iter()
                .chain(required)
            {
                to.answer(&to.global(), [line]);
            }
        }
        Told::Cannot(why) if by_manager => to.refuse(
            &to.global(),
            t(
                "unavailable",
                "The plugins cannot be managed now: %s",
                vec![Arg::String(why)],
            ),
        ),
        Told::Cannot(why) => to.refuse(&to.global(), refusal(on, &name, why)),
    };
    plan.start(frame, source.plugin_sender(), false, Arc::new(tell));
    Ok(1)
}

/// The text of a refusal of `op`.
pub(crate) fn refusal_text(op: u32, why: &Refusal) -> Component {
    let on = op != manager_op::DISABLE;
    match why {
        Refusal::Unknown(name) => hinted(
            t("unknown", "There is no plugin %s.", vec![faulty(name)]),
            t(
                "unknown.hint",
                "%s lists them.",
                vec![Arg::Component(Box::new(style::run(
                    Component::text("/soulshale plugins"),
                    "/soulshale plugins",
                    Component::text("Click to show the plugins"),
                )))],
            ),
        ),
        Refusal::Ambiguous(name, found) => hinted(
            t(
                "ambiguous",
                "Several plugins are called %s.",
                vec![faulty(name)],
            ),
            t(
                "ambiguous.hint",
                "Say which one: %s",
                vec![value(keys(found))],
            ),
        ),
        Refusal::Itself(target) => refusal(
            on,
            &target.name,
            "a plugin cannot turn itself off".to_owned(),
        ),
        Refusal::StaysOn(target, why) => refusal(on, &target.name, why.clone()),
        Refusal::NoManager => no_manager(),
        Refusal::NativeFile(file) => t(
            "native",
            "Native plugins load when the server starts, restart it to load %s.",
            vec![value(file.clone())],
        ),
        Refusal::NoJar(file) => hinted(
            t(
                "no_jar",
                "%s is no file name of a plugin.",
                vec![faulty(file)],
            ),
            t(
                "no_jar.hint",
                "Give the name of a .jar in the plugins folder.",
                vec![],
            ),
        ),
    }
}

fn refusal(on: bool, name: &str, why: String) -> Component {
    let (key, fallback) = if on {
        ("cannot_enable", "%s cannot be enabled: %s")
    } else {
        ("cannot_disable", "%s cannot be disabled: %s")
    };
    t(key, fallback, vec![value(name), Arg::String(why)])
}

/// The change holds only until the next start.
pub(crate) fn not_saved(on: bool, e: String) -> Component {
    let (key, fallback) = if on {
        (
            "not_saved.on",
            "The list of disabled plugins was not changed, it is off again after a restart: %s",
        )
    } else {
        (
            "not_saved.off",
            "The list of disabled plugins was not changed, it is on again after a restart: %s",
        )
    };
    style::error(t(key, fallback, vec![Arg::String(e)]))
}

/// What a plugin that asked for an off reads of `plugins.required`.
pub(crate) fn operators_only() -> Component {
    t(
        "required.short",
        "It is in plugins.required, only operators can join until it runs again.",
        vec![],
    )
}

/// The answers when a plugin was turned on or off.
fn ended(name: &str, end: Switched) -> Vec<Component> {
    let name = value(name);
    let first = match &end {
        Switched::Off { .. } => style::text(t(
            "off",
            "%s is disabled and stays off, also after a restart, until you enable it.",
            vec![name],
        )),
        Switched::StillRuns(threads) => {
            return vec![style::text(t(
                "still_runs",
                "%s is disabled, you can enable it again once its work has ended: %s",
                vec![name, Arg::String(threads.join(", "))],
            ))];
        }
        Switched::On { .. } => style::text(t("on", "%s is enabled.", vec![name])),
        Switched::NextStart(what) => {
            return vec![style::text(t(
                "next_start",
                "%s starts when the server starts next, its %s is only read then.",
                vec![name, Arg::String(what.clone())],
            ))];
        }
        Switched::Failed(why) => {
            return vec![style::error(t(
                "failed",
                "%s did not start: %s",
                vec![name, Arg::String(why.clone())],
            ))];
        }
    };
    [first].into_iter().chain(note(end)).collect()
}

/// What to know about an end beside the result: the reason, or what is left of the plugin.
pub(crate) fn note(end: Switched) -> Option<Component> {
    let note = match end {
        Switched::Off { pack: true } => t(
            "off.pack",
            "Its data pack is still on, %s turns it off.",
            vec![Arg::Component(Box::new(style::usage(
                "/datapack disable",
                "<name>",
            )))],
        ),
        Switched::On { pack: true } => t(
            "on.pack",
            "Its data pack loads when the server starts next.",
            vec![],
        ),
        Switched::StillRuns(threads) => t(
            "still_runs.short",
            "It can be enabled again once its work has ended: %s",
            vec![Arg::String(threads.join(", "))],
        ),
        Switched::NextStart(what) => t(
            "next_start.short",
            "Its %s is only read when the server starts.",
            vec![Arg::String(what)],
        ),
        Switched::Failed(why) => Component::text(why),
        Switched::Off { .. } | Switched::On { .. } => return None,
    };
    Some(style::text(note))
}

/// The name that is wrong.
fn faulty(name: &str) -> Arg {
    Arg::Component(Box::new(style::faulty(name)))
}

fn keys(targets: &[Target]) -> String {
    let keys: Vec<&str> = targets.iter().map(|t| t.key.as_str()).collect();
    keys.join(", ")
}

/// The names for the tab completion: the plugins that can be turned on (`off`) or off.
pub(crate) fn names(global: &Global, off: bool) -> Vec<String> {
    let plugins = &global.plugin.plugins;
    let all = plugins.targets();
    let mut names: Vec<String> = all
        .iter()
        .filter(|t| t.running != off)
        .filter(|t| off || t.kind != TargetKind::Native || plugins.stays_on(&t.id).is_none())
        .map(|t| {
            let same = |o: &&Target| {
                o.name.eq_ignore_ascii_case(&t.name) || o.id.eq_ignore_ascii_case(&t.name)
            };
            if all.iter().filter(same).count() > 1 {
                t.key.clone()
            } else {
                t.name.clone()
            }
        })
        .collect();
    names.sort();
    names
}
