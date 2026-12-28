//! `soulshale restart [<seconds> [<reason>]]`, `soulshale restart update [<seconds>
//! [<reason>]]` and `soulshale restart cancel`.

use std::path::PathBuf;

use soulshale_command::Parsed;
use soulshale_command::error::CommandError;
use soulshale_command_exec::syntax::{CommandId, SoulshaleOp};
use soulshale_net::handover;
use soulshale_protocol::text::{Component, style};

use super::admin_cmd::{on_server, reply, reply_all};
use super::soulshale_cmd::{hinted, t, value};
use super::source::CommandSource;
use crate::operator::restart;
use crate::server::Server;

/// Runs a `restart` subcommand.
pub(super) fn run(
    op: SoulshaleOp,
    parsed: &Parsed<CommandId>,
    source: &CommandSource,
    frame: &std::sync::Arc<crate::frame::Frame>,
) -> Result<i32, CommandError> {
    let seconds = parsed.args.int("seconds").copied();
    let reason = parsed.args.string("reason").cloned().unwrap_or_default();
    match op {
        SoulshaleOp::RestartCancel => on_server(frame, source, |server, source| {
            let line = match restart::cancel(server) {
                Some(_) => {
                    style::text(t("restart.cancelled", "The restart was cancelled.", vec![]))
                }
                None => style::error(t("restart.none", "No restart is scheduled.", vec![])),
            };
            reply(source, line);
        }),
        SoulshaleOp::RestartUpdate => update(seconds, reason, source, frame),
        _ => on_server(frame, source, move |server, source| {
            schedule(server, source, seconds, &reason, None);
        }),
    }
}

/// Schedules the restart and answers; `update`: the version of the checked new program and
/// whether it takes the players over.
pub(super) fn schedule(
    server: &mut Server,
    source: &CommandSource,
    seconds: Option<i32>,
    reason: &str,
    update: Option<&handover::Checked>,
) {
    let config = server.config().server.restart.clone();
    let seconds = seconds.map_or_else(
        || u64::from(config.countdown),
        |s| u64::try_from(s).unwrap_or(0),
    );
    let reason = match update {
        Some(checked) if reason.is_empty() => format!("Update to {}", checked.version),
        _ => reason.to_owned(),
    };
    if !restart::schedule(server, seconds, &reason) {
        reply(
            source,
            style::error(t(
                "restart.prevented",
                "A plugin prevented the restart.",
                vec![],
            )),
        );
        return;
    }
    let time = value(restart::duration_text(seconds));
    let head = match update {
        Some(checked) => t(
            "restart.update.scheduled",
            "The server updates to %s in %s",
            vec![value(checked.version.clone()), time],
        ),
        None => t("restart.scheduled", "The server restarts in %s", vec![time]),
    };
    let line = style::joined([
        style::hover(
            style::text(head),
            Component::text(format!("Exit code: {}", config.exit_code)),
        ),
        style::fill(
            Component::text("cancel"),
            "/soulshale restart cancel",
            Component::text("Fills in /soulshale restart cancel"),
        ),
    ]);
    let players = players_line(
        config.keep_players,
        &server.global().host,
        update.is_none_or(|c| c.takes_players),
    );
    reply_all(source, vec![line, players]);
}

/// Whether the players stay connected through the restart.
fn players_line(keep_players: bool, host: &crate::Host, takes_players: bool) -> Component {
    if !keep_players {
        style::text(t(
            "restart.players.off",
            "The players are disconnected, restart.keep-players is off.",
            vec![],
        ))
    } else if !host.hands_over() {
        style::text(t(
            "restart.players.unsupported",
            "The players are disconnected, keeping them connected needs Linux.",
            vec![],
        ))
    } else if !takes_players {
        style::text(t(
            "restart.players.format",
            "The players are disconnected and join again, the new version cannot take them over.",
            vec![],
        ))
    } else {
        style::text(t(
            "restart.players.kept",
            "The players stay connected and only see the world reload.",
            vec![],
        ))
    }
}

/// `restart update`: checks `<program>.new` off the server thread, then schedules the restart
/// that moves it over the program.
fn update(
    seconds: Option<i32>,
    reason: String,
    source: &CommandSource,
    frame: &std::sync::Arc<crate::frame::Frame>,
) -> Result<i32, CommandError> {
    on_server(frame, source, move |server, source| {
        let keep = server.config().server.restart.keep_players;
        let host = &server.global().host;
        let program = host.program.clone().filter(|_| keep && host.hands_over());
        let Some(program) = program else {
            reply(
                source,
                hinted(
                    t(
                        "restart.update.unsupported",
                        "Updating in place needs Linux and restart.keep-players.",
                        vec![],
                    ),
                    t(
                        "restart.update.unsupported.hint",
                        "Replace the server program yourself, then type %s.",
                        vec![super::soulshale_cmd::arg(style::command(
                            "/soulshale restart",
                        ))],
                    ),
                ),
            );
            return;
        };
        let new: PathBuf = handover::new_program(&program);
        let shown = new.display().to_string();
        reply(
            source,
            style::text(t(
                "restart.update.checking",
                "Checking %s.",
                vec![value(shown.clone())],
            )),
        );
        let (handle, owner, path) = (server.handle(), source.clone(), shown.clone());
        let spawned =
            soulshale_platform::thread::named("Update check".to_owned()).spawn(move || {
                let checked = handover::check(&new);
                handle.run_global(move |server| match checked {
                    Ok(checked) => schedule(server, &owner, seconds, &reason, Some(&checked)),
                    Err(e) => reply(&owner, failed(&e, &shown)),
                });
            });
        if let Err(e) = spawned {
            reply(source, failed(&e.to_string(), &path));
        }
    })
}

fn failed(why: &str, new: &str) -> Component {
    hinted(
        t(
            "restart.update.failed",
            "The server was not updated: %s.",
            vec![super::soulshale_cmd::plain(why)],
        ),
        t(
            "restart.update.failed.hint",
            "Put the new server program at %s and try again.",
            vec![value(new)],
        ),
    )
}
