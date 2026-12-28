//! `soulshale tunnel [status] | on [confirm] | off | name [<name>]` (#673): play with friends
//! without port forwarding. `on`, `off` and `name` change `tunnel.*` in `soulshale.toml`
//! (keeping its formatting) and reload it, which starts, restarts or stops the tunnel; `status`
//! shows where it stands and the address players join (a click copies it). With
//! `online-mode=false`, `on` refuses until `on confirm`: anyone could join under any name.

use soulshale_command::error::CommandError;
use soulshale_command::{Arg as ErrArg, Parsed};
use soulshale_command_exec::syntax::{CommandId, SoulshaleOp};
use soulshale_config::edit::{self, KeyPath};
use soulshale_config::toml;
use soulshale_net::tunnel::TunnelState;
use soulshale_protocol::text::{ClickEvent, Component, style};

use super::soulshale_cmd::{arg, copied, field, not_running, reload_failed, t};
use super::source::CommandSource;
use crate::server::Server;

const COMMAND: &str = "/soulshale tunnel";
/// The relay's refusal code for "own names are off".
const NAMES_OFF: u8 = 11;

/// Runs a `soulshale tunnel` subcommand.
pub(super) fn run(
    op: SoulshaleOp,
    parsed: &Parsed<CommandId>,
    source: &CommandSource,
    frame: &std::sync::Arc<crate::frame::Frame>,
) -> Result<i32, CommandError> {
    let handle = frame.handle.get().ok_or_else(not_running)?;
    let name = parsed
        .args
        .string("name")
        .map(|n| n.trim().to_ascii_lowercase());
    if let Some(name) = &name
        && !valid_name(name)
    {
        return Err(CommandError::new(
            "%s",
            vec![ErrArg::Component(Box::new(t(
                "tunnel.bad_name",
                "A tunnel name has 3 to 32 characters: a-z, 0-9 and -, not at the start or end.",
                vec![],
            )))],
        ));
    }
    let source = source.clone();
    handle.run_global(move |s: &mut Server| {
        let lines = match op {
            SoulshaleOp::TunnelOn if refuses_offline(s.config().properties.online_mode, op) => {
                offline_refusal()
            }
            SoulshaleOp::TunnelOn | SoulshaleOp::TunnelOnConfirm => {
                let mut lines = change(s, "tunnel.enabled", &toml::Value::Boolean(true));
                if !s.config().properties.online_mode {
                    lines.push(offline_warning());
                }
                lines
            }
            SoulshaleOp::TunnelOff => change(s, "tunnel.enabled", &toml::Value::Boolean(false)),
            SoulshaleOp::TunnelName => change(
                s,
                "tunnel.name",
                &toml::Value::String(name.clone().unwrap_or_default()),
            ),
            _ => status(s),
        };
        source.answer(&source.global(), lines);
    });
    Ok(1)
}

/// Whether turning the tunnel on is refused: `online-mode=false` without `confirm`.
fn refuses_offline(online_mode: bool, op: SoulshaleOp) -> bool {
    !online_mode && op == SoulshaleOp::TunnelOn
}

/// The danger of a tunnel to a server in offline mode.
fn offline_warning() -> Component {
    style::error(t(
        "tunnel.offline",
        "online-mode is false: through the tunnel anyone on the internet can join under any name, also as an operator, and the connections are not encrypted.",
        vec![],
    ))
}

/// `tunnel on` with `online-mode=false`: the warning and how to confirm it.
fn offline_refusal() -> Vec<Component> {
    vec![
        offline_warning(),
        style::text(t(
            "tunnel.offline_confirm",
            "The tunnel stays off. Type %s to publish the server anyway.",
            vec![arg(style::command(&format!("{COMMAND} on confirm")))],
        )),
    ]
}

/// What the relay accepts as an own name (it checks again).
fn valid_name(name: &str) -> bool {
    (3..=32).contains(&name.len())
        && !name.starts_with('-')
        && !name.ends_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Sets a key in `soulshale.toml`, reloads it (which applies the tunnel), then shows the
/// status.
fn change(server: &mut Server, key: &str, value: &toml::Value) -> Vec<Component> {
    let Ok(path) = KeyPath::parse(key) else {
        return Vec::new();
    };
    let reload = match super::config_cmd::edit_file(server, |text| {
        edit::set_in_text(text, &path, value).map(Some)
    }) {
        Ok(Some(reload)) => reload,
        Ok(None) => return Vec::new(),
        Err(lines) => return lines,
    };
    if let Err(e) = reload {
        return reload_failed(&e);
    }
    let mut lines = status(server);
    if let Some((env, _)) = edit::env_override(&path) {
        lines.push(super::config_cmd::env_wins(env, edit::shown(&path, value)));
    }
    lines
}

/// The state and, behind it, the click that fills in a tunnel subcommand.
fn state(state: Component, click: Component) -> Component {
    field("tunnel.state", "State", style::joined([state, click]))
}

/// A click that fills in a tunnel subcommand.
fn click(label: &str, sub: &str, what: &str) -> Component {
    style::fill(
        Component::text(label),
        &format!("{COMMAND} {sub}"),
        Component::text(format!("{what}\nClick to put it into the chat field")),
    )
}

/// `soulshale tunnel [status]`.
fn status(server: &Server) -> Vec<Component> {
    let rules = &server.config().server.tunnel;
    let mut lines = vec![style::title(t("tunnel.title", "Tunnel", vec![]))];
    let relay = style::value(rules.relay.clone());
    let Some(tunnel) = server.tunnel() else {
        lines.push(state(
            style::value("off"),
            click("turn on", "on", "Connects to the relay"),
        ));
        lines.push(field("tunnel.relay", "Relay", relay));
        lines.push(style::text(t(
            "tunnel.explain",
            "Friends join your server through the relay, without port forwarding.",
            vec![],
        )));
        return lines;
    };
    let off = click("turn off", "off", "Disconnects from the relay");
    match tunnel.state() {
        TunnelState::Online {
            address,
            max_players,
            since,
            relay: via,
            ..
        } => {
            lines.push(state(style::value("online"), off));
            lines.push(field(
                "tunnel.address",
                "Address",
                copied(&address, &address),
            ));
            lines.push(field(
                "tunnel.relay",
                "Relay",
                style::joined([relay, style::value(via.clone())]),
            ));
            lines.push(field(
                "tunnel.details",
                "Details",
                style::joined([
                    style::text(t(
                        "tunnel.players",
                        "up to %s players at once",
                        vec![arg(style::value(max_players.to_string()))],
                    )),
                    style::text(t(
                        "tunnel.connections",
                        "connections so far: %s",
                        vec![arg(style::value(tunnel.streams().to_string()))],
                    )),
                    style::text(t(
                        "tunnel.since",
                        "online %s",
                        vec![arg(style::value(minutes(since.elapsed().as_secs())))],
                    )),
                ]),
            ));
        }
        TunnelState::Connecting { .. } => {
            lines.push(state(style::value("connecting"), off));
            lines.push(field("tunnel.relay", "Relay", relay));
        }
        TunnelState::Retrying { error, at } => {
            let left = at.saturating_duration_since(soulshale_platform::time::now());
            lines.push(state(
                style::value(format!("waiting, next try in {} s", left.as_secs())),
                off,
            ));
            lines.push(field("tunnel.relay", "Relay", relay));
            lines.push(style::error(Component::text(error)));
        }
        TunnelState::Captcha { link, message } => {
            lines.push(state(style::value("waiting for the captcha"), off));
            lines.push(field("tunnel.relay", "Relay", relay));
            if link.is_empty() {
                lines.push(style::text(Component::text(message)));
            } else {
                lines.push(style::text(t(
                    "tunnel.captcha",
                    "Confirm once in a browser that a person runs this server, it connects by itself afterwards.",
                    vec![],
                )));
                lines.push(style::click(
                    Component::text(link.clone()),
                    Component::text("Click to open"),
                    ClickEvent::OpenUrl(link),
                ));
            }
        }
        TunnelState::Refused { code, message } => {
            lines.push(state(style::measured("refused by the relay", true), off));
            lines.push(field("tunnel.relay", "Relay", relay));
            lines.push(style::error(Component::text(message)));
            if code == NAMES_OFF {
                lines.push(style::joined([
                    style::text(t(
                        "tunnel.names_off",
                        "This relay gives every server a generated name",
                        vec![],
                    )),
                    click("use the generated name", "name", "Clears tunnel.name"),
                ]));
            } else {
                lines.push(style::text(t(
                    "tunnel.rename",
                    "Choose another name with %s.",
                    vec![arg(style::usage(&format!("{COMMAND} name"), "<name>"))],
                )));
            }
        }
    }
    lines
}

fn minutes(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs} s"),
        60..3600 => format!("{} min", secs / 60),
        _ => format!("{} h {} min", secs / 3600, secs % 3600 / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_times() {
        assert!(valid_name("my-castle"));
        assert!(!valid_name("ab"));
        assert!(!valid_name("-ab"));
        assert!(!valid_name("a_b"));
        assert!(!valid_name(&"a".repeat(33)));
        assert_eq!(minutes(59), "59 s");
        assert_eq!(minutes(3720), "1 h 2 min");
    }

    #[test]
    fn offline_mode_needs_a_confirmation() {
        assert!(refuses_offline(false, SoulshaleOp::TunnelOn));
        assert!(!refuses_offline(false, SoulshaleOp::TunnelOnConfirm));
        assert!(!refuses_offline(true, SoulshaleOp::TunnelOn));
        assert!(!refuses_offline(false, SoulshaleOp::TunnelOff));
    }
}
