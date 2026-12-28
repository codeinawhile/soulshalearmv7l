//! The look of what Soulshale says in the chat, one for the server, the proxy and Soulshale's
//! own plugins (`docs/commands.md`, "How the commands look"):
//!
//! - `Soulshale » ` in front of a message, once for an answer of several lines ([`Look`]);
//! - text grey, values white, refusals and mistakes red with the faulty word underlined;
//! - the gold of the name only where a click or typing it as it stands does something;
//! - an answer of several lines starts with its title in white; the lines below are indented by
//!   two spaces, their parts separated by ` · `;
//! - `‹ previous page · next page ›` below a list of several pages.
//!
//! The commands build their lines with the functions here, in the default colours; [`Look`] puts
//! the name in front and changes the colours to the configured ones when a line goes out. The
//! console and RCON get the same lines without colours ([`colorless`]).
//!
//! Log lines mark what matters with colours of their own through [`console`].

use std::fmt;

use super::{Arg, ClickEvent, Color, Component, Content, HoverEvent, NamedColor, Style};

/// The name in front, and everything that can be clicked or typed.
pub const ACCENT: Color = Color::Rgb(0xE6_B0_4A);
/// `»`, `·`, `‹` and `›`.
pub const MARKS: Color = Color::Named(NamedColor::DarkGray);
/// Text.
pub const TEXT: Color = Color::Named(NamedColor::Gray);
/// Values (numbers, names, places) and titles.
pub const VALUE: Color = Color::Named(NamedColor::White);
/// Refusals and mistakes, and values that are a problem.
pub const ERROR: Color = Color::Named(NamedColor::Red);

/// Titles in log lines ([`console`]).
pub const TITLE: NamedColor = NamedColor::Gold;
/// Names in log lines ([`console`]).
pub const NAME: NamedColor = NamedColor::Yellow;
/// Commands and settings in log lines ([`console`]).
pub const COMMAND: NamedColor = NamedColor::Aqua;
/// What worked, in log lines ([`console`]).
pub const SUCCESS: NamedColor = NamedColor::Green;
/// What needs attention, in log lines ([`console`]).
pub const WARNING: NamedColor = NamedColor::Gold;

/// Characters that fit one line of the chat at its default width (320 pixels): longer lines
/// wrap, so what does not fit goes into a hover text.
pub const MAX_LINE: usize = 53;

/// Who speaks and in which colours.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    /// The name in front of a message; none is shown when it is empty.
    pub name: String,
    /// Instead of [`ACCENT`].
    pub accent: Color,
    /// Instead of [`MARKS`].
    pub marks: Color,
    /// Instead of [`TEXT`].
    pub text: Color,
    /// Instead of [`VALUE`].
    pub values: Color,
    /// Instead of [`ERROR`].
    pub errors: Color,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            name: "Soulshale".to_owned(),
            accent: ACCENT,
            marks: MARKS,
            text: TEXT,
            values: VALUE,
            errors: ERROR,
        }
    }
}

impl Look {
    /// A message of one line: the name in front of it.
    #[must_use]
    pub fn message(&self, line: Component) -> Component {
        let line = if self.name.is_empty() {
            line
        } else {
            Component::empty()
                .append(colored(self.name.as_str(), ACCENT))
                .append(colored(" » ", MARKS))
                .append(line)
        };
        self.short(line)
    }

    /// An answer: the name in front of the first line, the others indented.
    pub fn answer(&self, lines: impl IntoIterator<Item = Component>) -> Vec<Component> {
        lines
            .into_iter()
            .enumerate()
            .map(|(i, line)| {
                if i == 0 {
                    self.message(line)
                } else {
                    self.short(Component::text("  ").append(line))
                }
            })
            .collect()
    }

    /// A text above the hotbar: only the colours.
    #[must_use]
    pub fn short(&self, mut line: Component) -> Component {
        let colors = [
            (ACCENT, self.accent),
            (MARKS, self.marks),
            (TEXT, self.text),
            (VALUE, self.values),
            (ERROR, self.errors),
        ];
        if colors.iter().any(|(from, to)| from != to) {
            restyle(&mut line, &|style| {
                if let Some(color) = &mut style.color
                    && let Some((_, to)) = colors.iter().find(|(from, _)| from == color)
                {
                    *color = *to;
                }
            });
        }
        line
    }
}

/// Changes the style of every part of `c`, its arguments and hover texts included.
fn restyle(c: &mut Component, change: &dyn Fn(&mut Style)) {
    change(&mut c.style);
    if let Some(HoverEvent::ShowText(text)) = c.style.hover_event.as_deref_mut() {
        restyle(text, change);
    }
    if let Content::Translatable { args, .. } = &mut c.content {
        for arg in args {
            if let Arg::Component(arg) = arg {
                restyle(arg, change);
            }
        }
    }
    for part in &mut c.extra {
        restyle(part, change);
    }
}

/// The same text without colours and underlines, for the console and RCON.
#[must_use]
pub fn colorless(mut c: Component) -> Component {
    restyle(&mut c, &|style| {
        style.color = None;
        style.underlined = None;
    });
    c
}

/// Text in a colour.
pub fn colored(text: impl Into<String>, color: Color) -> Component {
    Component::text(text).color(color)
}

/// Plain text.
pub fn text(c: Component) -> Component {
    c.color(TEXT)
}

/// A value: a number, a name, a place.
pub fn value(text: impl Into<String>) -> Component {
    colored(text, VALUE)
}

/// A value that is red when it is a problem.
pub fn measured(text: impl Into<String>, problem: bool) -> Component {
    colored(text, if problem { ERROR } else { VALUE })
}

/// The title of an answer or of a part of it.
pub fn title(c: Component) -> Component {
    c.color(VALUE)
}

/// A refusal or a mistake; the way out goes behind it as [`text`].
pub fn error(c: Component) -> Component {
    c.color(ERROR)
}

/// The faulty word of a mistake.
pub fn faulty(word: impl Into<String>) -> Component {
    colored(word, ERROR).underlined(true)
}

/// Part of a log line in a colour of the palette, as `§` codes: the console shows them as
/// terminal colours, the log file and consoles without colours strip them. Formats without
/// allocating.
pub fn console<T: fmt::Display>(color: NamedColor, text: T) -> Console<T> {
    Console(color, text)
}

/// See [`console`].
#[derive(Debug)]
pub struct Console<T>(NamedColor, T);

impl<T: fmt::Display> fmt::Display for Console<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "§{}{}§r", self.0.legacy_code(), self.1)
    }
}

/// ` · ` between parts of a line.
pub fn separator() -> Component {
    colored(" · ", MARKS)
}

/// `parts` with ` · ` between them.
pub fn joined(parts: impl IntoIterator<Item = Component>) -> Component {
    let mut line = Component::empty();
    for (i, part) in parts.into_iter().enumerate() {
        if i > 0 {
            line = line.append(separator());
        }
        line = line.append(part);
    }
    line
}

/// `Title · page 1 of 3`; a single page shows no numbers.
pub fn title_page(c: Component, page: usize, pages: usize) -> Component {
    if pages <= 1 {
        return title(c);
    }
    joined([
        title(c),
        colored("page ", TEXT)
            .append(value(page.to_string()))
            .append(Component::text(" of "))
            .append(value(pages.to_string())),
    ])
}

/// `Label: value`.
pub fn field(label: Component, value: Component) -> Component {
    Component::empty()
        .color(TEXT)
        .append(label)
        .append(Component::text(": "))
        .append(value)
}

/// Details of a component when one points at it, in grey.
pub fn hover(c: Component, details: Component) -> Component {
    c.hover(HoverEvent::ShowText(text(details)))
}

/// `label` as something to click, with `what` the click does.
pub fn click(label: Component, what: Component, event: ClickEvent) -> Component {
    hover(label.color(ACCENT).click(event), what)
}

/// `label` runs `command`: only for commands that show something or turn a page.
pub fn run(label: Component, command: &str, what: Component) -> Component {
    click(label, what, ClickEvent::RunCommand(command.to_owned()))
}

/// `label` puts `command` into the chat field as it stands: for everything that changes
/// something.
pub fn fill(label: Component, command: &str, what: Component) -> Component {
    click(label, what, ClickEvent::SuggestCommand(command.to_owned()))
}

/// A command to type as it stands; a click puts it into the chat field.
pub fn command(command: &str) -> Component {
    fill(
        Component::text(command),
        command,
        Component::text("Click to put it into the chat field"),
    )
}

/// `name` with the leading words of `arguments` that are typed as they stand, and the rest, which
/// one fills in (`<value>`, `[optional]`, `one|other`).
fn as_typed<'a>(name: &str, arguments: &'a str) -> (String, &'a str) {
    let mut command = name.to_owned();
    let mut rest = arguments;
    while !rest.is_empty() {
        let (word, after) = rest.split_once(' ').unwrap_or((rest, ""));
        if word.contains(['<', '[', '|']) {
            break;
        }
        command.push(' ');
        command.push_str(word);
        rest = after;
    }
    (command, rest)
}

/// `/command <arguments>`: the command to type with `hover`, then what it takes.
fn typed(name: &str, arguments: &str, hover: Component) -> Component {
    let (command, rest) = as_typed(name, arguments);
    if rest.is_empty() {
        return fill(Component::text(command.as_str()), &command, hover);
    }
    let entry = fill(
        Component::text(command.as_str()),
        &format!("{command} "),
        hover,
    );
    Component::empty()
        .append(entry)
        .append(colored(format!(" {rest}"), TEXT))
}

/// `/command <arguments>`: the command to type, then what it takes.
pub fn usage(name: &str, arguments: &str) -> Component {
    typed(
        name,
        arguments,
        Component::text("Click to put it into the chat field"),
    )
}

/// `/command · description` of a help list; `details` (the full usage, the permission) when one
/// points at the command.
pub fn help_entry(name: &str, arguments: &str, description: Component, details: &str) -> Component {
    let entry = typed(
        name,
        arguments,
        Component::text(format!("{details}Click to put it into the chat field")),
    );
    joined([entry, text(description)])
}

/// The page `page` (from 1) of `items` with `per_page` each: the items, the page (clamped to
/// the last one) and the number of pages (at least 1).
pub fn page<T>(items: &[T], page: usize, per_page: usize) -> (&[T], usize, usize) {
    let per_page = per_page.max(1);
    let pages = items.len().div_ceil(per_page).max(1);
    let page = page.clamp(1, pages);
    let start = page.saturating_sub(1).saturating_mul(per_page);
    let end = start.saturating_add(per_page).min(items.len());
    (items.get(start..end).unwrap_or(&[]), page, pages)
}

/// `‹ previous page · next page ›` below a list of several pages, only with what exists: a click
/// runs `<command> <page>`. `None` for a single page.
pub fn pager(command: &str, page: usize, pages: usize) -> Option<Component> {
    if pages <= 1 {
        return None;
    }
    let turn = |label: &str, to: usize| {
        run(
            Component::text(label),
            &format!("{command} {to}"),
            Component::text(format!("Shows page {to}")),
        )
    };
    let before = (page > 1).then(|| turn("previous page", page.saturating_sub(1)));
    let after = (page < pages).then(|| turn("next page", page.saturating_add(1)));
    Some(
        colored("‹ ", MARKS)
            .append(joined(before.into_iter().chain(after)))
            .append(Component::text(" ›")),
    )
}

/// A whole number with thousands separators: `1,234,567`.
pub fn number(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len().saturating_mul(2));
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && digits.len().saturating_sub(i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_parts_are_legacy_codes() {
        assert_eq!(console(SUCCESS, "Done").to_string(), "§aDone§r");
        assert_eq!(console(TITLE, 7).to_string(), "§67§r");
        assert_eq!(NamedColor::Black.legacy_code(), '0');
        assert_eq!(NamedColor::White.legacy_code(), 'f');
    }

    #[test]
    fn words_typed_as_they_stand_belong_to_the_command() {
        assert_eq!(as_typed("/a", "b c"), ("/a b c".to_owned(), ""));
        assert_eq!(as_typed("/a", "b <c> d"), ("/a b".to_owned(), "<c> d"));
        assert_eq!(as_typed("/a", "on|off"), ("/a".to_owned(), "on|off"));
    }

    #[test]
    fn only_the_first_line_has_the_name() {
        let lines = Look::default().answer([
            title(Component::text("Worlds")),
            field(Component::text("Players"), value("3")),
        ]);
        let shown: Vec<String> = lines.iter().map(Component::plain).collect();
        assert_eq!(shown, ["Soulshale » Worlds", "  Players: 3"]);
        let first = lines
            .first()
            .map(Component::to_json_string)
            .unwrap_or_default();
        assert!(
            first.contains(r##""text":"Soulshale","color":"#E6B04A""##),
            "{first}"
        );
        assert!(
            first.contains(r#""text":" » ","color":"dark_gray""#),
            "{first}"
        );
    }

    #[test]
    fn a_mistake_is_red_and_its_way_out_grey() {
        let line = error(Component::text("There is no block "))
            .append(faulty("stoen"))
            .append(Component::text("."))
            .append(text(Component::text(" Did you mean ")).append(command("stone")));
        let json = line.to_json_string();
        for part in [
            r#""text":"stoen","color":"red","underlined":true"#,
            r#""color":"gray"}],"color":"red"}"#,
            r##""text":"stone","color":"#E6B04A""##,
        ] {
            assert!(json.contains(part), "{part} in {json}");
        }
    }

    #[test]
    fn configured_colours_reach_every_part_and_the_console_has_none() {
        let look = Look {
            name: "Castle".to_owned(),
            accent: Color::Named(NamedColor::Aqua),
            ..Look::default()
        };
        let line = text(Component::translatable_args(
            "a",
            vec![command("/x").into(), value("1").into()],
        ));
        let line = look.message(line.fallback("%s %s"));
        assert_eq!(line.plain().split(' ').next(), Some("Castle"));
        let json = line.to_json_string();
        assert!(
            !json.contains("#E6B04A") && json.contains(r#""text":"/x","color":"aqua""#),
            "{json}"
        );
        assert!(!colorless(line).to_json_string().contains("color"));
        let unnamed = Look {
            name: String::new(),
            ..Look::default()
        };
        assert_eq!(unnamed.message(Component::text("a")).plain(), "a");
    }

    #[test]
    fn titles_and_pagers_show_only_the_pages_there_are() {
        let title = |page, pages| title_page(Component::text("Help"), page, pages).plain();
        assert_eq!(title(1, 1), "Help");
        assert_eq!(title(2, 3), "Help · page 2 of 3");
        let shown = |page, pages| pager("/x", page, pages).map(|p| p.plain());
        assert_eq!(shown(1, 1), None);
        assert_eq!(shown(1, 3).as_deref(), Some("‹ next page ›"));
        assert_eq!(
            shown(2, 3).as_deref(),
            Some("‹ previous page · next page ›")
        );
        assert_eq!(shown(3, 3).as_deref(), Some("‹ previous page ›"));
        let json = pager("/x", 2, 3)
            .map(|p| p.to_json_string())
            .unwrap_or_default();
        assert!(json.contains("/x 1") && json.contains("/x 3"), "{json}");
    }

    #[test]
    fn help_entries_read_well() {
        let entry = help_entry(
            "/soulshale debug",
            "<player>",
            Component::text("Connection"),
            "",
        );
        assert_eq!(entry.plain(), "/soulshale debug <player> · Connection");
        let entry = help_entry("/soulshale ping", "", Component::text("Latency"), "");
        assert_eq!(entry.plain(), "/soulshale ping · Latency");
    }

    #[test]
    fn pages_and_numbers() {
        let items: Vec<u32> = (0..20).collect();
        assert_eq!(page(&items, 1, 8), (items.get(0..8).unwrap_or(&[]), 1, 3));
        assert_eq!(page(&items, 9, 8), (items.get(16..20).unwrap_or(&[]), 3, 3));
        assert_eq!(page::<u32>(&[], 2, 8), (&[][..], 1, 1));
        assert_eq!(number(0), "0");
        assert_eq!(number(999), "999");
        assert_eq!(number(1_234_567), "1,234,567");
    }
}
