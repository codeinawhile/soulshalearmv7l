//! A console line of a `SERVER_LOG` batch.

use soulshale_abi::events::{self as ev, log_flag};

use super::Lent;

/// A console line ([`ServerLogEvent::lines`](super::ServerLogEvent::lines)).
#[derive(Clone, Copy, Debug)]
pub struct LogLine<'a> {
    raw: &'a ev::LogLine,
    plugin: &'a str,
    text: &'a str,
}

impl<'a> LogLine<'a> {
    /// The view of a line the event lends.
    pub(crate) fn new(lent: &Lent, raw: &'a ev::LogLine) -> Self {
        LogLine {
            raw,
            plugin: lent.str(raw.plugin),
            text: lent.str(raw.text),
        }
    }

    /// One of [`log_level`](soulshale_abi::log_level): the smaller, the more serious.
    pub fn level(&self) -> u32 {
        self.raw.level
    }

    /// When it was logged, in milliseconds since 1970 (UTC).
    pub fn time(&self) -> i64 {
        self.raw.time
    }

    /// Counts the lines while a handler is armed. A gap means lines this plugin does not get:
    /// they did not fit, or are its own.
    pub fn seq(&self) -> u64 {
        self.raw.seq
    }

    /// The id of the plugin that logged it, empty for the server. The lines of Java plugins come
    /// from `openbukkit`, with `[Name]` in the text.
    pub fn plugin(&self) -> &'a str {
        self.plugin
    }

    /// The text as the console shows it, without time, thread, level, `[id]` and colours; may
    /// hold line breaks.
    pub fn text(&self) -> &'a str {
        self.text
    }

    /// Whether it is the server's own line about a command somebody issued.
    pub fn is_command(&self) -> bool {
        self.raw.flags & log_flag::COMMAND != 0
    }

    /// Whether the text holds an IP address, as `log-ips=false` would find it.
    pub fn has_address(&self) -> bool {
        self.raw.flags & log_flag::ADDRESS != 0
    }

    /// Whether the text was longer than 8 KiB and is cut.
    pub fn is_cut(&self) -> bool {
        self.raw.flags & log_flag::CUT != 0
    }
}
