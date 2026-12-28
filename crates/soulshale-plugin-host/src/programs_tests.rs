//! Programs without a server: which calls a plugin gets, in which order, and what they decide.

#![allow(clippy::expect_used, reason = "a test: a failed step fails it")]

use std::ffi::c_void;

use soulshale_abi::commands::{self as cmd, sender};
use soulshale_abi::{Str, status};

use super::*;
use crate::RUNNING;
use crate::api::route::tests::plugin_named;
use crate::children::tests::Hosted;

/// How long a test waits for the thread of the outputs.
const LONG: Duration = Duration::from_secs(60);

/// What one output was: its kind, line, flags and text or successes.
type Got = (u32, u64, u32, String);

type Asked = Box<dyn Fn(&str) -> u32 + Send + Sync>;
type Taken = Box<dyn Fn(u32) + Send + Sync>;

/// A plugin's side of a program.
struct Recorder {
    got: CheckedMutex<Vec<Got>>,
    permission: Asked,
    output: Taken,
}

impl Recorder {
    fn new() -> Recorder {
        Recorder {
            got: CheckedMutex::new("test.outputs", Vec::new()),
            permission: Box::new(|_| permission::UNDEFINED),
            output: Box::new(|_| {}),
        }
    }

    fn answering(answer: impl Fn(&str) -> u32 + Send + Sync + 'static) -> Recorder {
        Recorder {
            permission: Box::new(answer),
            ..Recorder::new()
        }
    }

    fn got(&self) -> Vec<Got> {
        self.got.lock().expect("the outputs").clone()
    }

    fn kinds(&self) -> Vec<u32> {
        self.got().iter().map(|g| g.0).collect()
    }

    /// Waits until there are `count` outputs.
    fn wait(&self, count: usize) -> Vec<Got> {
        until(|| self.got().len() >= count);
        self.got()
    }
}

fn until(done: impl Fn() -> bool) {
    let end = now() + LONG;
    while !done() {
        assert!(now() < end, "it took too long");
        soulshale_platform::thread::sleep(Duration::from_millis(1));
    }
}

/// Gives an output that must not come the time to come.
fn settle() {
    soulshale_platform::thread::sleep(Duration::from_millis(50));
}

unsafe extern "C" fn ask(user: *mut c_void, node: Str) -> u32 {
    assert!(crate::lockcheck::held().is_empty(), "under a lock");
    // SAFETY: `user` is the test's recorder, which is never freed; the node is valid.
    let (recorder, node) = unsafe { (&*user.cast::<Recorder>(), node.to_str()) };
    (recorder.permission)(node.expect("a node"))
}

unsafe extern "C" fn take_output(user: *mut c_void, output: *const ProgramOutput) {
    assert!(crate::lockcheck::held().is_empty(), "under a lock");
    // SAFETY: as in `ask`; the record is valid for the call.
    let (recorder, output) = unsafe { (&*user.cast::<Recorder>(), &*output) };
    (recorder.output)(output.kind);
    let text = if output.kind == program_output::DONE {
        output.result.successes.to_string()
    } else {
        // SAFETY: the text is valid for the call.
        unsafe { output.message.text.to_str() }
            .expect("a text")
            .to_owned()
    };
    let mut got = recorder.got.lock().expect("the outputs");
    got.push((output.kind, output.line, output.flags, text));
}

fn host() -> PluginHost {
    let host = PluginHost::empty();
    running(&host);
    host
}

fn running(host: &PluginHost) {
    host.inner.phase.store(RUNNING, Ordering::Release);
}

fn spec(recorder: &'static Recorder, name: &'static str, level: u32) -> ProgramSender {
    ProgramSender {
        size: abi::size_of::<ProgramSender>(),
        level,
        name: Str::new(name),
        permission: Some(ask),
        output: Some(take_output),
        user: std::ptr::from_ref(recorder).cast_mut().cast(),
    }
}

/// Opens a program of `plugin`.
fn open(
    host: &PluginHost,
    plugin: &Arc<Plugin>,
    level: u32,
    recorder: Recorder,
) -> (u64, &'static Recorder) {
    let recorder: &'static Recorder = Box::leak(Box::new(recorder));
    let spec = spec(recorder, "Agent", level);
    let id = host.inner.programs.open(&host.inner, plugin, &spec);
    (id.expect("it opens"), recorder)
}

fn run(host: &PluginHost, plugin: &Plugin, id: u64) -> std::result::Result<ProgramRun, i32> {
    let programs = &host.inner.programs;
    programs.run(plugin, id, "a line").map_err(|e| e.code)
}

fn ran(successes: i32) -> CommandResult {
    CommandResult {
        known: 1,
        parsed: 1,
        successes,
        result: successes,
    }
}

const DONE: u32 = program_output::DONE;
const CLOSED: u32 = program_output::CLOSED;
const MESSAGE: u32 = program_output::MESSAGE;

fn done(line: u64, flags: u32, successes: &str) -> Got {
    (DONE, line, flags, successes.to_owned())
}

fn last() -> Got {
    (CLOSED, 0, 0, String::new())
}

#[test]
fn each_accepted_line_has_one_done_and_the_next_waits_for_it() {
    let host = host();
    let plugin = plugin_named(&host, "panel", None);
    let (id, got) = open(&host, &plugin, 0, Recorder::new());

    // Not parsed: the line had its turn.
    let first = run(&host, &plugin, id).expect("it runs");
    assert_eq!(run(&host, &plugin, id).err(), Some(status::LIMIT));
    assert!(first.line().start());
    first.line().send("{\"text\":\"no\"}".to_owned());
    first.answer(Some(&NO_RESULT));
    assert_eq!(
        got.wait(2),
        [
            (MESSAGE, 1, 0, "{\"text\":\"no\"}".to_owned()),
            done(1, 0, "0")
        ]
    );
    // One that failed is no line: no `DONE`, and its number is free.
    let failed = run(&host, &plugin, id).expect("it runs");
    failed.answer(None);
    drop(run(&host, &plugin, id).expect("the failed one is over"));

    let second = run(&host, &plugin, id).expect("it runs");
    assert!(second.line().start());
    second.line().count_with(|| (2, 7));
    second.answer(Some(&ran(1)));
    assert_eq!(got.wait(3)[2], done(2, 0, "2"), "with what came later");
    assert_eq!(got.got().len(), 3);
}

#[test]
fn done_waits_for_holds_and_other_worlds() {
    let host = host();
    let plugin = plugin_named(&host, "panel", None);
    let (id, got) = open(&host, &plugin, 0, Recorder::new());
    let line = run(&host, &plugin, id).expect("it runs");
    assert!(line.line().start());
    let elsewhere = line.line().clone();
    let hold = host.hold_program(id, "shop").expect("a hold");
    line.answer(Some(&ran(1)));
    host.answer_program(id, "soon\n").expect("a message");
    drop(elsewhere);
    assert_eq!(got.wait(1), [(MESSAGE, 1, 0, "soon".to_owned())]);
    settle();
    assert_eq!(got.got().len(), 1, "the hold");
    assert_eq!(run(&host, &plugin, id).err(), Some(status::LIMIT));
    assert!(!host.release_program(hold, "other"), "not its hold");
    assert!(host.release_program(hold, "shop"));
    assert_eq!(got.wait(2)[1], done(1, 0, "0"));
    assert!(!host.release_program(hold, "shop"), "released");
    let gone = host.answer_program(id, "late").expect_err("no line runs");
    assert_eq!(gone.code, status::NOT_FOUND);
    assert!(host.hold_program(id, "shop").is_err());
}

#[test]
fn a_line_past_five_seconds_is_done_unfinished_and_its_messages_are_late() {
    let host = host();
    let plugin = plugin_named(&host, "panel", None);
    let (id, got) = open(&host, &plugin, 0, Recorder::new());
    let line = run(&host, &plugin, id).expect("it runs");
    assert!(line.line().start());
    let elsewhere = line.line().clone();
    let begun = now();
    line.answer(Some(&ran(1)));
    assert_eq!(
        got.wait(1),
        [done(1, program_flag::UNFINISHED, "0")],
        "after the wait"
    );
    assert!(now() - begun >= WAIT);
    host.answer_program(id, "late").expect("still its line");
    assert_eq!(
        host.hold_program(id, "shop").err().map(|e| e.code),
        Some(status::NOT_FOUND),
        "nothing waits any more"
    );
    assert_eq!(
        got.wait(2)[1],
        (MESSAGE, 1, program_flag::LATE, "late".to_owned())
    );
    let next = run(&host, &plugin, id).expect("the next runs beside it");
    assert!(next.line().start());
    elsewhere.send("{}".to_owned());
    next.answer(Some(&ran(1)));
    drop(elsewhere);
    let got = got.wait(4);
    assert_eq!(got[2], (MESSAGE, 1, program_flag::LATE, "{}".to_owned()));
    assert_eq!(got[3], done(2, 0, "0"));
    settle();
    assert_eq!(got.len(), 4);
}

#[test]
fn more_than_a_mebibyte_is_cut() {
    let host = host();
    let plugin = plugin_named(&host, "panel", None);
    let (id, got) = open(&host, &plugin, 0, Recorder::new());
    let line = run(&host, &plugin, id).expect("it runs");
    let half = "x".repeat(MAX_OUTPUT / 2 + 1);
    host.answer_program(id, &half).expect("there is room");
    let full = host.answer_program(id, &half).expect_err("no room");
    assert_eq!(full.code, status::LIMIT);
    assert!(line.line().start());
    line.answer(Some(&ran(1)));
    let got = got.wait(2);
    assert_eq!(got[1], done(1, program_flag::TRUNCATED, "0"));
}

#[test]
fn closing_ends_waiting_and_running_lines_and_closed_is_last() {
    for (started, flag) in [
        (false, program_flag::NOT_RUN),
        (true, program_flag::UNFINISHED),
    ] {
        let host = host();
        let plugin = plugin_named(&host, "panel", None);
        let programs = &host.inner.programs;
        let (id, got) = open(
            &host,
            &plugin,
            1,
            Recorder::answering(|_| permission::ALLOW),
        );
        let line = run(&host, &plugin, id).expect("it runs");
        let waits = line.line().clone();
        if started {
            assert!(waits.start());
            assert!(waits.has_permission("a"));
            host.hold_program(id, "panel").expect("a hold");
        }
        line.answer(Some(&ran(1)));
        programs.close(&plugin, id).expect("it closes");
        assert_eq!(got.wait(2), [done(1, flag, "0"), last()]);
        assert!(!waits.start(), "it does not run any more");
        waits.send("{}".to_owned());
        assert!(!waits.has_permission("a") && !waits.is_granted("a"));
        assert_eq!(waits.permission_answer("a"), Some(false));
        drop(waits);
        let again = programs.close(&plugin, id).expect_err("closed");
        assert_eq!(again.code, status::NOT_FOUND);
        assert_eq!(run(&host, &plugin, id).err(), Some(status::NOT_FOUND));
        settle();
        assert_eq!(got.kinds(), [DONE, CLOSED]);
    }
}

/// `CLOSED` waits for the answer of a running `run`, so an accepted line has its `DONE` before.
#[test]
fn closing_inside_run_keeps_the_order() {
    let host = host();
    let plugin = plugin_named(&host, "panel", None);
    let (id, got) = open(&host, &plugin, 0, Recorder::new());
    let line = run(&host, &plugin, id).expect("it runs");
    assert!(line.line().start());
    host.inner.programs.close(&plugin, id).expect("it closes");
    settle();
    assert_eq!(got.got(), [], "`run` has no answer yet");
    line.answer(Some(&ran(1)));
    assert_eq!(
        got.wait(2),
        [done(1, program_flag::UNFINISHED, "0"), last()]
    );

    let (id, got) = open(&host, &plugin, 0, Recorder::new());
    let line = run(&host, &plugin, id).expect("it runs");
    host.inner.programs.close(&plugin, id).expect("it closes");
    line.answer(None);
    assert_eq!(got.wait(1), [last()], "no line, no `DONE`");
}

#[test]
fn a_running_permission_call_denies_and_closed_waits_for_it() {
    let (host, id) = (Arc::new(host()), Arc::new(AtomicU64::new(0)));
    let plugin = plugin_named(&host, "panel", None);
    let recorder = {
        let (host, id) = (Arc::clone(&host), Arc::clone(&id));
        Recorder::answering(move |_| {
            let programs = &host.inner.programs;
            let plugin = host.inner.plugin(0).expect("the plugin");
            programs
                .close(&plugin, id.load(Ordering::SeqCst))
                .expect("it closes");
            settle();
            permission::ALLOW
        })
    };
    let (sender, got) = open(&host, &plugin, 4, recorder);
    id.store(sender, Ordering::SeqCst);
    let line = run(&host, &plugin, sender).expect("it runs");
    assert!(!line.line().has_permission("a.node"));
    assert_eq!(got.got(), []);
    line.answer(Some(&ran(0)));
    assert_eq!(got.wait(2).last(), Some(&last()));
}

#[test]
fn only_allow_and_undefined_give_a_node() {
    let host = host();
    let plugin = plugin_named(&host, "panel", None);
    let answers = || {
        Recorder::answering(|node| match node {
            "a.allow" => permission::ALLOW,
            "a.deny" => permission::DENY,
            "a.broken" => 99,
            "a.by_default" => permission::ALLOW_BY_DEFAULT,
            "a.cannot_tell" => permission::UNKNOWN,
            _ => permission::UNDEFINED,
        })
    };
    for (node, default) in [
        ("a.true", cmd::permission_default::TRUE),
        ("a.op", cmd::permission_default::OP),
        ("a.not_op", cmd::permission_default::NOT_OP),
    ] {
        let registered = host.inner.register_permission(&plugin, node, default);
        registered.expect("a node");
    }
    for level in [0, 1, 4] {
        let operator = level >= 1;
        let (id, _) = open(&host, &plugin, level, answers());
        for (node, has, answer, granted) in [
            ("a.allow", true, Some(true), true),
            ("a.deny", false, Some(false), false),
            ("a.broken", false, Some(false), false),
            ("a.by_default", false, Some(false), false),
            ("a.true", true, Some(true), false),
            ("a.op", operator, Some(operator), false),
            ("a.not_op", !operator, Some(!operator), false),
            ("a.unknown", operator, None, false),
            ("a.cannot_tell", operator, None, false),
        ] {
            let line = run(&host, &plugin, id).expect("it runs");
            let got = (
                line.line().has_permission(node),
                line.line().permission_answer(node),
                line.line().is_granted(node),
            );
            assert_eq!(got, (has, answer, granted), "{node} at level {level}");
            let asked = host.inner.programs.has_permission(&plugin, id, node);
            assert_eq!(asked.ok(), Some(has), "{node}");
        }
    }
}

#[test]
fn another_plugin_uses_the_sender_only_while_its_line_runs() {
    let host = host();
    let plugin = plugin_named(&host, "panel", None);
    let shop = plugin_named(&host, "shop", None);
    let programs = &host.inner.programs;
    let (id, got) = open(
        &host,
        &plugin,
        0,
        Recorder::answering(|_| permission::ALLOW),
    );
    let asks = || {
        (
            programs.name(&shop, id).map_err(|e| e.code),
            programs.has_permission(&shop, id, "a").map_err(|e| e.code),
            run(&host, &shop, id).map(|run| run.answer(Some(&ran(1)))),
        )
    };
    let gone = status::NOT_FOUND;
    assert_eq!(asks(), (Err(gone), Err(gone), Err(gone)));
    assert_eq!(programs.name(&plugin, id).ok().as_deref(), Some("Agent"));
    let line = run(&host, &plugin, id).expect("it runs");
    assert!(line.line().start());
    assert_eq!(asks(), (Ok("Agent".to_owned()), Ok(true), Ok(())));
    assert!(programs.close(&shop, id).is_err(), "not its sender");
    line.answer(Some(&ran(1)));
    assert_eq!(got.wait(1), [done(1, 0, "0")], "one for all of it");
    settle();
    assert_eq!(got.got().len(), 1);
    assert_eq!(asks(), (Err(gone), Err(gone), Err(gone)));
}

#[test]
fn a_plugin_in_a_sandbox_has_no_programs() {
    let hosted = Hosted::with("programs", crate::Settings::default());
    running(&hosted.host);
    let host = &hosted.host;
    let programs = &host.inner.programs;
    let child = hosted.child("child");
    let layer = host.inner.plugin(0).expect("the layer");
    let recorder: &'static Recorder = Box::leak(Box::new(Recorder::new()));
    let spec = spec(recorder, "Agent", 0);
    let code = |result: Result<u64>| result.err().map(|e| e.code);
    let denied = Some(status::DENIED);
    assert_eq!(code(programs.open(&host.inner, &child, &spec)), denied);
    let (id, _) = open(host, &layer, 0, Recorder::new());
    let _line = run(host, &layer, id).expect("it runs");
    assert_eq!(run(host, &child, id).err(), denied);
    assert_eq!(programs.name(&child, id).err().map(|e| e.code), denied);
    let within = crate::api::run_sandboxed(true, || run(host, &layer, id).err());
    assert_eq!(within, denied);

    let mut command = command("child:x");
    command.flags = cmd::command_flag::PROGRAMS;
    let refused = host.inner.commands.register(&host.inner, &child, &command);
    assert_eq!(refused.err().map(|e| e.code), denied);
}

#[test]
fn a_spec_is_checked_and_opens_only_while_the_plugin_runs() {
    let host = PluginHost::empty();
    let plugin = plugin_named(&host, "panel", None);
    let recorder: &'static Recorder = Box::leak(Box::new(Recorder::new()));
    let programs = &host.inner.programs;
    let open = |spec: &ProgramSender| {
        let opened = programs.open(&host.inner, &plugin, spec);
        opened.map_err(|e| e.code)
    };
    let good = spec(recorder, "Agent", 4);
    assert_eq!(open(&good), Err(status::WRONG_PHASE), "before `enable`");
    running(&host);
    let long: &'static str = Box::leak("n".repeat(65).into_boxed_str());
    for bad in [
        spec(recorder, "Agent", 5),
        spec(recorder, "", 0),
        spec(recorder, " ", 0),
        spec(recorder, "a\nb", 0),
        spec(recorder, "§cA", 0),
        spec(recorder, long, 0),
        ProgramSender { size: 8, ..good },
    ] {
        assert_eq!(open(&bad), Err(status::INVALID_ARGUMENT), "{bad:?}");
    }
    let ids: HashSet<u64> = (0..MAX_SENDERS)
        .map(|_| open(&good).expect("it opens"))
        .collect();
    assert_eq!(ids.len(), MAX_SENDERS);
    assert!(ids.iter().all(|id| is_program(*id)));
    assert_eq!(open(&good), Err(status::LIMIT));
    let first = ids.iter().next().copied().expect("one");
    programs.close(&plugin, first).expect("it closes");
    let another = open(&good).expect("there is room again");
    assert!(!ids.contains(&another));

    if cfg!(miri) {
        // The interpreter cannot deliver them all within `CLOSE_WAIT`: most go before.
        let early = MAX_SENDERS - 16;
        for id in ids.iter().filter(|id| **id != first).take(early) {
            programs.close(&plugin, *id).expect("it closes");
        }
        recorder.wait(early + 1);
    }
    programs.close_all(&plugin);
    assert_eq!(recorder.got().len(), MAX_SENDERS + 1, "each its `CLOSED`");
    assert_eq!(open(&good), Err(status::WRONG_PHASE), "while it stops");
    programs.admit(&plugin);
    assert!(open(&good).is_ok(), "enabled again");
}

/// `disable` comes after this returns: whatever runs then calls nothing any more.
#[test]
fn the_end_of_a_plugin_waits_for_its_outputs() {
    let host = host();
    let plugin = plugin_named(&host, "panel", None);
    let slow = Recorder {
        output: Box::new(|kind| {
            if kind == MESSAGE {
                settle();
            }
        }),
        ..Recorder::answering(|_| permission::ALLOW)
    };
    let (id, got) = open(&host, &plugin, 0, slow);
    let line = run(&host, &plugin, id).expect("it runs");
    let left = line.line().clone();
    assert!(left.start());
    left.send("{}".to_owned());
    line.answer(Some(&ran(1)));
    host.inner.programs.close_all(&plugin);
    let ended = [MESSAGE, DONE, CLOSED];
    assert_eq!(got.kinds(), ended, "all of it before `disable`");
    left.send("{}".to_owned());
    assert!(!left.has_permission("a"));
    drop(left);
    settle();
    assert_eq!(got.kinds(), ended);
}

/// Also for one the plugin closed itself right before: its `CLOSED` may still be on its way.
#[test]
fn the_end_of_a_plugin_waits_for_what_it_closed_itself() {
    let host = host();
    let plugin = plugin_named(&host, "panel", None);
    let programs = &host.inner.programs;
    let slow = || Recorder {
        output: Box::new(|_| settle()),
        ..Recorder::new()
    };
    let (id, got) = open(&host, &plugin, 0, slow());
    programs.close(&plugin, id).expect("it closes");
    programs.close_all(&plugin);
    assert_eq!(got.kinds(), [CLOSED], "before `disable`");

    // One that crashed gets no call, also not the one that was on its way.
    programs.admit(&plugin);
    let free = Arc::new(AtomicBool::new(false));
    let waits = Arc::clone(&free);
    let held_up = Recorder {
        output: Box::new(move |_| until(|| waits.load(Ordering::SeqCst))),
        ..Recorder::new()
    };
    let (first, before) = open(&host, &plugin, 0, held_up);
    let (second, got) = open(&host, &plugin, 0, Recorder::new());
    programs.close(&plugin, first).expect("it closes");
    programs.close(&plugin, second).expect("it closes");
    // The thread is in the first one's call.
    until(|| !crate::crash::threads_in(plugin.tag).is_empty());
    programs.drop_plugin(&plugin);
    free.store(true, Ordering::SeqCst);
    assert_eq!(before.wait(1), [last()]);
    settle();
    assert_eq!(got.got(), []);
    assert!(programs.lock().closing.is_empty());
}

#[test]
fn a_crashed_plugin_gets_no_call() {
    let host = host();
    let plugin = plugin_named(&host, "panel", None);
    let other = plugin_named(&host, "other", None);
    let (id, got) = open(
        &host,
        &plugin,
        0,
        Recorder::answering(|_| permission::ALLOW),
    );
    let (held, theirs) = open(&host, &other, 0, Recorder::new());
    let line = run(&host, &plugin, id).expect("it runs");
    let foreign = run(&host, &other, held).expect("it runs");
    assert!(line.line().start() && foreign.line().start());
    host.hold_program(held, "panel").expect("a hold");
    foreign.answer(Some(&ran(1)));
    host.inner.programs.drop_plugin(&plugin);
    assert_eq!(theirs.wait(1), [done(1, 0, "0")], "its hold ended");
    assert!(!line.line().has_permission("a"));
    line.answer(Some(&ran(1)));
    settle();
    assert_eq!(got.got(), []);
}

unsafe extern "C" fn execute(
    _user: *mut c_void,
    _ctx: abi::Ctx,
    _call: *const cmd::CommandInvocation,
    result: *mut i32,
) -> abi::Status {
    // SAFETY: the host passes a valid output.
    unsafe { *result = 5 };
    status::OK
}

/// The command `/<name>`, which answers 5.
fn command(name: &'static str) -> cmd::CommandSpec {
    let nodes: &'static [cmd::CommandNode] = Box::leak(Box::new([cmd::CommandNode {
        parent: cmd::node_index::ROOT,
        kind: cmd::node::LITERAL,
        name: Str::new(name),
        permission: Str::EMPTY,
        level: 0,
        arg_type: 0,
        has_min: 0,
        has_max: 0,
        min: 0.0,
        max: 0.0,
        executes: 1,
        suggests: 0,
    }]));
    cmd::CommandSpec {
        size: abi::size_of::<cmd::CommandSpec>(),
        nodes: abi::Items::new(nodes),
        execute,
        suggest: None,
        user: std::ptr::null_mut(),
        flags: 0,
        registries: abi::Items::EMPTY,
    }
}

/// The line of a function was parsed for nobody: the command itself refuses a program.
#[test]
fn only_a_command_for_programs_runs_for_one() {
    let host = host();
    let plugin = plugin_named(&host, "shop", None);
    let commands = &host.inner.commands;
    let mut open = command("open");
    open.flags = cmd::command_flag::PROGRAMS;
    for spec in [&command("closed"), &open] {
        commands
            .register(&host.inner, &plugin, spec)
            .expect("a command");
    }
    let unknown = cmd::CommandSpec { flags: 4, ..open };
    let refused = commands.register(&host.inner, &plugin, &unknown);
    assert_eq!(
        refused.err().map(|e| e.code),
        Some(status::INVALID_ARGUMENT)
    );
    let trees = host.command_trees();
    let run = |name: &str, kind: u32| {
        let tree = trees.iter().find(|t| t.root.name == name).expect(name);
        assert_eq!(tree.programs, name == "open");
        let sender = crate::Sender {
            kind,
            player: None,
            world: None,
            pos: [0.0; 3],
            answer: 0,
            typed: false,
        };
        let command = tree.root.executes.expect("it runs");
        host.execute_command(command, &sender, name, &[], None)
    };
    assert_eq!(run("closed", sender::CONSOLE), Some(5));
    assert_eq!(run("closed", sender::PROGRAM), None);
    assert_eq!(run("open", sender::PROGRAM), Some(5));
}

#[test]
fn the_log_shows_a_line_as_one() {
    assert_eq!(logged("say hi"), "say hi");
    assert_eq!(logged("say a\n[FAKE] b\u{1b}"), "say a\\n[FAKE] b\\u{1b}");
    let long = logged(&"x".repeat(LOGGED_CHARS + 3));
    assert!(long.ends_with("... (3 more characters)"), "{long}");
}
