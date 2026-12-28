//! `soulshale update [<seconds> [<reason>]]`, `soulshale update download` and `soulshale update
//! cancel`: asks GitHub at once for a newer build of `updates.channel`, downloads and verifies
//! it off the tick thread (`crate::updates::update_now`), then restarts onto it like
//! `restart update` (or, where the process cannot restart itself, exits for its process
//! manager).

use std::path::Path;

use soulshale_command::Parsed;
use soulshale_command::error::CommandError;
use soulshale_command_exec::syntax::{CommandId, SoulshaleOp};
use soulshale_protocol::text::style;
use soulshale_protocol::text::{ClickEvent, Component};

use super::admin_cmd::{on_server, reply, reply_all};
use super::soulshale_cmd::{hinted, plain, t, value};
use super::source::CommandSource;
use crate::server::Server;
use crate::updates::{Found, Outcome, Source, update_now};

/// Runs an `update` subcommand.
pub(super) fn run(
    op: SoulshaleOp,
    parsed: &Parsed<CommandId>,
    source: &CommandSource,
    frame: &std::sync::Arc<crate::frame::Frame>,
) -> Result<i32, CommandError> {
    if op == SoulshaleOp::UpdateCancel {
        return super::restart_cmd::run(SoulshaleOp::RestartCancel, parsed, source, frame);
    }
    let then = Then {
        restart: op == SoulshaleOp::Update,
        seconds: parsed.args.int("seconds").copied(),
        reason: parsed.args.string("reason").cloned().unwrap_or_default(),
    };
    on_server(frame, source, move |server, source| {
        start(server, source, then);
    })
}

/// What follows a finished download.
struct Then {
    /// Restart onto it (`update`), else only keep it for the next start (`update download`).
    restart: bool,
    seconds: Option<i32>,
    reason: String,
}

/// Starts the check and download on a thread of its own; its answer comes on the server.
fn start(server: &Server, source: &CommandSource, then: Then) {
    let Some(manual) = server.updates().map(crate::updates::Updates::manual) else {
        reply(
            source,
            hinted(
                t(
                    "update.unsupported",
                    "This server cannot update itself.",
                    vec![],
                ),
                t(
                    "update.unsupported.hint",
                    "It runs inside another program, update that instead.",
                    vec![],
                ),
            ),
        );
        return;
    };
    let channel = server.config().server.updates.channel;
    let channel_name = soulshale_config::RuleValue::to_toml(&channel)
        .as_str()
        .unwrap_or_default()
        .to_owned();
    reply(
        source,
        style::text(t(
            "update.checking",
            "Looking for a newer version in the channel %s.",
            vec![value(channel_name)],
        )),
    );
    let (handle, owner) = (server.handle(), source.clone());
    let spawned = soulshale_platform::thread::named("Update".to_owned()).spawn(move || {
        let (outcome, other) = update_now(&manual, channel, &Source::new());
        handle.run_global(move |server| answer(server, &owner, outcome, other.as_ref(), &then));
    });
    if let Err(e) = spawned {
        reply(source, failed(None, &e.to_string()));
    }
}

/// Answers what [`update_now`] found and did, then schedules the restart.
fn answer(
    server: &mut Server,
    source: &CommandSource,
    outcome: Outcome,
    other: Option<&Found>,
    then: &Then,
) {
    match outcome {
        Outcome::Newest => reply(
            source,
            style::text(t(
                "update.newest",
                "Version %s is the newest for Minecraft %s.",
                vec![
                    value(env!("CARGO_PKG_VERSION")),
                    value(soulshale_data::version::VERSION_ID),
                ],
            )),
        ),
        Outcome::Failed { found, why } => reply(source, failed(found.as_ref(), &why)),
        Outcome::Ready {
            found,
            new,
            checked,
        } => {
            let mut lines = ready(&found, &new);
            if !then.restart {
                lines.push(style::text(t(
                    "update.download.done",
                    "It is used at the next start or %s.",
                    vec![super::soulshale_cmd::arg(style::command(
                        "/soulshale restart",
                    ))],
                )));
            }
            reply_all(source, lines);
            if then.restart {
                restart(server, source, then, &found, &checked);
            }
        }
    }
    if let Some(other) = other {
        reply(
            source,
            style::text(t(
                "update.other",
                "Version %s for Minecraft %s is out too, update to another Minecraft version \
                 yourself: %s",
                vec![
                    value(other.name.clone()),
                    value(other.minecraft.clone()),
                    super::soulshale_cmd::arg(link(&other.url)),
                ],
            )),
        );
    }
}

/// The downloaded build, its warnings and the plugin layers that follow it.
fn ready(found: &Found, new: &Path) -> Vec<Component> {
    let mut lines = vec![style::hover(
        style::text(t(
            "update.ready",
            "Version %s is downloaded and verified.",
            vec![value(found.name.clone())],
        )),
        Component::text(new.display().to_string()),
    )];
    if found.dev {
        lines.push(style::text(t(
            "update.dev",
            "It is an unstable development build for testing only, back up your worlds.",
            vec![],
        )));
        lines.push(style::text(t(
            "update.dev.signature",
            "The Windows program may not be code-signed.",
            vec![],
        )));
    }
    if !found.layers.is_empty() {
        lines.push(style::text(t(
            "update.layers",
            "At its first start it updates the installed plugin layers to the ones made for it: \
             %s",
            vec![value(found.layers.join(", "))],
        )));
    }
    if started_from_jar(new) {
        lines.push(style::text(t(
            "update.jar",
            "This server was started from the server jar, the update stays until a jar of \
             another release is started.",
            vec![],
        )));
        lines.push(style::text(t(
            "update.jar.keep",
            "Upload the jar of the new release to keep it for good.",
            vec![],
        )));
    }
    lines
}

/// Restarts onto the new program: in the same process where it can take the players over,
/// else by exiting for the process manager.
fn restart(
    server: &mut Server,
    source: &CommandSource,
    then: &Then,
    found: &Found,
    checked: &soulshale_net::handover::Checked,
) {
    let config = server.config().server.restart.clone();
    if config.keep_players && server.global().host.hands_over() {
        super::restart_cmd::schedule(server, source, then.seconds, &then.reason, Some(checked));
        return;
    }
    let reason = if then.reason.is_empty() {
        format!("Update to {}", found.name)
    } else {
        then.reason.clone()
    };
    super::restart_cmd::schedule(server, source, then.seconds, &reason, None);
    reply_all(
        source,
        vec![
            style::text(t(
                "update.exit",
                "The server then exits with code %s, what started it must start it again.",
                vec![value(config.exit_code.to_string())],
            )),
            style::text(t(
                "update.exit.who",
                "That is the start script, panel, systemd, the restart policy of Docker or the \
                 Soulshale Builder.",
                vec![],
            )),
            style::text(t(
                "update.exit.next",
                "Then it runs %s. Without them, start it again yourself.",
                vec![value(found.name.clone())],
            )),
        ],
    );
}

fn failed(found: Option<&Found>, why: &str) -> Component {
    let line = match found {
        Some(found) => style::error(t(
            "update.failed",
            "The server was not updated to %s: %s.",
            vec![plain(found.name.clone()), plain(why)],
        )),
        None => style::error(t(
            "update.failed.none",
            "The server was not updated: %s.",
            vec![plain(why)],
        )),
    };
    match found {
        Some(found) => style::joined([line, link(&found.url)]),
        None => line,
    }
}

/// A click that opens a release page.
fn link(url: &str) -> Component {
    style::click(
        Component::text("download page"),
        Component::text(format!("Click to open {url}")),
        ClickEvent::OpenUrl(url.to_owned()),
    )
}

/// Whether `new` lies in the folder the server jar unpacks the program into
/// (`.soulshale/bin/<version>/`).
fn started_from_jar(new: &Path) -> bool {
    let mut parts = new
        .components()
        .rev()
        .skip(2)
        .map(std::path::Component::as_os_str);
    parts.next().is_some_and(|p| p == "bin") && parts.next().is_some_and(|p| p == ".soulshale")
}
