//! Texts for players: plain, JSON text components, or a short markup ([`Text::mini`]).

use std::fmt::Write as _;

use soulshale_abi::{self as abi, text_format};

/// A text for players (chat, titles, names, kick reasons).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Text {
    text: String,
    json: bool,
}

impl Text {
    /// Plain text.
    pub fn plain(text: impl Into<String>) -> Text {
        Text {
            text: text.into(),
            json: false,
        }
    }

    /// A JSON text component, e.g. `{"text":"Hi","color":"gold"}`.
    pub fn json(component: impl Into<String>) -> Text {
        Text {
            text: component.into(),
            json: true,
        }
    }

    /// Text with markup: colour tags (`<gold>`, `<#ff8800>`), `<bold>`/`<b>`, `<italic>`/`<i>`,
    /// `<underlined>`/`<u>`, `<strikethrough>`/`<st>`, `<obfuscated>`/`<obf>`, closing tags
    /// (`</gold>`) and `<reset>`. Unknown tags stay as they are; `\<` is a literal `<`.
    pub fn mini(markup: &str) -> Text {
        Text::json(mini_to_json(markup))
    }

    /// The text as given.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Whether it is a JSON text component.
    pub fn is_json(&self) -> bool {
        self.json
    }

    /// The words without formatting, for the console and logs: a JSON component's `text`
    /// values joined (translated and other components contribute nothing).
    pub(crate) fn plain_text(&self) -> String {
        if !self.json {
            return self.text.clone();
        }
        let mut out = String::new();
        let mut rest = self.text.as_str();
        while let Some(i) = rest.find("\"text\":\"") {
            rest = &rest[i + 8..];
            let mut chars = rest.char_indices();
            while let Some((at, c)) = chars.next() {
                match c {
                    '"' => {
                        rest = &rest[at + 1..];
                        break;
                    }
                    '\\' => match chars.next().map(|(_, e)| e) {
                        Some('n') => out.push('\n'),
                        Some('t') => out.push('\t'),
                        Some('u') => {
                            let hex: String = chars.by_ref().take(4).map(|(_, h)| h).collect();
                            out.extend(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32));
                        }
                        Some(e) => out.push(e),
                        None => {}
                    },
                    c => out.push(c),
                }
            }
        }
        out
    }

    /// The text as the ABI passes it, borrowed from `self`.
    pub fn raw(&self) -> abi::Text {
        abi::Text {
            text: abi::Str::new(&self.text),
            format: if self.json {
                text_format::JSON
            } else {
                text_format::PLAIN
            },
        }
    }
}

type ClickFn = Box<dyn Fn(&crate::Ctx<'_>, abi::Uuid, &str) -> crate::Result<()> + Send + Sync>;

/// Registers a click callback (Paper's `ClickEvent.callback`, needs players 1.22) and returns
/// the id of its custom click action: a text whose click event is
/// `{"action":"custom","id":<the id>}` runs `f` with the player and the click's payload (SNBT,
/// empty without one) on the player's owner, with a read-only view of its world. It runs at
/// most `uses` times (0: any number), ends after `ttl_seconds` (0: never), and only for
/// `player` when one is given.
///
/// ```no_run
/// # use soulshale_plugin::prelude::*;
/// # fn f(player: Uuid) -> Result<()> {
/// let id = soulshale_plugin::click_callback(1, 300, Some(player), |_ctx, _who, _payload| {
///     // the player confirmed
///     Ok(())
/// })?;
/// let text = Text::json(format!(
///     r#"{{"text":"[Confirm]","click_event":{{"action":"custom","id":"{id}"}}}}"#
/// ));
/// # Ok(()) }
/// ```
pub fn click_callback(
    uses: u32,
    ttl_seconds: u32,
    player: Option<abi::Uuid>,
    f: impl Fn(&crate::Ctx<'_>, abi::Uuid, &str) -> crate::Result<()> + Send + Sync + 'static,
) -> crate::Result<String> {
    let f: ClickFn = Box::new(f);
    let user = crate::entry::Handover::new(f);
    let spec = abi::players::ClickCallbackSpec {
        size: abi::size_of::<abi::players::ClickCallbackSpec>(),
        run: run_click,
        drop: Some(crate::entry::drop_box::<ClickFn>),
        user: user.user(),
        uses,
        ttl_seconds,
        player: player.unwrap_or(abi::Uuid::from_u128(0)),
    };
    let id = user.settle(crate::raw::players::click_callback(&spec))?;
    Ok(format!("soulshale:callback/{id}"))
}

unsafe extern "C" fn run_click(
    user: *mut std::ffi::c_void,
    ctx: abi::Ctx,
    player: abi::Uuid,
    payload: abi::Str,
) -> abi::Status {
    crate::entry::guard(|| {
        // SAFETY: `user` is the callback's box, alive until the host drops it; the payload is
        // valid for the call.
        let (Some(f), payload) = (unsafe { (user.cast::<ClickFn>().as_ref(), str(payload)) })
        else {
            return abi::status::INVALID_ARGUMENT;
        };
        let ctx = crate::Ctx::new(ctx);
        crate::entry::report("a click callback", Some(f(&ctx, player, payload)))
    })
}

impl From<&str> for Text {
    fn from(text: &str) -> Text {
        Text::plain(text)
    }
}

impl From<String> for Text {
    fn from(text: String) -> Text {
        Text::plain(text)
    }
}

impl From<&String> for Text {
    fn from(text: &String) -> Text {
        Text::plain(text.clone())
    }
}

/// [`Text::mini`] with `format!` arguments: `text!("<gold>Welcome, {}!", name)`. The arguments
/// are read as markup too; pass untrusted text through [`Text::plain`] instead.
#[macro_export]
macro_rules! text {
    ($($arg:tt)*) => { $crate::Text::mini(&format!($($arg)*)) };
}

/// A borrowed ABI string as `&str`; invalid UTF-8 becomes empty.
///
/// # Safety
///
/// `s` points to `s.len` readable bytes that outlive `'a`.
pub(crate) unsafe fn str<'a>(s: abi::Str) -> &'a str {
    // SAFETY: guaranteed by the caller.
    unsafe { s.to_str() }.unwrap_or_default()
}

const COLORS: [&str; 16] = [
    "black",
    "dark_blue",
    "dark_green",
    "dark_aqua",
    "dark_red",
    "dark_purple",
    "gold",
    "gray",
    "dark_gray",
    "blue",
    "green",
    "aqua",
    "red",
    "light_purple",
    "yellow",
    "white",
];

const DECORATIONS: [(&str, &str); 10] = [
    ("bold", "bold"),
    ("b", "bold"),
    ("italic", "italic"),
    ("i", "italic"),
    ("em", "italic"),
    ("underlined", "underlined"),
    ("u", "underlined"),
    ("strikethrough", "strikethrough"),
    ("st", "strikethrough"),
    ("obfuscated", "obfuscated"),
];

/// One style change of the markup.
#[derive(Clone, Debug, PartialEq)]
enum Style {
    Color(String),
    Decoration(&'static str),
}

fn style_of(tag: &str) -> Option<Style> {
    if COLORS.contains(&tag) {
        return Some(Style::Color(tag.to_owned()));
    }
    if tag.len() == 7 && tag.starts_with('#') && tag[1..].bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(Style::Color(tag.to_owned()));
    }
    if tag == "obf" {
        return Some(Style::Decoration("obfuscated"));
    }
    DECORATIONS
        .iter()
        .find(|(name, _)| *name == tag)
        .map(|(_, d)| Style::Decoration(d))
}

fn mini_to_json(markup: &str) -> String {
    let mut parts = String::from("[\"\"");
    let mut stack: Vec<Style> = Vec::new();
    let mut run = String::new();
    let mut rest = markup;
    while let Some(i) = rest.find(['<', '\\']) {
        run.push_str(&rest[..i]);
        rest = &rest[i..];
        if let Some(after) = rest.strip_prefix("\\<") {
            run.push('<');
            rest = after;
            continue;
        }
        if let Some(after) = rest.strip_prefix('\\') {
            run.push('\\');
            rest = after;
            continue;
        }
        let Some(end) = rest.find('>') else { break };
        let tag = &rest[1..end];
        let (closing, name) = tag.strip_prefix('/').map_or((false, tag), |n| (true, n));
        let known = name == "reset" || style_of(name).is_some();
        if !known {
            run.push_str(&rest[..=end]);
            rest = &rest[end + 1..];
            continue;
        }
        flush(&mut parts, &mut run, &stack);
        if name == "reset" {
            stack.clear();
        } else if let Some(style) = style_of(name) {
            if closing {
                if let Some(pos) = stack.iter().rposition(|s| *s == style) {
                    stack.remove(pos);
                }
            } else {
                stack.push(style);
            }
        }
        rest = &rest[end + 1..];
    }
    run.push_str(rest);
    flush(&mut parts, &mut run, &stack);
    parts.push(']');
    parts
}

fn flush(parts: &mut String, run: &mut String, stack: &[Style]) {
    if run.is_empty() {
        return;
    }
    parts.push_str(",{\"text\":");
    push_json_string(parts, run);
    if let Some(color) = stack.iter().rev().find_map(|s| match s {
        Style::Color(c) => Some(c),
        Style::Decoration(_) => None,
    }) {
        let _ = write!(parts, ",\"color\":\"{color}\"");
    }
    for style in stack {
        if let Style::Decoration(d) = style {
            let _ = write!(parts, ",\"{d}\":true");
        }
    }
    parts.push('}');
    run.clear();
}

fn push_json_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if u32::from(c) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_becomes_components() {
        assert_eq!(
            Text::mini("<gold>Hi <b>there</b></gold>!").as_str(),
            r#"["",{"text":"Hi ","color":"gold"},{"text":"there","color":"gold","bold":true},{"text":"!"}]"#
        );
        assert_eq!(
            Text::mini("a \\<b> <nope>").as_str(),
            r#"["",{"text":"a <b> <nope>"}]"#
        );
    }

    #[test]
    fn console_shows_the_words_only() {
        assert_eq!(
            Text::mini("<gold>Hi <b>\"x\"</b></gold>!").plain_text(),
            "Hi \"x\"!"
        );
        assert_eq!(Text::plain("<b>").plain_text(), "<b>");
    }
}
