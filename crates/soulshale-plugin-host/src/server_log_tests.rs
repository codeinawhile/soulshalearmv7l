//! `SERVER_LOG`: its cost without a listener, the bounds of the queue, whose lines a plugin gets.

#![allow(clippy::expect_used, reason = "a test: a failed step fails it")]

use std::sync::atomic::AtomicUsize;

use soulshale_abi::events::{ServerLogEvent, SubscribeSpec, subscribe_flag};
use soulshale_abi::{Ctx, EventHeader, Status, priority};

use super::*;
use crate::api::events::EventsHost as _;
use crate::api::route::tests::plugin_named;
use crate::children::tests::Hosted;
use crate::{RUNNING, Settings};

/// The logger's flag is the process's: one test at a time.
static BUSY: AtomicBool = AtomicBool::new(false);

/// What a listener got.
#[derive(Default)]
struct Heard {
    /// The lines as `seq plugin flags text`, and what each batch left out.
    got: CheckedMutex<(Vec<String>, Vec<u32>)>,
    /// How many lines the handler logs in each call, itself and through another plugin.
    answers: AtomicUsize,
    other: Option<Arc<Plugin>>,
    me: Option<Arc<Plugin>>,
    /// The handler waits while this is set.
    held: AtomicBool,
    calls: AtomicUsize,
}

#[allow(
    clippy::cast_ptr_alignment,
    reason = "the header is the start of a whole record of the kind"
)]
extern "C" fn note(user: *mut std::ffi::c_void, _: Ctx, header: *mut EventHeader) -> Status {
    // SAFETY: the test keeps the listener, and the host lends the record of the kind with its
    // lines and their texts for the call.
    let (heard, dropped, lines) = unsafe {
        let e = &*header.cast::<ServerLogEvent>();
        let line = |l: &ev::LogLine| {
            let texts = [l.plugin, l.text].map(|t| t.to_str().unwrap_or("?").to_owned());
            format!("{} {} {} {}", l.seq, texts[0], l.flags, texts[1])
        };
        let lines: Vec<String> = e.lines.as_slice().iter().map(line).collect();
        (&*user.cast::<Heard>(), e.dropped, lines)
    };
    heard.calls.fetch_add(1, Ordering::SeqCst);
    while heard.held.load(Ordering::SeqCst) {
        std::thread::yield_now();
    }
    for _ in 0..heard.answers.load(Ordering::SeqCst) {
        for plugin in [&heard.me, &heard.other].into_iter().flatten() {
            let _writer = writing(plugin, true);
            push(line(log::Level::Info, &format!("[{}] answer", plugin.id())));
        }
        push(line(log::Level::Warn, "a handler took long"));
    }
    let mut got = heard.got.lock().expect("no panic");
    got.0.extend(lines);
    got.1.push(dropped);
    status::OK
}

fn line(level: log::Level, text: &str) -> Line {
    Line {
        level,
        command: false,
        address: false,
        text: text.to_owned(),
    }
}

struct Test {
    hosted: Hosted,
}

impl Test {
    fn new(name: &str) -> Test {
        while BUSY.swap(true, Ordering::SeqCst) {
            std::thread::yield_now();
        }
        let hosted = Hosted::with(name, Settings::default());
        Test { hosted }
    }

    fn plugin(&self, id: &'static str) -> Arc<Plugin> {
        plugin_named(&self.hosted.host, id, None)
    }

    fn listen(&self, plugin: &Arc<Plugin>, flags: u32, heard: &Heard) -> u64 {
        let spec = SubscribeSpec {
            size: abi::size_of::<SubscribeSpec>(),
            kind: event::SERVER_LOG,
            priority: priority::NORMAL,
            flags,
            run: note,
            drop: None,
            user: std::ptr::from_ref(heard).cast_mut().cast(),
        };
        let added = self.hosted.call(plugin).subscribe(&spec);
        added.map_err(|e| e.code).expect("the handler is added")
    }

    /// The host gives its plugins events from now on.
    fn run(&self) {
        let phase = &self.hosted.host.inner.phase;
        phase.store(RUNNING, Ordering::Release);
    }

    fn queued(&self) -> usize {
        let queue = self.hosted.host.inner.events.log.0.lock();
        queue.batch.entries.len()
    }
}

impl Drop for Test {
    fn drop(&mut self) {
        // No handler runs any more once every plugin's handlers and the last batch are gone.
        let inner = &self.hosted.host.inner;
        for local in 0..8 {
            inner.forget(local);
        }
        BUSY.store(false, Ordering::SeqCst);
    }
}

/// Waits until `done`.
fn until(what: &str, done: impl Fn() -> bool) {
    // The interpreter takes minutes for a full batch.
    let limit = Duration::from_secs(if cfg!(miri) { 600 } else { 20 });
    let start = time::now();
    while !done() {
        assert!(start.elapsed() < limit, "{what}");
        soulshale_platform::thread::sleep(Duration::from_millis(2));
    }
}

fn texts(heard: &Heard) -> Vec<String> {
    heard.got.lock().expect("no panic").0.clone()
}

#[test]
fn nothing_is_kept_while_no_handler_is_armed() {
    // The delivering thread may still be in a handler when the test ends.
    let heard: &'static Heard = Box::leak(Box::default());
    let test = Test::new("log-flag");
    let panel = test.plugin("panel");
    let host = &test.hosted.host.inner;
    assert!(!wanted());
    let handler = test.listen(&panel, subscribe_flag::RESTED, heard);
    assert!(!wanted(), "a handler at rest");
    push(line(log::Level::Error, "unheard"));
    assert_eq!((test.queued(), host.events.log.0.lock().seq), (0, 0));

    let arm = |on| assert!(test.hosted.call(&panel).set_armed(handler, on).is_ok());
    arm(true);
    assert!(wanted());
    push(line(log::Level::Error, "heard"));
    assert_eq!(test.queued(), 1);
    arm(false);
    assert!(!wanted());
    assert_eq!(test.queued(), 0, "what nobody hears any more goes at once");
    arm(true);
    assert!(test.hosted.call(&panel).unsubscribe(handler).is_ok());
    assert!(!wanted());
}

#[test]
fn a_full_queue_counts_lines_and_keeps_room_for_warnings() {
    let heard: &'static Heard = Box::leak(Box::default());
    let test = Test::new("log-bounds");
    let panel = test.plugin("panel");
    test.listen(&panel, 0, heard);
    // Until the host runs its events nothing leaves the queue.
    for n in 0..800 {
        push(line(log::Level::Info, &format!("info {n}")));
    }
    assert_eq!(test.queued(), 750);
    for n in 0..260 {
        push(line(log::Level::Warn, &format!("warning {n}")));
    }
    assert_eq!(test.queued(), 1000);
    test.run();
    until("the first batch", || !texts(heard).is_empty());
    let (lines, dropped) = heard.got.lock().expect("no panic").clone();
    assert_eq!((lines.len(), dropped.as_slice()), (1000, &[50 + 10][..]));
    assert_eq!(lines[749], "750  0 info 749");
    assert_eq!(lines[750], "801  0 warning 0", "a gap in the numbers");

    // By bytes; a handler that takes its time does not hold up who logs.
    heard.held.store(true, Ordering::SeqCst);
    push(line(log::Level::Info, "held"));
    until("the held call", || heard.calls.load(Ordering::SeqCst) == 2);
    let long = "ä".repeat(MAX_TEXT);
    for _ in 0..30 {
        push(line(log::Level::Info, &long));
    }
    assert_eq!(test.queued(), 24);
    for _ in 0..30 {
        push(line(log::Level::Error, &long));
    }
    assert_eq!(test.queued(), 32);
    heard.held.store(false, Ordering::SeqCst);
    until("the last batch", || texts(heard).len() == 1000 + 1 + 32);
    let (lines, dropped) = heard.got.lock().expect("no panic").clone();
    assert_eq!(dropped, [60, 0, 6 + 22]);
    let cut = format!("1062  {} {}", log_flag::CUT, "ä".repeat(MAX_TEXT / 2));
    assert_eq!(lines[1001], cut);
}

#[test]
fn a_plugin_does_not_hear_itself() {
    let test = Test::new("log-own");
    let panel = test.plugin("panel");
    let bridge = test.plugin("bridge");
    let shop = test.plugin("shop");
    let hears: &'static Heard = Box::leak(Box::new(Heard {
        answers: AtomicUsize::new(2),
        me: Some(Arc::clone(&panel)),
        other: Some(Arc::clone(&shop)),
        ..Heard::default()
    }));
    let sees: &'static Heard = Box::leak(Box::default());
    test.listen(&panel, 0, hears);
    test.listen(&bridge, 0, sees);
    let logs = |plugin: &Plugin, prefixed, text: &str| {
        let _writer = writing(plugin, prefixed);
        push(line(log::Level::Info, text));
    };
    std::thread::scope(|threads| {
        // From any thread.
        let own = threads.spawn(|| logs(&panel, true, "[panel] mine"));
        own.join().expect("no panic");
    });
    logs(&shop, true, "[shop] sold");
    logs(&shop, false, "[Named] itself");
    push(Line {
        command: true,
        address: true,
        ..line(log::Level::Info, "[panel] no plugin wrote this")
    });
    test.run();
    until("the answers", || texts(sees).len() >= 10);
    // Another round would come within this time.
    soulshale_platform::thread::sleep(INTERVAL * 3);
    let expected = [
        "2 shop 0 sold",
        "3 shop 0 [Named] itself",
        "4  3 [panel] no plugin wrote this",
    ];
    assert_eq!(
        texts(hears),
        expected,
        "no line of its own or its handler's"
    );
    assert_eq!(hears.calls.load(Ordering::SeqCst), 1);
    let mut all = vec!["1 panel 0 mine".to_owned()];
    all.extend(expected.map(str::to_owned));
    for n in [5, 8] {
        all.push(format!("{n} panel 0 answer"));
        all.push(format!("{} shop 0 answer", n + 1));
        all.push(format!("{}  0 a handler took long", n + 2));
    }
    assert_eq!(texts(sees), all, "another plugin gets them all, once each");
}
