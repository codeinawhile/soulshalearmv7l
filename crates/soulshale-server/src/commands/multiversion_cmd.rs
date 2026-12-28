//! `soulshale multiversion [blocks [<version> [<page>]]]`: the stand-in blocks clients of older
//! versions see. Without a version it lists the server owner's (`multiversion-blocks.toml`) in
//! effect; with one, every block that version lacks and what its clients see instead, the
//! server owner's choices marked.

use soulshale_command::Parsed;
use soulshale_command::error::CommandError;
use soulshale_command_exec::syntax::CommandId;
use soulshale_multiversion::{STAND_INS_FILE, SUPPORTED, StandIns, Version};
use soulshale_protocol::text::{Component, style};

use super::admin_cmd::{PER_PAGE, page};
use super::soulshale_cmd::{arg, count, err_hint, not_running, plain, t, value};
use super::source::CommandSource;
use crate::server::Server;

const COMMAND: &str = "/soulshale multiversion blocks";

/// Runs `soulshale multiversion`.
pub(super) fn run(
    parsed: &Parsed<CommandId>,
    source: &CommandSource,
    frame: &std::sync::Arc<crate::frame::Frame>,
) -> Result<i32, CommandError> {
    let version = match parsed.args.string("version") {
        Some(given) => Some(
            *SUPPORTED
                .iter()
                .find(|v| v.names.contains(&given.as_str()))
                .ok_or_else(|| unknown_version(given))?,
        ),
        None => None,
    };
    let page = page(parsed);
    let handle = frame.handle.get().ok_or_else(not_running)?;
    let source = source.clone();
    handle.run_global(move |server: &mut Server| {
        let lines = match (server.stand_ins(), version) {
            (Some(stand_ins), Some(v)) => version_lines(stand_ins, &v, page),
            (Some(stand_ins), None) => overview(stand_ins),
            (None, _) => vec![style::error(t(
                "not_running",
                "The server is not running.",
                vec![],
            ))],
        };
        source.answer(&source.global(), lines);
    });
    Ok(1)
}

fn unknown_version(given: &str) -> CommandError {
    let supported: Vec<&str> = SUPPORTED
        .iter()
        .flat_map(|v| v.names.iter().copied())
        .collect();
    err_hint(
        t(
            "multiversion.unknown_version",
            "%s is no supported older version.",
            vec![arg(style::faulty(given))],
        ),
        t(
            "multiversion.supported",
            "Supported: %s",
            vec![value(supported.join(", "))],
        ),
    )
}

/// The server owner's stand-ins in effect, each with the versions whose clients see it.
fn overview(stand_ins: &StandIns) -> Vec<Component> {
    let overridden = stand_ins.overridden();
    let mut lines = vec![style::title(t(
        "multiversion.blocks",
        "Stand-in blocks for older clients",
        vec![],
    ))];
    if overridden.is_empty() {
        lines.push(style::text(t(
            "multiversion.blocks.built_in",
            "Only the built-in stand-ins apply, %s has no entries.",
            vec![value(STAND_INS_FILE)],
        )));
    } else {
        lines.push(style::text(t(
            "multiversion.blocks.own",
            "These come from %s.",
            vec![value(STAND_INS_FILE)],
        )));
    }
    for (source, target, versions) in overridden {
        lines.push(style::joined([
            replaced(source, short(target)),
            style::text(Component::text(versions.join(", "))),
        ]));
    }
    lines.push(style::text(t(
        "multiversion.blocks.more",
        "Every stand-in of a version: %s",
        vec![arg(style::usage(COMMAND, "<version>"))],
    )));
    lines
}

/// Every block `version` lacks with what its clients see, one page.
fn version_lines(stand_ins: &StandIns, version: &Version, page: usize) -> Vec<Component> {
    let shown = stand_ins.shown(version);
    let (entries, page, pages) = style::page(&shown, page, PER_PAGE);
    let mut lines = vec![style::title_page(
        t(
            "multiversion.blocks.version",
            "Blocks %s clients lack: %s",
            vec![
                plain(version.id),
                count(u64::try_from(shown.len()).unwrap_or(0)),
            ],
        ),
        page,
        pages,
    )];
    for &(block, instead, own) in entries {
        let line = replaced(block, instead.map_or("air", short));
        lines.push(if own {
            style::joined([line, style::text(Component::text(STAND_INS_FILE))])
        } else {
            line
        });
    }
    let command = format!("{COMMAND} {}", version.id);
    lines.extend(style::pager(&command, page, pages));
    lines
}

/// A block name without the `minecraft:` namespace.
fn short(name: &str) -> &str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}

/// `block → what clients see instead`.
fn replaced(block: &str, instead: &str) -> Component {
    Component::empty()
        .append(style::value(short(block)))
        .append(style::colored(" → ", style::TEXT))
        .append(style::value(instead))
}
