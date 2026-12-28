//! Programs that plugins run commands for (`commands.open_sender`): each has its own name, its own
//! rights, which its plugin answers, and its own output.
//!
//! A line of a program is a [`ProgramLine`], held by everything that works on it: the command's
//! source, what goes on in another world or waits for its turn, and the plugins that hold its
//! answer. The line ends when the last of them lets go. What is for the program goes through a
//! channel to a thread of its own ([`serve`]), so no tick waits for the plugin's `output`, and the
//! order is that in which it was put in, under the lock of the program's [`State`].

use std::collections::{HashSet, VecDeque};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, PoisonError, Weak};

use soulshale_abi::commands::{
    CommandResult, ProgramOutput, ProgramSender, permission, program_flag, program_output,
};
use soulshale_abi::{self as abi, status};
use soulshale_handover::{PollingWait, Wait};
use soulshale_platform::time::{Duration, Instant, now};

use crate::api::{Error, Result};
use crate::lockcheck::{CheckedMutex, CheckedMutexGuard};
use crate::{Inner, Plugin, PluginHost, Shared, permissions};

/// How long a line may go on after `run` returned before its `DONE`.
const WAIT: Duration = Duration::from_secs(5);

/// How long the end of a plugin waits for its running outputs and permission answers.
const CLOSE_WAIT: Duration = Duration::from_secs(5);

/// The most bytes of messages of one line.
const MAX_OUTPUT: usize = 1 << 20;

/// Holds of one plugin on one line at most, as on the answer of a remote console.
const MAX_HOLDS: usize = 16;

/// Open senders of one plugin at most.
const MAX_SENDERS: usize = 256;

/// The most characters of a program's name.
const MAX_NAME: usize = 64;

/// Characters of a line the log shows.
const LOGGED_CHARS: usize = 1024;

/// Set in the ids of programs and of holds on their lines, so that they are never those of a
/// remote console, which the server counts itself.
const PROGRAM_ID: u64 = 1 << 62;

/// The programs of a host.
#[derive(Debug)]
pub(crate) struct Programs {
    ids: AtomicU64,
    list: CheckedMutex<List>,
}

#[derive(Debug, Default)]
struct List {
    open: Vec<Arc<Program>>,
    /// The closed ones whose `CLOSED` was not delivered yet: the end of their plugin waits for
    /// them too.
    closing: Vec<Arc<Program>>,
    /// The plugins that open none until they are enabled again, by their local index.
    stopped: HashSet<u32>,
}

impl Default for Programs {
    fn default() -> Self {
        Programs {
            ids: AtomicU64::new(PROGRAM_ID),
            list: CheckedMutex::new("host.programs", List::default()),
        }
    }
}

/// An open sender.
struct Program {
    id: u64,
    me: Weak<Program>,
    host: Weak<Inner>,
    plugin: Arc<Plugin>,
    name: String,
    level: u8,
    spec: Shared<Functions>,
    events: Sender<Event>,
    state: CheckedMutex<State>,
    /// No call into the plugin begins any more.
    cut: AtomicBool,
    /// `CLOSED` was delivered, or never will be.
    ended: AtomicBool,
}

/// The plugin's functions with their data.
#[derive(Clone, Copy)]
struct Functions {
    permission: Option<abi::commands::ProgramPermissionFn>,
    output: Option<abi::commands::ProgramOutputFn>,
    user: *mut std::ffi::c_void,
}

#[derive(Default)]
struct State {
    closed: bool,
    /// What `CLOSED` waits for: calls of `permission`, and of `run` whose answer is not known yet.
    calls: usize,
    /// How many lines were accepted.
    accepted: u64,
    /// Whether the `DONE` of the newest line was not delivered yet.
    busy: bool,
    /// The lines something still works on, the newest last.
    lines: Vec<LineState>,
}

struct LineState {
    number: u64,
    work: Weak<Work>,
    /// `run` answered `OK`: it gets its `DONE`.
    accepted: bool,
    /// It had its turn.
    started: bool,
    /// Its `DONE` is on its way or went out.
    done: bool,
    size: usize,
    truncated: bool,
    known: bool,
    parsed: bool,
    tally: Option<Tally>,
    holds: Vec<Hold>,
}

/// The successes and the sum of the results of a line so far.
type Tally = Box<dyn Fn() -> (i32, i32) + Send>;

/// A plugin that still writes for the program.
struct Hold {
    id: u64,
    plugin: Box<str>,
    _work: Arc<Work>,
}

/// Work on a line; the line ends with the last one.
struct Work {
    program: Arc<Program>,
    number: u64,
}

impl Drop for Work {
    fn drop(&mut self) {
        self.program.line_ended(self.number);
    }
}

/// A line that runs for a program: whoever works on it keeps one.
#[derive(Clone)]
pub struct ProgramLine(Arc<Work>);

/// What goes to a program's plugin.
enum Event {
    Message {
        program: Arc<Program>,
        line: u64,
        late: bool,
        text: String,
        format: u32,
    },
    Done {
        program: Arc<Program>,
        line: u64,
        flags: u32,
        result: CommandResult,
    },
    /// `run` returned and the line goes on.
    Continues {
        program: Arc<Program>,
        line: u64,
    },
    Closed {
        program: Arc<Program>,
    },
}

/// What a program's plugin says about a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    Allow,
    Deny,
    Undefined,
}

const NO_RESULT: CommandResult = CommandResult {
    known: 0,
    parsed: 0,
    successes: 0,
    result: 0,
};

impl LineState {
    /// Its `DONE`, with what is known now.
    fn finish(&mut self, program: &Arc<Program>, flags: u32) -> Event {
        self.done = true;
        let (successes, result) = self.tally.as_ref().map_or((0, 0), |tally| tally());
        let truncated = if self.truncated {
            program_flag::TRUNCATED
        } else {
            0
        };
        Event::Done {
            program: Arc::clone(program),
            line: self.number,
            flags: flags | truncated,
            result: CommandResult {
                known: u32::from(self.known),
                parsed: u32::from(self.parsed),
                successes,
                result,
            },
        }
    }

    /// The flag of a line that is given up while something works on it.
    fn left(&self) -> u32 {
        if self.started {
            program_flag::UNFINISHED
        } else {
            program_flag::NOT_RUN
        }
    }
}

impl Program {
    fn lock(&self) -> CheckedMutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Puts something in for the thread; under the lock of the state, whose order it keeps.
    fn send(&self, event: Event) {
        // The thread ends only once nobody can send any more.
        let _ = self.events.send(event);
    }

    /// Whether it is a sender of `plugin`.
    fn is_of(&self, plugin: &Plugin) -> bool {
        self.plugin.local == plugin.local
    }

    /// Runs `f` with the plugin's functions; `None` when they are not called any more.
    fn call<R>(&self, f: impl FnOnce(&Functions) -> R) -> Option<R> {
        (!self.cut.load(Ordering::SeqCst)).then_some(())?;
        self.plugin.call_program(|| f(&self.spec))
    }

    /// The plugin's answer for a node, asked under no lock. A closed sender and a failed call
    /// deny.
    fn ask(&self, node: &str) -> Answer {
        {
            let mut state = self.lock();
            if state.closed {
                return Answer::Deny;
            }
            state.calls += 1;
        }
        let answer = self.call(|f| match f.permission {
            // SAFETY: the plugin's function with the data of its spec, which is in use until
            // `CLOSED`, and that waits for this call; the node is valid for the call.
            Some(ask) => unsafe { ask(f.user, abi::Str::new(node)) },
            None => permission::UNDEFINED,
        });
        let mut state = self.lock();
        let closed = state.closed;
        self.leave(&mut state);
        match answer {
            Some(permission::ALLOW) if !closed => Answer::Allow,
            Some(permission::UNDEFINED | permission::UNKNOWN) if !closed => Answer::Undefined,
            _ => Answer::Deny,
        }
    }

    /// A call `CLOSED` waits for ended.
    fn leave(&self, state: &mut State) {
        state.calls -= 1;
        if state.calls == 0
            && state.closed
            && let Some(program) = self.me.upgrade()
        {
            self.send(Event::Closed { program });
        }
    }

    /// A line begins: `NOT_FOUND` for a closed sender, `LIMIT` before the `DONE` of the last one.
    fn begin(self: &Arc<Self>) -> Result<ProgramLine> {
        let mut older = Vec::new();
        let mut state = self.lock();
        if state.closed {
            return Err(closed());
        }
        if state.busy {
            return Err(Error::new(
                status::LIMIT,
                "a line of this sender runs: wait for its DONE",
            ));
        }
        state.busy = true;
        state.calls += 1;
        state.accepted += 1;
        // As the next command of a remote console ends the holds of the last one.
        for line in &mut state.lines {
            older.append(&mut line.holds);
        }
        let number = state.accepted;
        let work = Arc::new(Work {
            program: Arc::clone(self),
            number,
        });
        state.lines.push(LineState {
            number,
            work: Arc::downgrade(&work),
            accepted: false,
            started: false,
            done: false,
            size: 0,
            truncated: false,
            known: false,
            parsed: false,
            tally: None,
            holds: Vec::new(),
        });
        drop(state);
        // The end of a line takes the lock again.
        drop(older);
        Ok(ProgramLine(work))
    }

    /// `run` answers `result`.
    fn answered(self: &Arc<Self>, line: ProgramLine, result: Option<&CommandResult>) {
        let number = line.0.number;
        {
            let mut state = self.lock();
            let closed = state.closed;
            if let Some(result) = result {
                if let Some(line) = state.line(number) {
                    line.accepted = true;
                    line.known = result.known != 0;
                    line.parsed = result.parsed != 0;
                    if closed && !line.done {
                        let left = line.left();
                        let done = line.finish(self, left);
                        self.send(done);
                    }
                }
            } else {
                state.lines.retain(|l| l.number != number);
                state.accepted -= 1;
                state.busy = false;
            }
        }
        drop(line);
        let mut state = self.lock();
        if state.line(number).is_some_and(|l| !l.done) {
            self.send(Event::Continues {
                program: Arc::clone(self),
                line: number,
            });
        }
        self.leave(&mut state);
    }

    /// Nothing works on the line any more.
    fn line_ended(self: &Arc<Self>, number: u64) {
        let mut state = self.lock();
        let Some(at) = state.lines.iter().position(|l| l.number == number) else {
            return;
        };
        let mut line = state.lines.remove(at);
        if line.accepted && !line.done {
            let flags = if line.started {
                0
            } else {
                program_flag::NOT_RUN
            };
            let done = line.finish(self, flags);
            self.send(done);
        }
    }

    /// The line took too long.
    fn overdue(self: &Arc<Self>, number: u64) {
        let mut state = self.lock();
        if let Some(line) = state.line(number).filter(|l| !l.done) {
            let left = line.left();
            let done = line.finish(self, left);
            self.send(done);
        }
    }

    /// The newest line, while something works on it.
    fn running(&self) -> Option<ProgramLine> {
        let state = self.lock();
        let line = state.lines.last()?;
        (!state.closed && line.number == state.accepted)
            .then(|| line.work.upgrade().map(ProgramLine))
            .flatten()
    }

    /// A message of the line `number`; `LIMIT` when it has no room for it any more.
    fn message(self: &Arc<Self>, number: u64, text: String, format: u32) -> Result<()> {
        let mut state = self.lock();
        if state.closed {
            return Err(closed());
        }
        let line = state.line(number).ok_or_else(closed)?;
        line.truncated |= line.size.saturating_add(text.len()) > MAX_OUTPUT;
        if line.truncated {
            return Err(Error::code(status::LIMIT));
        }
        line.size += text.len();
        let late = line.done;
        self.send(Event::Message {
            program: Arc::clone(self),
            line: number,
            late,
            text,
            format,
        });
        Ok(())
    }

    /// Closes it, once; waits for nothing.
    fn close(self: &Arc<Self>) {
        let mut holds = Vec::new();
        {
            let mut state = self.lock();
            if state.closed {
                return;
            }
            state.closed = true;
            for line in &mut state.lines {
                holds.append(&mut line.holds);
                // `answered` does it for a line whose `run` still goes on.
                if line.accepted && !line.done {
                    let left = line.left();
                    let done = line.finish(self, left);
                    self.send(done);
                }
            }
            state.calls += 1;
            self.leave(&mut state);
        }
        drop(holds);
    }

    /// Hands `output` to the plugin, on the thread of the outputs.
    fn deliver(&self, output: &ProgramOutput) {
        self.call(|f| {
            if let Some(take) = f.output {
                // SAFETY: the plugin's function with the data of its spec, in use until `CLOSED`,
                // which is the last call; the record lives for the call.
                unsafe { take(f.user, std::ptr::from_ref(output)) };
            }
        });
    }
}

impl State {
    fn line(&mut self, number: u64) -> Option<&mut LineState> {
        self.lines.iter_mut().find(|l| l.number == number)
    }
}

fn closed() -> Error {
    Error::not_found("no such open sender")
}

/// The thread that hands the programs' plugin what is for them, until nobody can send any more.
fn serve(events: &Receiver<Event>) {
    // The lines that go on after their `run`, the oldest first, and until when.
    let mut waits: VecDeque<(Instant, Arc<Program>, u64)> = VecDeque::new();
    loop {
        let event = match waits.front() {
            None => match events.recv() {
                Ok(event) => event,
                Err(_) => return,
            },
            Some((until, ..)) => {
                let left = until.saturating_duration_since(now());
                let next = if left.is_zero() {
                    Err(RecvTimeoutError::Timeout)
                } else {
                    events.recv_timeout(left)
                };
                match next {
                    Ok(event) => event,
                    Err(RecvTimeoutError::Disconnected) => return,
                    Err(RecvTimeoutError::Timeout) => {
                        if let Some((_, program, line)) = waits.pop_front() {
                            program.overdue(line);
                        }
                        continue;
                    }
                }
            }
        };
        match event {
            Event::Continues { program, line } => waits.push_back((now() + WAIT, program, line)),
            Event::Message {
                program,
                line,
                late,
                text,
                format,
            } => program.deliver(&ProgramOutput {
                size: abi::size_of::<ProgramOutput>(),
                kind: program_output::MESSAGE,
                sender: program.id,
                line,
                flags: if late { program_flag::LATE } else { 0 },
                message: abi::Text {
                    text: abi::Str::new(&text),
                    format,
                },
                result: NO_RESULT,
            }),
            Event::Done {
                program,
                line,
                flags,
                result,
            } => {
                // Before the call: the plugin may run the next line in it.
                program.lock().busy = false;
                program.deliver(&ProgramOutput {
                    size: abi::size_of::<ProgramOutput>(),
                    kind: program_output::DONE,
                    sender: program.id,
                    line,
                    flags,
                    message: abi::Text::plain(""),
                    result,
                });
            }
            Event::Closed { program } => {
                program.deliver(&ProgramOutput {
                    size: abi::size_of::<ProgramOutput>(),
                    kind: program_output::CLOSED,
                    sender: program.id,
                    line: 0,
                    flags: 0,
                    message: abi::Text::plain(""),
                    result: NO_RESULT,
                });
                program.cut.store(true, Ordering::SeqCst);
                program.ended.store(true, Ordering::SeqCst);
                if let Some(inner) = program.host.upgrade() {
                    inner.programs.forget(program.id);
                }
            }
        }
    }
}

/// A line as the log shows it: one line, long ones cut.
fn logged(line: &str) -> String {
    let mut out = String::with_capacity(line.len().min(LOGGED_CHARS));
    for c in line.chars().take(LOGGED_CHARS) {
        if c.is_control() {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    let rest = line.chars().skip(LOGGED_CHARS).count();
    if rest > 0 {
        let _ = write!(out, "... ({rest} more characters)");
    }
    out
}

/// The parts of a plugin's spec, checked.
fn check(spec: &ProgramSender) -> Result<(String, u8, Functions)> {
    if (spec.size as usize) < size_of::<ProgramSender>() {
        return Err(Error::invalid("the sender record is too small"));
    }
    let level = u8::try_from(spec.level)
        .ok()
        .filter(|level| *level <= 4)
        .ok_or_else(|| Error::invalid("a permission level is 0 to 4"))?;
    // SAFETY: the plugin's string is valid for the call.
    let name = unsafe { spec.name.to_str() }.unwrap_or_default();
    if name.trim().is_empty()
        || name.chars().count() > MAX_NAME
        || name.chars().any(|c| c.is_control() || c == '§')
    {
        return Err(Error::invalid(format!(
            "a program's name has 1 to {MAX_NAME} characters, no control characters and no §"
        )));
    }
    let functions = Functions {
        permission: spec.permission,
        output: spec.output,
        user: spec.user,
    };
    Ok((name.to_owned(), level, functions))
}

impl Programs {
    fn lock(&self) -> CheckedMutexGuard<'_, List> {
        self.list.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Opens a sender of `plugin`; its id.
    pub(crate) fn open(
        &self,
        inner: &Arc<Inner>,
        plugin: &Arc<Plugin>,
        spec: &ProgramSender,
    ) -> Result<u64> {
        not_sandboxed(plugin)?;
        let (name, level, functions) = check(spec)?;
        if inner.may_register(plugin) || !inner.is_running() {
            return Err(Error::wrong_phase());
        }
        let mut list = self.lock();
        if list.stopped.contains(&plugin.local) || !plugin.enabled.load(Ordering::Acquire) {
            return Err(Error::wrong_phase());
        }
        if list.open.iter().filter(|p| p.is_of(plugin)).count() >= MAX_SENDERS {
            return Err(Error::new(
                status::LIMIT,
                format!("a plugin has at most {MAX_SENDERS} open senders"),
            ));
        }
        let mut own = list.open.iter().chain(&list.closing);
        let events = if let Some(other) = own.find(|p| p.is_of(plugin)) {
            other.events.clone()
        } else {
            let (events, received) = channel();
            soulshale_platform::thread::named("Program output".to_owned())
                .spawn(move || serve(&received))
                .map_err(|e| Error::new(status::ERROR, format!("no thread: {e}")))?;
            events
        };
        let id = self.new_id();
        list.open.push(Arc::new_cyclic(|me| Program {
            id,
            me: me.clone(),
            host: Arc::downgrade(inner),
            plugin: Arc::clone(plugin),
            name,
            level,
            spec: Shared(functions),
            events,
            state: CheckedMutex::new("host.program", State::default()),
            cut: AtomicBool::new(false),
            ended: AtomicBool::new(false),
        }));
        Ok(id)
    }

    fn new_id(&self) -> u64 {
        self.ids.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Closes a sender of `plugin`.
    pub(crate) fn close(&self, plugin: &Plugin, id: u64) -> Result<()> {
        let program = {
            let mut list = self.lock();
            let at = list.open.iter().position(|p| p.id == id && p.is_of(plugin));
            let program = at.map(|at| list.open.swap_remove(at)).ok_or_else(closed)?;
            list.closing.push(Arc::clone(&program));
            program
        };
        program.close();
        Ok(())
    }

    /// The `CLOSED` of a sender was delivered.
    fn forget(&self, id: u64) {
        let ended = {
            let mut list = self.lock();
            let at = list.closing.iter().position(|p| p.id == id);
            at.map(|at| list.closing.swap_remove(at))
        };
        drop(ended);
    }

    fn find(&self, id: u64) -> Option<Arc<Program>> {
        let list = self.lock();
        list.open.iter().find(|p| p.id == id).cloned()
    }

    /// The program `id` for `plugin`: the one that opened it, another one only while a line runs.
    fn reach(&self, plugin: &Plugin, id: u64) -> Result<Arc<Program>> {
        not_sandboxed(plugin)?;
        self.find(id)
            .filter(|p| p.is_of(plugin) || p.running().is_some())
            .ok_or_else(closed)
    }

    /// A program's name for `plugin`.
    pub(crate) fn name(&self, plugin: &Plugin, id: u64) -> Result<String> {
        self.reach(plugin, id).map(|p| p.name.clone())
    }

    /// Whether a program has `node`, for `plugin`.
    pub(crate) fn has_permission(&self, plugin: &Plugin, id: u64, node: &str) -> Result<bool> {
        self.reach(plugin, id).map(|p| p.has_permission(node))
    }

    /// `plugin` runs `text` for the program `id`, as a line of its own or, when another plugin
    /// opened the sender, as part of the one that runs.
    pub(crate) fn run(&self, plugin: &Plugin, id: u64, text: &str) -> Result<ProgramRun> {
        not_sandboxed(plugin)?;
        let program = self.find(id).ok_or_else(closed)?;
        let own = program.is_of(plugin);
        let line = if own {
            program.begin()?
        } else {
            program.running().ok_or_else(closed)?
        };
        log::info!(
            target: crate::server_log::COMMAND_TARGET,
            "[{}] {} issued server command: /{}",
            plugin.id(),
            program.name,
            logged(text)
        );
        Ok(ProgramRun {
            unanswered: own.then(|| Arc::clone(&program)),
            line,
        })
    }

    /// Ends every sender of a plugin before its `disable`: once this returns, no call into its
    /// functions runs or begins, unless one takes longer than [`CLOSE_WAIT`]. It opens no new
    /// one until [`Self::admit`].
    pub(crate) fn close_all(&self, plugin: &Plugin) {
        let own = {
            let mut list = self.lock();
            list.stopped.insert(plugin.local);
            list.take(plugin)
        };
        if own.is_empty() {
            return;
        }
        for program in &own {
            program.close();
        }
        let until = now() + CLOSE_WAIT;
        let mut wait = PollingWait::new(Wait::Barrier);
        while own.iter().any(|p| !p.ended.load(Ordering::SeqCst)) {
            if now() >= until {
                log::warn!(
                    "Plugin {} still takes the output of a program or answers for its permissions \
                     after {} s: it is disabled without waiting for that",
                    plugin.id(),
                    CLOSE_WAIT.as_secs()
                );
                break;
            }
            wait.serve();
            soulshale_platform::thread::sleep(Duration::from_millis(1));
        }
        for program in &own {
            program.cut.store(true, Ordering::SeqCst);
        }
    }

    /// The plugin may open senders again.
    pub(crate) fn admit(&self, plugin: &Plugin) {
        self.lock().stopped.remove(&plugin.local);
    }

    /// Ends what a plugin has here without a call into it: it crashed, or its start failed.
    pub(crate) fn drop_plugin(&self, plugin: &Plugin) {
        let (own, others) = {
            let mut list = self.lock();
            list.stopped.insert(plugin.local);
            (list.take(plugin), list.open.clone())
        };
        for program in own {
            program.cut.store(true, Ordering::SeqCst);
            program.close();
        }
        for program in others {
            program.release(|hold| *hold.plugin == *plugin.id());
        }
    }
}

impl List {
    /// Takes out the senders of `plugin`, also those that are closing.
    fn take(&mut self, plugin: &Plugin) -> Vec<Arc<Program>> {
        let own = |p: &mut Arc<Program>| p.is_of(plugin);
        let mut taken: Vec<_> = self.open.extract_if(.., own).collect();
        taken.extend(self.closing.extract_if(.., own));
        taken
    }
}

/// Programs are for native plugins: one in a sandbox has nothing to do with them.
fn not_sandboxed(plugin: &Plugin) -> Result<()> {
    if plugin.parent.is_some() || crate::api::runs_sandboxed() {
        return Err(Error::new(
            status::DENIED,
            "a plugin in a sandbox runs no commands for programs",
        ));
    }
    Ok(())
}

/// A call of `run` for a program.
pub(crate) struct ProgramRun {
    line: ProgramLine,
    /// What `DONE` waits for: `None` for a part of a line that runs, and once it is answered.
    unanswered: Option<Arc<Program>>,
}

impl ProgramRun {
    /// The line it runs, or belongs to.
    pub(crate) fn line(&self) -> &ProgramLine {
        &self.line
    }

    /// The call answers `result`; `None` when it failed.
    pub(crate) fn answer(mut self, result: Option<&CommandResult>) {
        self.end(result);
    }

    fn end(&mut self, result: Option<&CommandResult>) {
        if let Some(program) = self.unanswered.take() {
            program.answered(self.line.clone(), result);
        }
    }
}

impl Drop for ProgramRun {
    fn drop(&mut self) {
        self.end(None);
    }
}

impl Program {
    fn operator(&self) -> bool {
        self.level >= 1
    }

    fn has_permission(&self, node: &str) -> bool {
        match self.ask(node) {
            Answer::Allow => true,
            Answer::Deny => false,
            Answer::Undefined => self.host.upgrade().is_some_and(|inner| {
                permissions::default_permission(&inner, node, self.operator())
            }),
        }
    }

    /// Ends the holds `which` picks; whether there was one.
    fn release(&self, which: impl Fn(&Hold) -> bool) -> bool {
        let mut ended = Vec::new();
        for line in &mut self.lock().lines {
            ended.extend(line.holds.extract_if(.., |hold| which(hold)));
        }
        !ended.is_empty()
    }
}

impl ProgramLine {
    /// The sender's id ([`abi::commands::Sender::answer`]).
    pub fn sender(&self) -> u64 {
        self.0.program.id
    }

    /// The program's name.
    pub fn name(&self) -> &str {
        &self.0.program.name
    }

    /// Its permission level.
    pub fn level(&self) -> u8 {
        self.0.program.level
    }

    /// Which line of the program it is.
    pub(crate) fn number(&self) -> u64 {
        self.0.number
    }

    /// Whether the program has a node: its plugin's answer, else the node's default.
    pub fn has_permission(&self, node: &str) -> bool {
        self.0.program.has_permission(node)
    }

    /// The plugin's answer for a node or the default registered for it; `None` when nobody
    /// decides it.
    pub fn permission_answer(&self, node: &str) -> Option<bool> {
        let program = &self.0.program;
        match program.ask(node) {
            Answer::Allow => Some(true),
            Answer::Deny => Some(false),
            Answer::Undefined => {
                let inner = program.host.upgrade()?;
                permissions::registered_default(&inner, node, program.operator())
            }
        }
    }

    /// Whether the plugin gives the program the node itself: a default is not enough.
    pub fn is_granted(&self, node: &str) -> bool {
        self.0.program.ask(node) == Answer::Allow
    }

    /// The line gets its turn; false when the sender is closed: then it does not run.
    pub fn start(&self) -> bool {
        let mut state = self.0.program.lock();
        if state.closed {
            return false;
        }
        if let Some(line) = state.line(self.0.number) {
            line.started = true;
        }
        true
    }

    /// Whether the sender is closed.
    pub(crate) fn is_closed(&self) -> bool {
        self.0.program.lock().closed
    }

    /// Where the line's results are counted, also those that come later; the first one counts.
    pub fn count_with(&self, tally: impl Fn() -> (i32, i32) + Send + 'static) {
        let mut state = self.0.program.lock();
        if let Some(line) = state.line(self.0.number) {
            line.tally.get_or_insert_with(|| Box::new(tally));
        }
    }

    /// What the line's own command turned out to be, once it had its turn.
    pub(crate) fn ran(&self, result: &CommandResult) {
        let mut state = self.0.program.lock();
        if let Some(line) = state.line(self.0.number) {
            line.known = result.known != 0;
            line.parsed = result.parsed != 0;
        }
    }

    /// A message for the program, a text component as JSON; nothing for a closed one.
    pub fn send(&self, json: String) {
        let _ = (self.0.program).message(self.0.number, json, abi::text_format::JSON);
    }
}

impl std::fmt::Debug for ProgramLine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProgramLine")
            .field("name", &self.name())
            .field("number", &self.0.number)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for Program {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Program")
            .field("id", &self.id)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// Whether `id` is one of a program's sender or of a hold on its line, not a remote console's.
pub fn is_program(id: u64) -> bool {
    id & PROGRAM_ID != 0
}

impl PluginHost {
    /// The line `number` of the sender `id`, as the host puts it into the record of a line that
    /// runs for a program ([`crate::api`]); `None` once the sender is closed.
    pub fn program_line(&self, id: u64, number: u128) -> Option<ProgramLine> {
        let program = self.inner.programs.find(id)?;
        let mut state = program.lock();
        let line = state.line(u64::try_from(number).ok()?)?;
        line.work.upgrade().map(ProgramLine)
    }

    /// Hands a program the text a plugin wrote for the answer of the line that runs.
    ///
    /// # Errors
    /// `NOT_FOUND` when no line runs, `LIMIT` when it has no room for more.
    pub fn answer_program(&self, id: u64, text: &str) -> Result<()> {
        let program = self.inner.programs.find(id).ok_or_else(closed)?;
        let line = program.running().ok_or_else(closed)?;
        let text = text.strip_suffix('\n').unwrap_or(text).to_owned();
        program.message(line.0.number, text, abi::text_format::PLAIN)
    }

    /// Lets the `DONE` of the line that runs for a program wait for `plugin`; the hold's id.
    ///
    /// # Errors
    /// `NOT_FOUND` when no line waits for its `DONE`, `LIMIT` for too many holds.
    pub fn hold_program(&self, id: u64, plugin: &str) -> Result<u64> {
        let programs = &self.inner.programs;
        let program = programs.find(id).ok_or_else(closed)?;
        let work = program.running().ok_or_else(closed)?;
        let mut state = program.lock();
        let open = !state.closed;
        let line = state
            .line(work.0.number)
            .filter(|line| open && !line.done)
            .ok_or_else(closed)?;
        if line.holds.iter().filter(|h| *h.plugin == *plugin).count() >= MAX_HOLDS {
            return Err(Error::code(status::LIMIT));
        }
        let id = programs.new_id();
        line.holds.push(Hold {
            id,
            plugin: plugin.into(),
            _work: Arc::clone(&work.0),
        });
        Ok(id)
    }

    /// Ends a hold of `plugin`; false when it ended already.
    pub fn release_program(&self, hold: u64, plugin: &str) -> bool {
        let programs = self.inner.programs.lock().open.clone();
        programs
            .iter()
            .any(|p| p.release(|h| h.id == hold && *h.plugin == *plugin))
    }
}

#[cfg(test)]
#[path = "programs_tests.rs"]
mod tests;
