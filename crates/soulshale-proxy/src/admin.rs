//! The proxy's commands that players (with permission) and the console share: the player list,
//! moving players, broadcasts and the configuration reload. `/server` itself is the session's.

use std::sync::Arc;

use soulshale_protocol::text::{Component, style};

use crate::chat::{note, refusal, usage};
use crate::{Control, Shared};

/// Who runs a command.
#[derive(Debug)]
pub(crate) enum Sender<'a> {
    Console,
    Player {
        name: &'a str,
        uuid: &'a str,
        /// The server the player is on.
        server: Option<&'a str>,
    },
}

/// Runs `line` (without `/`) if it is a shared command the sender may use; `None` passes it on
/// to the backend.
pub(crate) fn run(shared: &Shared, sender: &Sender<'_>, line: &str) -> Option<Vec<Component>> {
    let config = shared.config();
    let mut words = line.split_whitespace();
    let command = words.next()?;
    let allowed = match sender {
        Sender::Console => true,
        Sender::Player { name, uuid, .. } => config.permitted(command, name, uuid),
    };
    if !allowed {
        return None;
    }
    let args: Vec<&str> = words.collect();
    let line = match command {
        "glist" => return Some(player_list(shared, args.first().copied())),
        "send" => match args.as_slice() {
            [who, target] => send(shared, sender, who, target),
            _ => usage("/send", "<player|all|current> <server>"),
        },
        "alert" if args.is_empty() => usage("/alert", "<message>"),
        "alert" => {
            let text = legacy_colors(&format!("&8[&4Alert&8]&r {}", args.join(" ")));
            let n = shared.control_all(|_| true, || Control::Chat(Component::text(text.clone())));
            log::info!("Alert: {}", args.join(" "));
            note(&["Sent the alert to ", &n.to_string(), " players."])
        }
        "proxy" => match args.first().copied() {
            Some("reload") => match shared.reload() {
                Ok(()) => note(&["Reloaded the configuration."]),
                Err(e) => refusal(&[&format!("The configuration was not reloaded: {e}")]),
            },
            Some("info") => {
                let servers: Vec<&str> = config.servers.keys().map(String::as_str).collect();
                let players = shared.players.lock().map_or(0, |p| p.len());
                return Some(vec![
                    style::title(Component::text(format!(
                        "Proxy {} for Minecraft {}",
                        env!("CARGO_PKG_VERSION"),
                        soulshale_protocol::VERSION_ID
                    ))),
                    note(&["Players: ", &players.to_string()]),
                    note(&["Servers: ", &servers.join(", ")]),
                ]);
            }
            _ => usage("/proxy", "<reload|info>"),
        },
        _ => return None,
    };
    Some(vec![line])
}

/// A console command line; the answer as plain text.
pub(crate) fn console(shared: &Arc<Shared>, line: &str) -> String {
    let line = line.trim().trim_start_matches('/');
    let mut words = line.split_whitespace();
    match words.next() {
        None => String::new(),
        Some("help") => "Commands: glist [server], send <player|all> <server>, alert <message>, \
                         kick <player> [reason], \
                         proxy <reload|info|upgrade>, end"
            .to_owned(),
        Some("kick") => {
            let Some(name) = words.next() else {
                return "Usage: kick <player> [reason]".to_owned();
            };
            let reason: Vec<&str> = words.collect();
            let reason = if reason.is_empty() {
                "Kicked by an operator.".to_owned()
            } else {
                reason.join(" ")
            };
            let order = Control::Kick(Component::text(legacy_colors(&reason)));
            if shared.control_by_name(name, order) {
                format!("Kicked {name}.")
            } else {
                format!("There is no player named {name}.")
            }
        }
        Some("proxy") if line.split_whitespace().nth(1) == Some("upgrade") => {
            crate::handover::upgrade(shared)
        }
        Some(_) => match run(shared, &Sender::Console, line) {
            Some(lines) => {
                let lines: Vec<String> = crate::chat::answer(lines)
                    .iter()
                    .map(|line| strip_codes(&line.plain()))
                    .collect();
                lines.join("\n")
            }
            None => "Unknown command. Type help for the list.".to_owned(),
        },
    }
}

/// `glist`: the players of every server, or of one, and the total.
fn player_list(shared: &Shared, only: Option<&str>) -> Vec<Component> {
    let config = shared.config();
    let Ok(players) = shared.players.lock() else {
        return Vec::new();
    };
    let mut lines = vec![style::title(Component::text(format!(
        "Players online: {}",
        players.len()
    )))];
    for server in config.servers.keys() {
        if only.is_some_and(|o| !o.eq_ignore_ascii_case(server)) {
            continue;
        }
        let mut names: Vec<&str> = players
            .values()
            .filter(|p| p.server.as_deref() == Some(server.as_str()))
            .map(|p| p.name.as_str())
            .collect();
        names.sort_unstable();
        let mut parts = vec![style::value(server.as_str()), players_text(names.len())];
        if !names.is_empty() {
            parts.push(style::value(names.join(", ")));
        }
        lines.push(style::joined(parts));
    }
    if lines.len() == 1
        && let Some(server) = only
    {
        return vec![no_server(server)];
    }
    lines
}

/// `1 player`, `3 players`.
pub(crate) fn players_text(n: usize) -> Component {
    let word = if n == 1 { " player" } else { " players" };
    note(&["", &n.to_string(), word])
}

/// The refusal of an unknown server name.
pub(crate) fn no_server(name: &str) -> Component {
    refusal(&["There is no server named ", name, "."])
}

/// `send`: moves one player, everybody, or everybody on the sender's server.
fn send(shared: &Shared, sender: &Sender<'_>, who: &str, target: &str) -> Component {
    let config = shared.config();
    let Some((target, _)) = config.servers.get_key_value(target) else {
        return no_server(target);
    };
    let to: Arc<str> = Arc::from(target.as_str());
    let order = || Control::Send(Arc::clone(&to));
    let n = match who {
        "all" => shared.control_all(|_| true, order),
        "current" => {
            let Sender::Player {
                server: Some(here), ..
            } = sender
            else {
                return refusal(&["Only a player on a server can send everybody on it."]);
            };
            shared.control_all(|p| p.server.as_deref() == Some(*here), order)
        }
        name => {
            if !shared.control_by_name(name, order()) {
                return refusal(&["There is no player named ", name, "."]);
            }
            1
        }
    };
    note(&["Sending ", &n.to_string(), " players to ", target, "."])
}

/// `&` colour and format codes as the `§` codes clients render in plain text.
pub(crate) fn legacy_colors(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&'
            && let Some(&code) = chars.peek()
            && "0123456789abcdefklmnorABCDEFKLMNOR".contains(code)
        {
            out.push('§');
            out.push(code.to_ascii_lowercase());
            chars.next();
            continue;
        }
        out.push(c);
    }
    out
}

/// Text without `§` codes, for the console.
fn strip_codes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '§' {
            chars.next();
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn colour_codes() {
        assert_eq!(super::legacy_colors("&4Red &zx &"), "§4Red &zx &");
        assert_eq!(super::strip_codes("§4Red§r!"), "Red!");
    }
}
