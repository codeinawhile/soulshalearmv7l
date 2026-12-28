//! The console's lines on their way to the plugins (`SERVER_LOG`).
//!
//! The logger asks [`wanted`], one flag, and gives a line to [`push`] only while a handler is
//! armed. The thread that logs puts the line into a bounded queue and goes on; what does not fit is
//! counted. One thread of the host, started by the first subscription, hands what has gathered to
//! the plugins, at most every [`INTERVAL`]. It sleeps while the queue is empty.
//!
//! A plugin gets no line that is its own ([`Line`] knows the writer through [`writing`]) or was
//! logged on the delivering thread while its handler ran ([`hear`]), so a handler that logs does
//! not hear itself.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, Weak};
use std::thread::Thread;

use arc_swap::ArcSwapOption;
use soulshale_abi::events::{self as ev, event, log_flag};
use soulshale_abi::{self as abi, status};
use soulshale_platform::time::{self, Duration};

use crate::api::events::convert::Conv;
use crate::api::{Caller, Error};
use crate::events::bus::{self, record};
use crate::lockcheck::CheckedMutex;
use crate::{Inner, Plugin};

/// The log target of the server's lines about a command somebody issued.
pub const COMMAND_TARGET: &str = "soulshale::issued_command";

/// The least time between two batches.
const INTERVAL: Duration = Duration::from_millis(100);
/// The most lines of the queue, and so of a batch.
const MAX_LINES: usize = 1000;
/// The most bytes of their texts.
const MAX_BYTES: usize = 256 * 1024;
/// The most bytes of one text.
const MAX_TEXT: usize = 8 * 1024;

/// Whether a plugin listens: the only thing the logger looks at otherwise.
static WANTED: AtomicBool = AtomicBool::new(false);
/// The queue of the host whose plugins listen.
static CURRENT: ArcSwapOption<Lines> = ArcSwapOption::const_empty();

thread_local! {
    /// The plugin whose `root.log` runs on this thread.
    static WRITER: Cell<Option<Writer>> = const { Cell::new(None) };
    /// The plugin whose handler gets console lines on this thread.
    static HEARING: Cell<Option<u32>> = const { Cell::new(None) };
    /// What the terminal shows in place of the message this thread logs next ([`show`]).
    static SHOWN: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// `server.show_on_console`: logs `log` as a message of the caller while [`take_shown`] has
/// `text` for the terminal. A logger that does not ask for it writes `log` everywhere, so no
/// reader gets `text` by mistake.
///
/// # Errors
/// `log` has nothing to read in it, or the logger leaves out lines at `INFO`.
pub fn show(caller: &Caller<'_>, text: &str, log: &str) -> crate::api::Result<()> {
    if !readable(log) {
        return Err(Error::invalid("the text for the log is empty"));
    }
    if !log::log_enabled!(target: "soulshale::plugin", log::Level::Info) {
        return Err(Error::new(
            status::UNSUPPORTED,
            "the console leaves out lines at INFO",
        ));
    }
    let id = caller.id();
    // The name is there in any case, also for plugins that name their own messages.
    let _writer = caller.plugin().map(|p| writing(p, true));
    SHOWN.set(Some(format!("[{id}] {text}")));
    log::info!(target: "soulshale::plugin", "[{id}] {log}");
    SHOWN.set(None);
    Ok(())
}

/// The text for the terminal in place of the record the logger got just now, for the logger:
/// everything else that keeps or passes on lines gets the record.
pub fn take_shown() -> Option<String> {
    SHOWN.try_with(RefCell::take).ok().flatten()
}

/// Whether anything of `text` is left to read without its `§` codes.
fn readable(text: &str) -> bool {
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '§' {
            chars.next();
        } else if !c.is_whitespace() && !c.is_control() {
            return true;
        }
    }
    false
}

/// A console line for the plugins.
#[derive(Debug)]
pub struct Line {
    /// Its level.
    pub level: log::Level,
    /// Whether its target is [`COMMAND_TARGET`].
    pub command: bool,
    /// Whether `text` holds an IP address.
    pub address: bool,
    /// The message as the console shows it, without colours.
    pub text: String,
}

/// Whether a plugin listens to the console: ask before a line is prepared for [`push`].
#[inline]
pub fn wanted() -> bool {
    WANTED.load(Ordering::Relaxed)
}

/// Gives a line to the plugins, called by the logger on the thread that logs. Never waits for a
/// plugin.
pub fn push(line: Line) {
    if let Some(lines) = &*CURRENT.load() {
        lines.push(line);
    }
}

/// The writer of the lines logged now.
#[derive(Clone, Copy, Debug)]
struct Writer {
    /// Its ABI id.
    plugin: u32,
    /// The bytes of `[id] ` in front of its message.
    prefix: usize,
}

/// Until dropped, what this thread logs is a message of `plugin`, with `[id] ` in front when
/// `prefixed`.
pub(crate) fn writing(plugin: &Plugin, prefixed: bool) -> Writing {
    let writer = Writer {
        plugin: plugin.abi_id,
        prefix: if prefixed { plugin.id().len() + 3 } else { 0 },
    };
    Writing(WRITER.try_with(|w| w.replace(Some(writer))).ok().flatten())
}

/// Gives the thread back its writer before ([`writing`]).
#[derive(Debug)]
#[must_use = "the lines are the plugin's only while this lives"]
pub(crate) struct Writing(Option<Writer>);

impl Drop for Writing {
    fn drop(&mut self) {
        let _ = WRITER.try_with(|w| w.set(self.0));
    }
}

/// The plugin whose handler of console lines runs on this thread.
pub(crate) fn hearing() -> Option<u32> {
    HEARING.try_with(Cell::get).ok().flatten()
}

/// Until dropped, this thread runs the handler of `plugin` (an ABI id).
pub(crate) fn hear(plugin: Option<u32>) -> Hearing {
    Hearing(HEARING.replace(plugin))
}

/// Gives the thread back the state before ([`hear`]).
#[derive(Debug)]
#[must_use = "the handler counts as running only while this lives"]
pub(crate) struct Hearing(Option<u32>);

impl Drop for Hearing {
    fn drop(&mut self) {
        HEARING.set(self.0);
    }
}

/// The plugins that do not get a line: its writer and the one whose handler ran.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Hidden {
    writer: Option<u32>,
    hearing: Option<u32>,
}

impl Hidden {
    fn from(self, plugin: u32) -> bool {
        self.writer == Some(plugin) || self.hearing == Some(plugin)
    }
}

/// A line in the queue.
#[derive(Debug)]
struct Entry {
    level: u32,
    flags: u32,
    time: i64,
    seq: u64,
    hidden: Hidden,
    text: Box<str>,
}

#[derive(Debug, Default)]
struct Queue {
    batch: Batch,
    /// The bytes of the texts in `batch`.
    bytes: usize,
    /// The number of the last line.
    seq: u64,
    /// The delivering thread, once started.
    thread: Option<Thread>,
}

/// What has gathered since the last delivery.
#[derive(Debug, Default)]
struct Batch {
    entries: Vec<Entry>,
    /// How many lines did not fit, by who would not have got them anyway: as many counts as there
    /// are pairs of plugins, at most.
    dropped: Vec<(Hidden, u32)>,
}

impl Batch {
    fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.dropped.is_empty()
    }
}

/// A host's queue.
#[derive(Debug, Default)]
struct Lines {
    queue: CheckedMutex<Queue>,
    /// The host is gone.
    closed: AtomicBool,
}

impl Lines {
    fn lock(&self) -> crate::lockcheck::CheckedMutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn push(&self, line: Line) {
        let Line {
            level,
            command,
            address,
            mut text,
        } = line;
        let writer = WRITER.try_with(Cell::get).ok().flatten();
        if let Some(prefix) = writer.map(|w| w.prefix).filter(|&p| p != 0)
            && text.get(..prefix).is_some_and(|p| p.ends_with("] "))
        {
            text.drain(..prefix);
        }
        let mut flags = 0;
        for (on, flag) in [
            (command, log_flag::COMMAND),
            (address, log_flag::ADDRESS),
            (text.len() > MAX_TEXT, log_flag::CUT),
        ] {
            if on {
                flags |= flag;
            }
        }
        text.truncate(text.floor_char_boundary(MAX_TEXT));
        let hidden = Hidden {
            writer: writer.map(|w| w.plugin),
            hearing: hearing(),
        };
        // A quarter of the queue is only for warnings and errors.
        let (lines, bytes) = if level <= log::Level::Warn {
            (MAX_LINES, MAX_BYTES)
        } else {
            (MAX_LINES / 4 * 3, MAX_BYTES / 4 * 3)
        };
        let text = text.into_boxed_str();
        let time = i64::try_from(time::wall_millis()).unwrap_or(i64::MAX);

        let mut queue = self.lock();
        let first = queue.batch.is_empty();
        queue.seq += 1;
        let seq = queue.seq;
        if queue.batch.entries.len() < lines && queue.bytes + text.len() <= bytes {
            queue.bytes += text.len();
            queue.batch.entries.push(Entry {
                level: level_of(level),
                flags,
                time,
                seq,
                hidden,
                text,
            });
        } else {
            let dropped = &mut queue.batch.dropped;
            if let Some((_, count)) = dropped.iter_mut().find(|(h, _)| *h == hidden) {
                *count = count.saturating_add(1);
            } else {
                dropped.push((hidden, 1));
            }
        }
        let thread = queue.thread.clone().filter(|_| first);
        drop(queue);
        if let Some(thread) = thread {
            thread.unpark();
        }
    }

    fn take(&self) -> Batch {
        let mut queue = self.lock();
        queue.bytes = 0;
        std::mem::take(&mut queue.batch)
    }

    /// The delivering thread.
    fn serve(&self, host: &Weak<Inner>) {
        let mut last = None;
        while !self.closed.load(Ordering::Acquire) {
            if self.lock().batch.is_empty() {
                // A line since the look has unparked this thread already.
                std::thread::park();
                continue;
            }
            let pause = last.map(|at| INTERVAL.saturating_sub(time::now().duration_since(at)));
            if let Some(pause) = pause.filter(|p| !p.is_zero()) {
                soulshale_platform::thread::sleep(pause);
            }
            let Some(inner) = host.upgrade() else {
                return;
            };
            // The lines of the start wait in the queue until the plugins get events.
            if inner.is_running() {
                inner.tell_log(&self.take());
            }
            last = Some(time::now());
        }
    }
}

fn level_of(level: log::Level) -> u32 {
    match level {
        log::Level::Error => abi::log_level::ERROR,
        log::Level::Warn => abi::log_level::WARN,
        log::Level::Info => abi::log_level::INFO,
        log::Level::Debug => abi::log_level::DEBUG,
        log::Level::Trace => abi::log_level::TRACE,
    }
}

/// The host's end of the queue; it ends the delivering thread when dropped.
#[derive(Debug, Default)]
pub(crate) struct Feed(Arc<Lines>);

impl Feed {
    /// Starts the delivering thread unless it runs.
    pub(crate) fn start(&self, host: &Arc<Inner>) -> crate::api::Result<()> {
        let mut queue = self.0.lock();
        if queue.thread.is_none() {
            let (lines, host) = (Arc::clone(&self.0), Arc::downgrade(host));
            let thread = soulshale_platform::thread::named("Console lines".to_owned())
                .spawn(move || lines.serve(&host))
                .map_err(|e| Error::new(status::ERROR, format!("no thread: {e}")))?;
            queue.thread = Some(thread.thread().clone());
        }
        Ok(())
    }

    /// Whether the logger gives this host its lines from now on: while a handler is armed.
    pub(crate) fn listen(&self, on: bool) {
        let current = CURRENT.load();
        let is_current = current.as_ref().is_some_and(|c| Arc::ptr_eq(c, &self.0));
        if on == is_current {
            return;
        }
        if on {
            CURRENT.store(Some(Arc::clone(&self.0)));
            WANTED.store(true, Ordering::Relaxed);
        } else {
            WANTED.store(false, Ordering::Relaxed);
            CURRENT.store(None);
            drop(self.0.take());
        }
    }
}

impl Drop for Feed {
    fn drop(&mut self) {
        self.listen(false);
        self.0.closed.store(true, Ordering::Release);
        if let Some(thread) = &self.0.lock().thread {
            thread.unpark();
        }
    }
}

impl Inner {
    /// Gives every plugin that listens its lines of `batch` (`SERVER_LOG`), one after the other.
    fn tell_log(&self, batch: &Batch) {
        let kind = event::SERVER_LOG;
        let Some(list) = bus::Slot::of(kind).and_then(|slot| self.events.list(slot)) else {
            return;
        };
        let mut writers: Vec<(u32, Option<Arc<Plugin>>)> = Vec::new();
        for id in batch.entries.iter().filter_map(|e| e.hidden.writer) {
            if !writers.iter().any(|(w, _)| *w == id) {
                writers.push((id, self.plugin(id & 0xffff)));
            }
        }
        let name = |id: Option<u32>| {
            let writer = writers.iter().find(|(w, _)| Some(*w) == id);
            writer.and_then(|(_, p)| p.as_ref()).map_or("", |p| p.id())
        };
        let mut plugins: Vec<u32> = list.iter().map(|s| s.plugin).collect();
        plugins.sort_unstable();
        plugins.dedup();
        for local in plugins {
            let own: Vec<bus::Subscriber> =
                list.iter().filter(|s| s.plugin == local).cloned().collect();
            if !own.iter().any(|s| s.armed.load(Ordering::Relaxed)) {
                continue;
            }
            let id = (u32::from(self.index) << 16) | local;
            let lines: Vec<ev::LogLine> = batch
                .entries
                .iter()
                .filter(|e| !e.hidden.from(id))
                .map(|e| ev::LogLine {
                    size: abi::size_of::<ev::LogLine>(),
                    level: e.level,
                    flags: e.flags,
                    time: e.time,
                    seq: e.seq,
                    plugin: abi::Str::new(name(e.hidden.writer)),
                    text: abi::Str::new(&e.text),
                })
                .collect();
            let missed = batch.dropped.iter().filter(|(h, _)| !h.from(id));
            let dropped = missed.fold(0u32, |sum, (_, n)| sum.saturating_add(*n));
            if lines.is_empty() && dropped == 0 {
                continue;
            }
            let _hearing = hear(Some(id));
            self.fire_list(
                &own,
                kind,
                bus::Scope::Local(None),
                None,
                false,
                &mut |c: &mut bool, _: &mut Conv, h: bus::Handlers<'_>| {
                    record!(
                        h,
                        c,
                        kind,
                        ev::ServerLogEvent {
                            lines: abi::Items::new(&lines),
                            dropped
                        }
                    );
                },
            );
        }
    }
}

#[cfg(test)]
#[path = "server_log_tests.rs"]
mod tests;
