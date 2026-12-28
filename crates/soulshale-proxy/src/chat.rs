//! What the proxy itself says in the chat, in the look every Soulshale message has
//! ([`style`]): `Soulshale » ` in front, once for an answer of several lines.

use soulshale_protocol::text::Component;
use soulshale_protocol::text::style::{self, Look};

/// A message of one line.
pub(crate) fn said(line: Component) -> Component {
    Look::default().message(line)
}

/// An answer of several lines.
pub(crate) fn answer(lines: Vec<Component>) -> Vec<Component> {
    Look::default().answer(lines)
}

/// Grey text; the odd ones of `parts` stand out: commands to type gold, the rest white.
pub(crate) fn note(parts: &[&str]) -> Component {
    marked(parts, |part: &str| {
        if part.starts_with('/') {
            style::command(part)
        } else {
            style::value(part)
        }
    })
    .color(style::TEXT)
}

/// A refusal; the odd ones of `parts` are what is wrong.
pub(crate) fn refusal(parts: &[&str]) -> Component {
    marked(parts, |part: &str| style::faulty(part)).color(style::ERROR)
}

/// A refusal with the way out behind it.
pub(crate) fn hinted(refusal: Component, hint: Component) -> Component {
    Component::empty()
        .append(refusal)
        .append(Component::text(" "))
        .append(hint)
}

/// The refusal of a command that was typed wrong.
pub(crate) fn usage(command: &str, arguments: &str) -> Component {
    hinted(
        refusal(&["The command is not typed correctly."]),
        style::field(Component::text("Usage"), style::usage(command, arguments)),
    )
}

/// `parts` alternate between plain text (even) and what stands out (odd).
fn marked(parts: &[&str], mark: impl Fn(&str) -> Component) -> Component {
    let mut out = Component::empty();
    for (i, part) in parts.iter().enumerate().filter(|(_, p)| !p.is_empty()) {
        out = out.append(if i % 2 == 1 {
            mark(part)
        } else {
            Component::text(*part)
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_proxy_speaks_as_soulshale() {
        assert_eq!(
            said(note(&["Invited ", "Bob", "."])).plain(),
            "Soulshale » Invited Bob."
        );
        let command = note(&["Type ", "/world", " first."]).to_json_string();
        assert!(command.contains("suggest_command"), "{command}");
        let wrong = refusal(&["", "Bob", " is not online."]).to_json_string();
        assert!(wrong.contains("\"underlined\":true"), "{wrong}");
    }
}
