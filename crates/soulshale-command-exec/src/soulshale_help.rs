//! The help of `soulshale` (#608): `/soulshale [help [<page>]]` lists the subcommands the
//! sender may use in pages, each with its arguments and a short description (the full usage
//! and the permission node on hover, a click fills it in); a line of `soulshale` that does not
//! parse gets its error with the usage below it. Also the tab completion values of its arguments.

use std::sync::{Arc, PoisonError};

use crate::syntax::{SoulshaleOp, suggest};
use soulshale_command::error::CommandError;
use soulshale_command::{Programs, Requirement, Source as _};
use soulshale_protocol::text::style;
use soulshale_protocol::text::{Arg, Component};

use super::source::{CommandSource, SourceKind};
use crate::Parts;

/// A text of the `soulshale` commands: key `soulshale.command.<key>`, English fallback.
pub fn t(key: &str, fallback: &str, args: Vec<Arg>) -> Component {
    Component::translatable_args(format!("soulshale.command.{key}"), args).fallback(fallback)
}

/// A component argument of a `soulshale` text.
pub fn arg(c: Component) -> Arg {
    Arg::Component(Box::new(c))
}

/// A subcommand in the help: name, the arguments it cannot do without, every form, description.
struct Sub {
    name: &'static str,
    arguments: &'static str,
    forms: &'static [&'static str],
    description: &'static str,
}

const fn sub(
    name: &'static str,
    arguments: &'static str,
    forms: &'static [&'static str],
    description: &'static str,
) -> Sub {
    Sub {
        name,
        arguments,
        forms,
        description,
    }
}

/// Every subcommand of [`SoulshaleOp::SUBCOMMANDS`]; a list line stays within the chat width.
const SUBS: [Sub; 23] = [
    sub("version", "", &[""], "Server version"),
    sub("status", "", &[""], "TPS, tick times, memory"),
    sub("memory", "", &[""], "Memory use"),
    sub("chunks", "", &["[<world>]"], "Busiest chunks"),
    sub("entities", "", &["[<world> [<type>]]"], "Entities by type"),
    sub("profile", "", &["[<seconds>]"], "Profile the server"),
    sub(
        "lag",
        "",
        &[
            "[<seconds>]",
            "stop",
            "chunks|entities|blocks|worlds|plugins [<page>]",
        ],
        "Find lag",
    ),
    sub("reload", "config", &["config"], "Reload soulshale.toml"),
    sub(
        "config",
        "",
        &[
            "[list [<section>] [<page>]]",
            "get <key>",
            "set <key> <value>",
            "reset <key>",
            "search <text>",
        ],
        "Change settings",
    ),
    sub("debug", "<player>", &["<player>"], "Connection details"),
    sub("session", "", &["", "mark [<note>]"], "Session recording"),
    sub(
        "plugins",
        "",
        &[
            "[list [<page>]]",
            "reload [<plugin>]",
            "enable <plugin>",
            "disable <plugin>",
            "load [<file>]",
        ],
        "Manage plugins",
    ),
    sub("players", "", &["[<page>]"], "Online players"),
    sub("ping", "", &["[<player>]"], "Latency"),
    sub("worlds", "", &[""], "Loaded worlds"),
    sub(
        "restart",
        "",
        &[
            "[<seconds> [<reason>]]",
            "update [<seconds> [<reason>]]",
            "cancel",
        ],
        "Restart the server",
    ),
    sub(
        "update",
        "",
        &["[<seconds> [<reason>]]", "download", "cancel"],
        "Update the server",
    ),
    sub(
        "backup",
        "",
        &[
            "[<name>]",
            "now [<name>]",
            "status",
            "list [<page>]",
            "save",
            "restore <backup> | cancel",
            "export <backup>",
        ],
        "Backups",
    ),
    sub(
        "schedule",
        "",
        &[
            "[list [<page>]]",
            "add <name> restart|backup <when>",
            "add <name> announce|command \"<when>\" <text>",
            "remove <task>",
            "run <task>",
            "skip <task>",
            "pause|resume <task>",
        ],
        "Scheduled tasks",
    ),
    sub(
        "pregen",
        "",
        &[
            "start [<world>] [center <x> <z>|spawn] [radius <n> [blocks|chunks]] \
             [shape square|circle]",
            "start [<world>] worldborder",
            "confirm",
            "status",
            "pause [<world>]",
            "continue [<world>]",
            "cancel [<world>]",
        ],
        "Generate chunks",
    ),
    sub("dump", "", &[""], "Bug report file"),
    sub(
        "tunnel",
        "",
        &["[status]", "on", "off", "name [<name>]"],
        "No port forwarding",
    ),
    sub(
        "multiversion",
        "",
        &["blocks", "blocks <version> [<page>]"],
        "Older clients",
    ),
];

/// Help entries per page.
const PER_PAGE: usize = 8;

/// The labels of the command.
const LABELS: [&str; 4] = ["soulshale", "soul", "soulshale:soulshale", "soulshale:soul"];

/// The subcommands `source` may use, with their permission node; those the server left out
/// (`session` without its setting) are not there.
fn allowed(source: &CommandSource) -> Vec<(&'static Sub, &'static str)> {
    let commands = Arc::clone(
        &source
            .global()
            .systems
            .commands
            .read()
            .unwrap_or_else(PoisonError::into_inner),
    );
    SoulshaleOp::SUBCOMMANDS
        .into_iter()
        .filter(|(_, name, ..)| commands.find(&["soulshale", name]).is_some())
        .filter(|(_, _, node, level)| {
            source.meets(&Requirement {
                level: *level,
                permission: Some(node),
                node_decides: true,
                programs: Programs::default(),
            })
        })
        .filter_map(|(_, name, node, _)| SUBS.iter().find(|s| s.name == name).map(|s| (s, node)))
        .collect()
}

/// The full usage of a subcommand, a line per form.
fn forms(sub: &Sub) -> String {
    sub.forms
        .iter()
        .map(|form| {
            if form.is_empty() {
                format!("/soulshale {}", sub.name)
            } else {
                format!("/soulshale {} {form}", sub.name)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `soulshale help [<page>]`: the page of the subcommands `source` may use.
pub fn help_lines(source: &CommandSource, page: usize) -> Vec<Component> {
    help_page(&allowed(source), page)
}

fn help_page(allowed: &[(&Sub, &str)], page: usize) -> Vec<Component> {
    let (entries, page, pages) = style::page(allowed, page, PER_PAGE);
    let mut lines = vec![style::title_page(
        t("help", "Commands", vec![]),
        page,
        pages,
    )];
    for (sub, node) in entries {
        lines.push(style::help_entry(
            &format!("/soulshale {}", sub.name),
            sub.arguments,
            t(&format!("help.{}", sub.name), sub.description, vec![]),
            &format!("{}\nPermission: {node}\n", forms(sub)),
        ));
    }
    lines.extend(style::pager("/soulshale help", page, pages));
    lines
}

/// Answers a `soulshale` line that does not parse: what is wrong, the faulty part, and the usage
/// of its subcommand or where the help is. `false` for other commands, and for who may use none
/// of the subcommands (the command does not exist for them).
pub(crate) fn send_usage(
    source: &CommandSource,
    global: &Parts<'_>,
    error: &CommandError,
    command: &str,
) -> bool {
    if !is_soulshale(command) {
        return false;
    }
    let allowed = allowed(source);
    if allowed.is_empty() {
        return false;
    }
    let mut lines = vec![style::error(crate::error_message(error))];
    lines.extend(faulty_part(error));
    match &source.kind {
        SourceKind::CommandBlock(out) if !out.tracks() => return true,
        SourceKind::CommandBlock(_) | SourceKind::Server => lines.truncate(1),
        _ => lines.extend(usage(&allowed, command)),
    }
    source.answer(global, lines);
    true
}

/// Whether `command` is a line of `soulshale`.
fn is_soulshale(command: &str) -> bool {
    let label = command.trim_start_matches('/').split_whitespace().next();
    label.is_some_and(|label| LABELS.contains(&label))
}

/// The end of the line up to the mistake, and what was not understood there.
fn faulty_part(error: &CommandError) -> Option<Component> {
    let context = error.context().filter(|c| !c.after.is_empty())?;
    let dots = if context.ellipsis { "..." } else { "" };
    Some(
        style::text(Component::text(format!("{dots}{}", context.before)))
            .append(style::faulty(context.after)),
    )
}

/// The usage of the subcommand of the line, or where the help is.
fn usage(allowed: &[(&Sub, &str)], command: &str) -> Vec<Component> {
    let name = command.split_whitespace().nth(1);
    let Some((sub, _)) = name.and_then(|name| allowed.iter().find(|(s, _)| s.name == name)) else {
        return vec![style::text(t(
            "help.hint",
            "Type %s for the commands.",
            vec![arg(style::command("/soulshale help"))],
        ))];
    };
    let command = format!("/soulshale {}", sub.name);
    let label = t("usage", "Usage", vec![]);
    match sub.forms {
        [form] => vec![style::field(label, style::usage(&command, form))],
        forms => std::iter::once(style::title(label))
            .chain(forms.iter().map(|form| style::usage(&command, form)))
            .collect(),
    }
}

/// The values of the `soulshale.*` suggestion providers.
pub fn suggestions(provider: &str) -> Vec<String> {
    let values: &[&str] = match provider {
        suggest::SOULSHALE_SECONDS => &["10", "30", "60", "300"],
        suggest::SOULSHALE_RADIUS => &["500", "1000", "2500", "5000", "10000"],
        _ => &[],
    };
    values.iter().map(|v| (*v).to_owned()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn english(c: &Component) -> String {
        c.to_string_in(&|_| None)
    }

    fn all() -> Vec<(&'static Sub, &'static str)> {
        SUBS.iter().map(|s| (s, "soulshale.command.x")).collect()
    }

    #[test]
    fn every_subcommand_has_help_and_fits_the_chat() {
        for (_, name, ..) in SoulshaleOp::SUBCOMMANDS {
            let sub = SUBS.iter().find(|s| s.name == name);
            let sub = sub.unwrap_or_else(|| panic!("no help for {name}"));
            let line = format!(
                "  /soulshale {} {} · {}",
                sub.name, sub.arguments, sub.description
            );
            assert!(line.chars().count() <= style::MAX_LINE, "{line}");
        }
        for sub in &SUBS {
            let listed = SoulshaleOp::SUBCOMMANDS
                .iter()
                .any(|(_, n, ..)| *n == sub.name);
            assert!(listed, "help for {} that is no subcommand", sub.name);
        }
    }

    #[test]
    fn help_pages_and_usage() {
        let pages = SUBS.len().div_ceil(PER_PAGE);
        assert!(pages > 1, "the help must show its pager");
        let lines = help_page(&all(), 1);
        let text: Vec<String> = lines.iter().map(english).collect();
        assert_eq!(text.len(), PER_PAGE + 2);
        assert_eq!(text[0], format!("Commands · page 1 of {pages}"));
        assert_eq!(text[1], "/soulshale version · Server version");
        assert_eq!(text[PER_PAGE + 1], "‹ next page ›");
        // A page past the end shows the last one: the rest of the entries, title and pager.
        let last: Vec<String> = help_page(&all(), pages + 4).iter().map(english).collect();
        let rest = SUBS.len() - (pages - 1) * PER_PAGE;
        assert_eq!(last.len(), rest + 2);
        assert_eq!(last[0], format!("Commands · page {pages} of {pages}"));
        assert!(last[rest].starts_with(&format!("/soulshale {} ", SUBS[SUBS.len() - 1].name)));
        let shown =
            |command: &str| -> Vec<String> { usage(&all(), command).iter().map(english).collect() };
        assert_eq!(shown("soul debug"), ["Usage: /soulshale debug <player>"]);
        let backup = shown("soulshale backup x");
        assert_eq!(backup.len(), 8);
        assert_eq!(backup[4], "/soulshale backup list [<page>]");
        assert_eq!(
            shown("soulshale nope"),
            ["Type /soulshale help for the commands."]
        );
        assert!(is_soulshale("/soul nope") && !is_soulshale("give @s stone"));
    }
}
