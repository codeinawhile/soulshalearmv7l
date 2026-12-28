//! [`LaterReply`]: a command answers its sender after its handler returned.

use soulshale_abi::{Uuid, log_level};

use crate::error::{ErrorCode, Result};
use crate::raw;
use crate::text::Text;

/// Where the answers to a sender go.
#[derive(Clone, Copy, Debug)]
pub(super) enum To {
    /// To a player.
    Player(Uuid),
    /// Into the answer of a remote command by its id, or to a program by its sender's; to the
    /// console's log for the id 0 and once that answer went out.
    Answer(u64),
}

impl To {
    pub(super) fn send(self, text: &Text) -> Result<()> {
        let answer = match self {
            To::Player(player) => return raw::players::send_message(player, text),
            To::Answer(answer) => answer,
        };
        let line = text.plain_text();
        if answer == 0 || raw::commands::answer(answer, &format!("{line}\n")).is_err() {
            raw::log(log_level::INFO, &line);
        }
        Ok(())
    }
}

/// Answers the sender of a command after its handler returned
/// ([`Invocation::later`](crate::Invocation::later)). Move it into the task that ends the work.
///
/// While it exists, the answer to an RCON client (or the control socket) and the
/// [`Done`](crate::ProgramOutput::Done) of a program's line wait, for at most 5 seconds; no tick
/// waits. Drop it when the work is done: the client gets its answer then. It is
/// also dropped when its task panics, is cancelled or never runs.
#[derive(Debug)]
#[must_use = "dropping it says that no answer comes any more"]
pub struct LaterReply {
    to: To,
    /// What lets the client wait; none when nobody waits for an answer.
    hold: Option<u64>,
}

impl LaterReply {
    pub(super) fn new(to: To) -> Self {
        let hold = match to {
            To::Player(_) | To::Answer(0) => None,
            To::Answer(answer) => raw::commands::hold_answer(answer).ok(),
        };
        LaterReply { to, hold }
    }

    /// Sends a text to the sender from any thread, as often as you like. It goes where
    /// [`Invocation::reply`](crate::Invocation::reply) sends it: a player gets it, an RCON client
    /// in the command's answer, a program as a message (`late` after its `Done`), for the others the
    /// console logs it. For a player who has left it does nothing.
    ///
    /// Once the answer to an RCON client went out (after 5 seconds), that is no error either: the
    /// console logs the text. Only when the same connection runs its next command by then, the
    /// text comes with the answer of that one. It never reaches another client. The server does not
    /// notice that a client disconnects while its answer waits: texts until then are lost with it.
    ///
    /// # Errors
    /// What the server answers to a message for a player who is online.
    pub fn reply(&self, text: &Text) -> Result<()> {
        match self.to.send(text) {
            Err(e) if e.code() == ErrorCode::NotFound => Ok(()),
            sent => sent,
        }
    }
}

impl Drop for LaterReply {
    fn drop(&mut self) {
        if let Some(hold) = self.hold.take() {
            // It fails when the hold ended before: the answer went out, or the plugin is off.
            let _ = raw::commands::release_answer(hold);
        }
    }
}
