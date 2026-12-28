//! The keepalive of a connection: the client's answer, and the kick of one that gives none.

use std::sync::atomic::Ordering;
use std::time::Duration;

use soulshale_protocol::State;
use soulshale_protocol::text::Component;
use tokio::time::Instant;

use super::{Conn, End, Result};
use crate::{KickCause, player::Latency};

/// How long a player whose kick for a missing keepalive answer plugins refused stays until they
/// are asked again.
const ASK_AGAIN: Duration = Duration::from_secs(1);

pub(super) struct KeepAlive {
    pub(super) enabled: bool,
    pub(super) next: Instant,
    pub(super) pending: Option<(i64, Instant)>,
    /// The game was asked about the kick for a missing answer and may ask plugins
    /// ([`crate::KickHook`]): when to ask again if the player is still there.
    pub(super) ask_again: Option<Instant>,
    pub(super) latency: Latency,
    /// In play until the game wrote its first packet: the `SentLog::written` count on
    /// entering play.
    pub(super) login_mark: Option<usize>,
}

impl Conn {
    /// The client did not answer the keepalive in time. One that is silent is gone: it is
    /// dropped at once. Over one that still sends the game decides, where a plugin listens.
    pub(super) fn keepalive_missed(&mut self, now: Instant) -> Result<()> {
        if self.keepalive.ask_again.is_some_and(|at| now < at) {
            return Ok(());
        }
        let silent = now.saturating_duration_since(self.last_read);
        if silent >= self.shared.config.keepalive_interval
            || !self.game_kicks(&timed_out(), KickCause::Timeout)
        {
            return Err(End::Timeout);
        }
        self.keepalive.ask_again = now.checked_add(ASK_AGAIN);
        Ok(())
    }

    /// Whether the game takes over the kick of the player in play ([`crate::KickHook`]).
    pub(super) fn game_kicks(&self, reason: &Component, cause: KickCause) -> bool {
        let (Some(hook), Some(joined)) = (&self.shared.config.kick_hook, &self.joined_with) else {
            return false;
        };
        self.state == State::Play && hook.ask(joined.0.id, &self.details, reason, cause)
    }

    pub(super) fn keepalive_answer(&mut self, id: i64) -> Result<()> {
        match self.keepalive.pending {
            Some((expected, sent)) if expected == id => {
                let rtt = u32::try_from(Instant::now().saturating_duration_since(sent).as_millis())
                    .unwrap_or(u32::MAX);
                let old = self.keepalive.latency.0.load(Ordering::Relaxed);
                let smoothed = (u64::from(old)
                    .saturating_mul(3)
                    .saturating_add(u64::from(rtt)))
                    / 4;
                self.keepalive.latency.0.store(
                    u32::try_from(smoothed).unwrap_or(u32::MAX),
                    Ordering::Relaxed,
                );
                self.keepalive.pending = None;
                self.keepalive.ask_again = None;
                Ok(())
            }
            // The challenge that waits, if any, still wants its answer.
            _ if self.game_kicks(&timed_out(), KickCause::Timeout) => Ok(()),
            _ => Err(End::Timeout),
        }
    }
}

fn timed_out() -> Component {
    Component::translatable("disconnect.timeout", vec![])
}
