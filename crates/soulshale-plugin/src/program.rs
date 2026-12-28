//! Programs the plugin runs commands for: an agent, a web panel, a chat bridge. Each has its own
//! name, its own rights and its own output, and is never the console.

use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Mutex, PoisonError};

use soulshale_abi::commands::{self as cmd, CommandResult, program_flag, program_output};
use soulshale_abi::{self as abi, text_format};

use crate::command::Sender;
use crate::entry::Handover;
use crate::error::Result;
use crate::event::{DifficultyEvent, GameRuleEvent};
use crate::raw;
use crate::slots::Permission;
use crate::text::{Text, str};

type Answers = dyn Fn(&str) -> Permission + Send + Sync;
type Takes = dyn FnMut(ProgramOutput) + Send;

/// A program that is not open yet: [`NewProgram::open`].
///
/// ```no_run
/// # use soulshale_plugin::{NewProgram, ProgramOutput, prelude::*, slots::Permission};
/// # fn f(ctx: &Ctx<'_>, world: WorldHandle) -> Result<()> {
/// let panel = NewProgram::new("Panel")
///     .permission(|node| match node {
///         "minecraft.command.list" => Permission::Allow,
///         _ => Permission::Deny,
///     })
///     .output(|output| {
///         if let ProgramOutput::Done { line, result, .. } = output {
///             println!("line {line}: {} successes", result.successes);
///         }
///     })
///     .open()?;
/// ctx.world(world).run_command(panel.sender(), "list")?;
/// # Ok(()) }
/// ```
pub struct NewProgram {
    name: String,
    level: u8,
    user: User,
}

/// What the host's calls get.
struct User {
    permission: Box<Answers>,
    output: Mutex<Box<Takes>>,
}

impl std::fmt::Debug for NewProgram {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewProgram")
            .field("name", &self.name)
            .field("level", &self.level)
            .finish_non_exhaustive()
    }
}

impl NewProgram {
    /// A program with this name (1 to 64 characters, no control characters and no `§`), at level
    /// 0, without a permission of its own and without an output.
    #[must_use]
    pub fn new(name: impl Into<String>) -> NewProgram {
        NewProgram {
            name: name.into(),
            level: 0,
            user: User {
                permission: Box::new(|_| Permission::Undefined),
                output: Mutex::new(Box::new(drop)),
            },
        }
    }

    /// The permission level (0 to 4) for what [`NewProgram::permission`] leaves undecided. From 1
    /// on the program counts as an operator for the defaults of permission nodes.
    #[must_use]
    pub fn level(mut self, level: u8) -> NewProgram {
        self.level = level;
        self
    }

    /// Answers for the program's permission nodes. Called on any thread, also inside the
    /// plugin's own [`run_command`](crate::WorldMut::run_command) and beside its other callbacks: a
    /// lock the caller of `run_command` holds is a deadlock here. A panic denies.
    #[must_use]
    pub fn permission(
        mut self,
        answer: impl Fn(&str) -> Permission + Send + Sync + 'static,
    ) -> NewProgram {
        self.user.permission = Box::new(answer);
        self
    }

    /// Takes the program's messages and how its lines ended, in order, on a thread of the
    /// server that is no world's.
    #[must_use]
    pub fn output(mut self, take: impl FnMut(ProgramOutput) + Send + 'static) -> NewProgram {
        self.user.output = Mutex::new(Box::new(take));
        self
    }

    /// Opens its sender: from `enable` on, from any thread.
    ///
    /// # Errors
    /// [`InvalidArgument`](crate::ErrorCode::InvalidArgument) for the name or the level,
    /// [`Limit`](crate::ErrorCode::Limit) for more than 256 open programs of the plugin,
    /// [`WrongPhase`](crate::ErrorCode::WrongPhase) before `enable` and from `disable` on,
    /// [`Unsupported`](crate::ErrorCode::Unsupported) on a server before commands 1.16.
    pub fn open(self) -> Result<OpenProgram> {
        let user = Handover::new(self.user);
        let spec = cmd::ProgramSender {
            size: abi::size_of::<cmd::ProgramSender>(),
            level: u32::from(self.level),
            name: abi::Str::new(&self.name),
            permission: Some(answer),
            output: Some(take),
            user: user.user(),
        };
        // SAFETY: the functions match `user`, which `take` frees at `CLOSED`, the last call.
        let opened = unsafe { raw::commands::open_sender(&spec) };
        let id = user.settle(opened)?;
        Ok(OpenProgram(Program(id)))
    }
}

unsafe extern "C" fn answer(user: *mut c_void, node: abi::Str) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `user` is the program's until `CLOSED`, which waits for this call; the node is
        // valid for the call.
        let (user, node) = unsafe { (&*user.cast::<User>(), str(node)) };
        (user.permission)(node).raw()
    }))
    .unwrap_or(cmd::permission::DENY)
}

unsafe extern "C" fn take(user: *mut c_void, output: *const cmd::ProgramOutput) {
    // The panic hook logged it; the next output comes all the same.
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the host's record is valid for the call.
        let Some(output) = (unsafe { output.as_ref() }) else {
            return;
        };
        if let Some(taken) = ProgramOutput::read(output) {
            // SAFETY: `user` is the program's until `CLOSED`.
            let user = unsafe { &*user.cast::<User>() };
            let mut take = user.output.lock().unwrap_or_else(PoisonError::into_inner);
            take(taken);
        }
    }));
    // SAFETY: as above; the kind is there in every version of the record.
    if unsafe { output.as_ref() }.is_some_and(|o| o.kind == program_output::CLOSED) {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: `open` leaked it, and `CLOSED` is the last call that gets it.
            drop(unsafe { Box::from_raw(user.cast::<User>()) });
        }));
    }
}

/// What a program gets ([`NewProgram::output`]). Lines count from 1, those whose
/// [`run_command`](crate::WorldMut::run_command) succeeded; each has one `Done`.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum ProgramOutput {
    /// A message.
    #[non_exhaustive]
    Message {
        /// Its line.
        line: u64,
        /// The message as a player would get it: mostly a component, whose translation keys
        /// [`translations`](crate::translations) turns into words.
        text: Text,
        /// It came after the `Done` of its line.
        late: bool,
    },
    /// A line ended.
    #[non_exhaustive]
    Done {
        /// The line.
        line: u64,
        /// How it ended, with what ran in other worlds.
        result: CommandResult,
        /// Messages over 1 MiB are missing.
        truncated: bool,
        /// Something of the line still goes on; `result` is what is known so far.
        unfinished: bool,
        /// The line did not get its turn and changed nothing.
        not_run: bool,
    },
    /// The sender is closed; nothing more comes.
    Closed,
}

impl ProgramOutput {
    /// `None` for a kind of a later version.
    fn read(raw: &cmd::ProgramOutput) -> Option<ProgramOutput> {
        let has = |flag| raw.flags & flag != 0;
        Some(match raw.kind {
            program_output::MESSAGE => {
                // SAFETY: the host's text is valid for the call.
                let text = unsafe { str(raw.message.text) };
                ProgramOutput::Message {
                    line: raw.line,
                    text: if raw.message.format == text_format::JSON {
                        Text::json(text)
                    } else {
                        Text::plain(text)
                    },
                    late: has(program_flag::LATE),
                }
            }
            program_output::DONE => ProgramOutput::Done {
                line: raw.line,
                result: raw.result,
                truncated: has(program_flag::TRUNCATED),
                unfinished: has(program_flag::UNFINISHED),
                not_run: has(program_flag::NOT_RUN),
            },
            program_output::CLOSED => ProgramOutput::Closed,
            _ => return None,
        })
    }
}

/// An open program; dropped, its sender closes, which waits for nothing: the last
/// [`ProgramOutput`] is `Closed`.
#[derive(Debug)]
pub struct OpenProgram(Program);

impl OpenProgram {
    /// The sender to run its lines as, with [`run_command`](crate::WorldMut::run_command). The next
    /// line answers [`Limit`](crate::ErrorCode::Limit) before the `Done` of the last one.
    pub fn sender(&self) -> Sender {
        Sender::Program(self.0)
    }

    /// The program as commands get it.
    pub fn program(&self) -> Program {
        self.0
    }
}

impl Drop for OpenProgram {
    fn drop(&mut self) {
        // The server closed it already when the plugin stops.
        let _ = raw::commands::close_sender(self.0.0);
    }
}

/// A program that runs a command ([`Sender::Program`]). Other plugins than the one that opened it
/// may ask only while its line runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Program(pub(crate) u64);

impl Program {
    /// Its sender's number, which is never used again while the server runs.
    pub fn id(self) -> u64 {
        self.0
    }

    /// Its name.
    ///
    /// # Errors
    /// [`NotFound`](crate::ErrorCode::NotFound) once it is closed or its line ended.
    pub fn name(self) -> Result<String> {
        raw::commands::sender_name(self.0)
    }

    /// Whether it has a permission node: its plugin's answer, else the node's default.
    ///
    /// # Errors
    /// As [`Program::name`].
    pub fn has_permission(self, node: &str) -> Result<bool> {
        raw::commands::sender_has_permission(self.0, node)
    }
}

impl DifficultyEvent<'_> {
    /// The program whose command changed the difficulty, `None` for anybody else. Its name and
    /// rights can be asked during the event. Since events 1.92.
    pub fn by_program(&self) -> Option<Program> {
        Some(self.raw().program).filter(|&id| id != 0).map(Program)
    }
}

impl GameRuleEvent<'_> {
    /// The program whose command changes the rule, as [`DifficultyEvent::by_program`].
    pub fn by_program(&self) -> Option<Program> {
        Some(self.raw().program).filter(|&id| id != 0).map(Program)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn output(kind: u32, flags: u32) -> cmd::ProgramOutput {
        cmd::ProgramOutput {
            size: abi::size_of::<cmd::ProgramOutput>(),
            kind,
            sender: 5,
            line: 2,
            flags,
            message: abi::Text::plain("hi"),
            result: CommandResult {
                known: 1,
                parsed: 1,
                successes: 3,
                result: 4,
            },
        }
    }

    /// A panic denies and loses no later output, a kind of a later server is skipped, and
    /// `CLOSED` frees the closures.
    #[test]
    fn the_hosts_calls_reach_the_closures_until_closed() {
        let alive = Arc::new(());
        let (kept, seen) = (Arc::clone(&alive), Arc::new(AtomicUsize::new(0)));
        let count = Arc::clone(&seen);
        let program = NewProgram::new("Agent")
            .permission(move |node| {
                let _ = &kept;
                assert_ne!(node, "boom", "asked for a panic");
                Permission::Allow
            })
            .output(move |output| {
                count.fetch_add(1, Ordering::Relaxed);
                assert!(!matches!(output, ProgramOutput::Message { .. }), "panics");
            });
        let user: *mut c_void = Box::into_raw(Box::new(program.user)).cast();
        // SAFETY: `user` is the box above, which only `CLOSED` frees.
        unsafe {
            assert_eq!(answer(user, abi::Str::new("a")), cmd::permission::ALLOW);
            assert_eq!(answer(user, abi::Str::new("boom")), cmd::permission::DENY);
            for kind in [program_output::MESSAGE, 77, program_output::DONE] {
                let output = output(kind, 0);
                take(user, &raw const output);
            }
            assert_eq!(seen.load(Ordering::Relaxed), 2);
            assert_eq!(Arc::strong_count(&alive), 2);
            let closed = output(program_output::CLOSED, 0);
            take(user, &raw const closed);
        }
        assert_eq!(seen.load(Ordering::Relaxed), 3);
        assert_eq!(Arc::strong_count(&alive), 1);
    }

    #[test]
    fn flags_are_told_apart() {
        let read = |kind, flags| ProgramOutput::read(&output(kind, flags));
        assert!(matches!(
            read(program_output::MESSAGE, program_flag::LATE),
            Some(ProgramOutput::Message {
                line: 2,
                late: true,
                ..
            })
        ));
        assert!(matches!(
            read(program_output::DONE, program_flag::NOT_RUN),
            Some(ProgramOutput::Done {
                truncated: false,
                unfinished: false,
                not_run: true,
                ..
            })
        ));
    }
}
