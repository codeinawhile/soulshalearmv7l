//! The answers of `/world`: the help, the question before a world is deleted, and short forms
//! for refusals and answers ([`crate::chat`]).

use soulshale_protocol::text::{Component, style};

use super::command::Outcome;
use crate::chat;
pub(super) use crate::chat::{hinted, note, refusal};

/// An answer of one line.
pub(super) fn reply(line: Component) -> Outcome {
    Outcome::Reply(vec![line])
}

/// A refusal; the odd ones of `parts` are what is wrong.
pub(super) fn err(parts: &[&str]) -> Outcome {
    reply(refusal(parts))
}

/// A refusal with the way out behind it.
pub(super) fn err_hint(parts: &[&str], hint: &[&str]) -> Outcome {
    reply(hinted(refusal(parts), note(hint)))
}

/// An answer in grey; the odd ones of `parts` are names and commands.
pub(super) fn ok(parts: &[&str]) -> Outcome {
    reply(note(parts))
}

/// A message to another player.
pub(super) fn told(line: Component) -> crate::Control {
    crate::Control::Chat(chat::said(line))
}

/// The question `/world delete` asks.
pub(super) fn delete_question(seconds: u64) -> Outcome {
    let click = |label: &str, command: &str| {
        style::fill(
            Component::text(label),
            command,
            Component::text(format!("Fills in {command}")),
        )
    };
    Outcome::Reply(vec![
        refusal(&["Your Overworld, Nether and End are deleted for good."]),
        note(&["Players on them go to the lobby and your invited friends lose access."]),
        style::joined([
            note(&["Confirm within ", &seconds.to_string(), " seconds"]),
            click("confirm", "/world delete confirm"),
            click("cancel", "/world delete cancel"),
        ]),
    ])
}

/// The `/world help` lines: command, argument, description.
const HELP: [(&str, &str, &str); 8] = [
    ("/world", "", "go to your world"),
    ("/world invite", "<player>", "let a friend in"),
    ("/world uninvite", "<player>", "take an invite back"),
    ("/world join", "<player>", "join a friend's world"),
    ("/world list", "", "your world and friends"),
    ("/world difficulty", "<difficulty>", "change it"),
    ("/world delete", "", "delete your world for good"),
    ("/lobby", "", "back to the lobby"),
];

/// The `/world help` line only admins see.
const ADMIN_HELP: (&str, &str, &str) = ("/world follow", "<player>", "watch a player, unseen");

/// `/world help`; with the admins' lines for an admin.
pub(super) fn help(admin: bool) -> Outcome {
    let admin = admin.then_some(ADMIN_HELP);
    let mut lines = vec![style::title(Component::text("Your world"))];
    lines.extend(HELP.into_iter().chain(admin).map(|(command, arg, what)| {
        let details = if arg == "<difficulty>" {
            "peaceful, easy, normal or hard\n"
        } else {
            ""
        };
        style::help_entry(command, arg, Component::text(what), details)
    }));
    Outcome::Reply(lines)
}
