//! `soulshale plugins` (#568): the plugins with their state and version, and the manager of
//! the plugins a plugin hosts (the Open Bukkit Layer's Java plugins): `reload` loads all of
//! them anew while players stay online, `reload <plugin>` and `load <file>` act on one.
//! `enable` and `disable` act on one plugin of any kind. [`super::plugin_switch`] does the single
//! operations; reloading all restarts the hosting plugin (`PluginHost::restart`).

use soulshale_command::Arg as ErrArg;
use soulshale_command::Parsed;
use soulshale_command::error::CommandError;
use soulshale_command_exec::syntax::{CommandId, SoulshaleOp};
use soulshale_plugin_host::{PluginEntry, PluginState, RestartDone, manager_op};
use soulshale_protocol::text::{Arg, Component, style};

use super::source::CommandSource;
use crate::global::Global;
use crate::server::Server;

/// Answers a reload of all hosted plugins once it ended.
pub(crate) type Reply = Box<dyn FnOnce(&Global, Vec<Component>) + Send>;

/// A text of these commands: key `soulshale.command.plugins.<key>`, English fallback.
pub(super) fn t(key: &str, fallback: &str, args: Vec<Arg>) -> Component {
    Component::translatable_args(format!("soulshale.command.plugins.{key}"), args)
        .fallback(fallback)
}

pub(super) fn value(text: impl Into<String>) -> Arg {
    Arg::Component(Box::new(style::value(text)))
}

pub(super) fn err(key: &str, fallback: &str, args: Vec<Arg>) -> CommandError {
    CommandError::new(
        "%s",
        vec![ErrArg::Component(Box::new(t(key, fallback, args)))],
    )
}

/// Runs a `soulshale plugins` subcommand.
pub(crate) fn run(
    op: SoulshaleOp,
    parsed: &Parsed<CommandId>,
    source: &CommandSource,
    frame: &crate::frame::Frame,
) -> Result<i32, CommandError> {
    let global = &*frame.global;
    let name = |arg: &str| {
        parsed
            .args
            .string(arg)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    };
    let (code, target) = match op {
        SoulshaleOp::Plugins => return Ok(list(source, global, super::admin_cmd::page(parsed))),
        SoulshaleOp::PluginsReload => match name("plugin") {
            Some(plugin) => (manager_op::RELOAD, plugin),
            None => return reload_all(source, frame),
        },
        SoulshaleOp::PluginsEnable => (manager_op::ENABLE, name("plugin").unwrap_or_default()),
        SoulshaleOp::PluginsDisable => (manager_op::DISABLE, name("plugin").unwrap_or_default()),
        _ => match name("file") {
            Some(file) => (manager_op::LOAD, file),
            None => return Ok(load_choices(source, global)),
        },
    };
    super::plugin_switch::run(code, &target, source, frame)
}

/// Why nothing can load or reload a plugin while the server runs: no installed
/// plugin hosts plugins.
pub(super) fn no_manager() -> Component {
    super::soulshale_cmd::hinted(
        t(
            "no_manager",
            "No installed plugin manages plugins while the server runs.",
            vec![],
        ),
        t(
            "no_manager.hint",
            "Java plugins need the Open Bukkit Layer, other plugins load when the server starts.",
            vec![],
        ),
    )
}

/// The first answer of an operation the hosting plugin does in its next tick; it answers
/// with the result itself.
pub(super) fn started(code: u32, target: &str) -> Component {
    let (key, fallback) = match code {
        manager_op::LOAD => ("loading", "Loading plugins/%s."),
        manager_op::ENABLE => ("enabling", "Enabling %s."),
        manager_op::DISABLE => ("disabling", "Disabling %s."),
        _ => ("reloading_one", "Reloading %s."),
    };
    style::text(t(key, fallback, vec![value(target)]))
}

/// `soulshale plugins load` without a file: the jars of the plugins folder to choose from,
/// a click fills in the command.
fn load_choices(source: &CommandSource, global: &Global) -> i32 {
    let files = files(global);
    source.answer(
        &global.parts(),
        load_choices_lines(&files, global.plugin.plugins.plugin_manager().is_some()),
    );
    i32::try_from(files.len()).unwrap_or(i32::MAX)
}

fn load_choices_lines(files: &[String], managed: bool) -> Vec<Component> {
    if !managed {
        return vec![no_manager()];
    }
    if files.is_empty() {
        return vec![super::soulshale_cmd::hinted(
            t(
                "load.none",
                "There is no plugin jar in the plugins folder.",
                vec![],
            ),
            t(
                "load.none.hint",
                "Put one there, then type %s.",
                vec![Arg::Component(Box::new(style::usage(
                    "/soulshale plugins load",
                    "<file>",
                )))],
            ),
        )];
    }
    let mut lines = vec![style::title(t(
        "load.choose",
        "Plugin jars: %s",
        vec![Arg::String(files.len().to_string())],
    ))];
    lines.extend(files.iter().map(|file| {
        style::fill(
            Component::text(file.clone()),
            &format!("/soulshale plugins load {file}"),
            Component::text("Click to fill in the command that loads and enables it"),
        )
    }));
    lines
}

/// Plugins per page of the list.
const PER_PAGE: usize = 10;

/// `soulshale plugins [list [<page>]]`: a line per plugin, native ones first, then the hosted
/// ones by group, each with version and state.
fn list(source: &CommandSource, global: &Global, page: usize) -> i32 {
    let entries = global.plugin.plugins.overview();
    let managed = global.plugin.plugins.plugin_manager().is_some();
    source.answer(&global.parts(), list_lines(&entries, managed, page));
    i32::try_from(entries.len()).unwrap_or(i32::MAX)
}

fn list_lines(entries: &[PluginEntry], managed: bool, page: usize) -> Vec<Component> {
    let mut sorted: Vec<&PluginEntry> = entries.iter().collect();
    sorted.sort_by_key(|e| (e.group.clone(), e.name.to_lowercase()));
    let (shown, page, pages) = style::page(&sorted, page, PER_PAGE);
    let mut lines = vec![style::title_page(
        t(
            "list",
            "Plugins: %s",
            vec![Arg::String(entries.len().to_string())],
        ),
        page,
        pages,
    )];
    if entries.is_empty() {
        lines.push(style::text(t(
            "list.none",
            "No plugins are installed.",
            vec![],
        )));
    }
    for entry in shown {
        let failing = entry.enabled && !entry.reason.is_empty();
        let state = match entry.state {
            PluginState::Running if failing => {
                style::error(t("failing", "enabled, failing", vec![]))
            }
            PluginState::Running => style::text(t("enabled", "enabled", vec![])),
            PluginState::Disabled => style::error(t("disabled", "disabled", vec![])),
            PluginState::Failed => style::error(t("failed.state", "failed", vec![])),
            PluginState::NextStart => {
                style::text(t("next_start.state", "waits for a restart", vec![]))
            }
            PluginState::Starting => style::text(t("starting", "starting", vec![])),
        };
        let mut hover = entry.name.clone();
        if !entry.description.is_empty() {
            hover.push('\n');
            hover.push_str(&entry.description);
        }
        if !entry.authors.is_empty() {
            hover.push_str("\nBy ");
            hover.push_str(&entry.authors.join(", "));
        }
        if !entry.reason.is_empty() {
            hover.push_str("\nWhy: ");
            hover.push_str(&entry.reason);
        }
        if !entry.file.is_empty() {
            hover.push_str("\nFile: plugins/");
            hover.push_str(&entry.file);
        }
        lines.push(style::hover(
            style::joined([
                named(entry),
                state,
                style::text(Component::text(
                    entry.group.as_deref().unwrap_or("Soulshale").to_owned(),
                )),
            ]),
            Component::text(hover),
        ));
    }
    lines.extend(style::pager("/soulshale plugins list", page, pages));
    let click = |label: &str, command: &str, what: &str| {
        style::fill(
            Component::text(label),
            command,
            Component::text(format!("{what}\nClick to put it into the chat field")),
        )
    };
    let mut clicks = Vec::new();
    if managed {
        clicks.push(click(
            "reload all",
            "/soulshale plugins reload",
            "Loads all Java plugins anew",
        ));
    }
    if !entries.is_empty() {
        clicks.push(click(
            "enable",
            "/soulshale plugins enable ",
            "Turns a plugin on",
        ));
        clicks.push(click(
            "disable",
            "/soulshale plugins disable ",
            "Turns a plugin off until you enable it again",
        ));
    }
    if managed {
        clicks.push(click(
            "load",
            "/soulshale plugins load ",
            "Loads a new jar from plugins/",
        ));
    }
    if !clicks.is_empty() {
        lines.push(style::joined(clicks));
    }
    lines
}

/// `Name 1.0`.
fn named(entry: &PluginEntry) -> Component {
    Component::empty()
        .append(style::value(entry.name.clone()))
        .append(style::colored(format!(" {}", entry.version), style::TEXT))
}

/// `soulshale plugins reload`: restarts the hosting plugin on the server thread; the summary
/// follows when it is enabled again.
fn reload_all(source: &CommandSource, frame: &crate::frame::Frame) -> Result<i32, CommandError> {
    let global = &*frame.global;
    if global.plugin.plugins.plugin_manager().is_none() {
        return Err(err(
            "none",
            "No installed plugin hosts plugins that can be reloaded.",
            vec![],
        ));
    }
    let handle = frame
        .handle
        .get()
        .ok_or_else(|| err("not_running", "The server is not running.", vec![]))?;
    let source = source.clone();
    handle.run_global(move |server: &mut Server| {
        source.answer(
            &source.global(),
            [style::text(t(
                "reloading",
                "Reloading all Java plugins.",
                vec![],
            ))],
        );
        let to = source.clone();
        let reply: Reply = Box::new(move |global, lines| {
            to.answer(&global.parts(), lines);
        });
        if let Err(e) = server.reload_hosted_plugins(reply, source.uuid().is_some()) {
            source.refuse(
                &source.global(),
                t(
                    "reload_failed",
                    "The plugins were not reloaded: %s",
                    vec![Arg::String(e)],
                ),
            );
        }
    });
    Ok(1)
}

/// Up to this many running plugins, the reload summary names each with its version.
const SUMMARY_NAMES: usize = 10;

/// The summary of a finished reload: how many hosted plugins run, which do not, the time.
pub(crate) fn reload_summary(done: &RestartDone, entries: &[PluginEntry]) -> Vec<Component> {
    let seconds = format!("{:.1}", done.elapsed.as_secs_f64());
    if let Err(e) = &done.result {
        return vec![
            style::error(t(
                "reload_broken",
                "Reloading the Java plugins failed after %s s.",
                vec![value(seconds)],
            )),
            style::text(Component::text(e.clone())),
            style::text(t(
                "reload_broken.hint",
                "They stay off until the next reload or restart.",
                vec![],
            )),
        ];
    }
    let hosted: Vec<&PluginEntry> = entries.iter().filter(|e| e.group.is_some()).collect();
    let off: Vec<&str> = hosted
        .iter()
        .filter(|e| !e.enabled)
        .map(|e| e.name.as_str())
        .collect();
    let mut lines = vec![style::text(t(
        "reloaded",
        "Reloaded %s Java plugins in %s s.",
        vec![
            value((hosted.len() - off.len()).to_string()),
            value(seconds),
        ],
    ))];
    let running: Vec<&&PluginEntry> = hosted.iter().filter(|e| e.enabled).collect();
    if running.len() <= SUMMARY_NAMES {
        lines.extend(running.iter().map(|e| named(e)));
    }
    if !off.is_empty() {
        lines.push(style::hover(
            style::field(
                t("reloaded_off", "Not running", vec![]),
                style::measured(off.join(", "), true),
            ),
            Component::text("Disabled or failed, see the server log"),
        ));
    }
    lines
}

/// Jar files in the plugins folder, for the tab completion of `soulshale plugins load`.
pub(crate) fn files(global: &Global) -> Vec<String> {
    let Ok(dir) = soulshale_platform::fs::read_dir(global.plugin.plugins.dir()) else {
        return Vec::new();
    };
    let mut names: Vec<String> = dir
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| {
            std::path::Path::new(n)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("jar"))
        })
        .collect();
    names.sort();
    names
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn entry(name: &str, group: Option<&str>, enabled: bool) -> PluginEntry {
        PluginEntry {
            group: group.map(str::to_owned),
            name: name.into(),
            version: "1.0".into(),
            description: String::new(),
            authors: Vec::new(),
            website: String::new(),
            enabled,
            ..PluginEntry::default()
        }
    }

    fn english(c: &Component) -> String {
        c.to_string_in(&|_| None)
    }

    #[test]
    fn reload_summary_counts_the_hosted_plugins_and_names_the_ones_off() {
        let entries = [
            entry("openbukkit-jvm", None, true),
            entry("LuckPerms", Some("Bukkit"), true),
            entry("Broken", Some("Paper"), false),
        ];
        let done = RestartDone {
            plugin: "openbukkit-jvm".into(),
            result: Ok(()),
            elapsed: Duration::from_millis(2340),
        };
        let lines: Vec<String> = reload_summary(&done, &entries)
            .iter()
            .map(english)
            .collect();
        assert_eq!(
            lines,
            [
                "Reloaded 1 Java plugins in 2.3 s.",
                "LuckPerms 1.0",
                "Not running: Broken",
            ]
        );
    }

    #[test]
    fn load_answers_with_the_jars_or_why_nothing_loads() {
        let lines = |files: &[&str], managed: bool| -> Vec<String> {
            let files: Vec<String> = files.iter().map(|f| (*f).to_owned()).collect();
            load_choices_lines(&files, managed)
                .iter()
                .map(english)
                .collect()
        };
        assert_eq!(
            lines(&["Chunky-1.5.66.jar"], true),
            ["Plugin jars: 1", "Chunky-1.5.66.jar"]
        );
        let json = load_choices_lines(&["Chunky.jar".to_owned()], true)
            .get(1)
            .map(Component::to_json_string)
            .unwrap_or_default();
        assert!(
            json.contains(r#""command":"/soulshale plugins load Chunky.jar""#),
            "{json}"
        );
        assert_eq!(
            lines(&[], true),
            [
                "There is no plugin jar in the plugins folder. Put one there, then type /soulshale plugins load <file>."
            ]
        );
        assert_eq!(
            lines(&["Chunky.jar"], false),
            [
                "No installed plugin manages plugins while the server runs. Java plugins need the Open Bukkit Layer, other plugins load when the server starts."
            ]
        );
        assert_eq!(
            english(&started(manager_op::LOAD, "Chunky.jar")),
            "Loading plugins/Chunky.jar."
        );
        assert_eq!(
            english(&started(manager_op::DISABLE, "Chunky")),
            "Disabling Chunky."
        );
    }
}
