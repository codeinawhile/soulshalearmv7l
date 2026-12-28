//! Kicks the server decided outside the players' input (a connection that does not answer, a
//! refused resource pack, a second login) or for packets that break the rules: they wait until
//! the server runs their `PLAYER_KICK` event with every world lent, before the next tick's
//! input and joins. Without a listener nothing waits: whoever asks kicks at once.

use std::sync::{Arc, Mutex, PoisonError, Weak};

use soulshale_abi::events::{event, kick_cause};
use soulshale_game::player::PacketSink;
use soulshale_net::{ClientDetails, KickCause, KickHook};
use soulshale_protocol::text::Component;
use soulshale_protocol::types::Uuid;

use crate::PluginFrame;

/// A kick that waits for its event.
pub struct AskedKick {
    pub player: u128,
    /// The connection it is about: a later one of the same player is not kicked.
    pub sink: Arc<dyn PacketSink>,
    pub reason: Component,
    /// A `soulshale_abi::events::kick_cause`.
    pub cause: u32,
    /// The player leaves also when a plugin cancels the event: only where keeping it would let
    /// the server's memory grow without bound (chat messages its client never acknowledges).
    pub certain: bool,
}

impl std::fmt::Debug for AskedKick {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AskedKick")
            .field("player", &self.player)
            .field("cause", &self.cause)
            .field("certain", &self.certain)
            .finish_non_exhaustive()
    }
}

/// The kicks that wait for their event.
#[derive(Default)]
pub struct AskedKicks(Mutex<Vec<AskedKick>>);

impl std::fmt::Debug for AskedKicks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AskedKicks").finish_non_exhaustive()
    }
}

impl AskedKicks {
    /// The kicks to run now, in the order they came.
    pub fn take(&self) -> Vec<AskedKick> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Queues `kick`, once per connection and cause.
    fn push(&self, kick: AskedKick) {
        let mut waiting = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let same = |k: &AskedKick| k.cause == kick.cause && Arc::ptr_eq(&k.sink, &kick.sink);
        if !waiting.iter().any(same) {
            waiting.push(kick);
        }
    }
}

impl crate::frame::PluginParts {
    /// Lets `kick` wait for its event. Gives the reason back when no plugin listens or the
    /// connection is closed already: the caller kicks as without plugins.
    pub fn ask_kick(&self, kick: AskedKick) -> Option<Component> {
        if !self.plugins.wants(event::PLAYER_KICK) || kick.sink.is_closed() {
            return Some(kick.reason);
        }
        self.kicks.push(kick);
        None
    }
}

/// The hook the network asks.
struct Hook(Weak<dyn PluginFrame>);

impl std::fmt::Debug for Hook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Hook").finish()
    }
}

/// The plugins' kick hook of the server's network.
pub fn hook(global: &Arc<dyn PluginFrame>) -> Arc<dyn KickHook> {
    Arc::new(Hook(Arc::downgrade(global)))
}

impl KickHook for Hook {
    fn ask(
        &self,
        player: Uuid,
        details: &Arc<ClientDetails>,
        reason: &Component,
        cause: KickCause,
    ) -> bool {
        let Some(global) = self.0.upgrade() else {
            return false;
        };
        // Not a second login that still waits for the player to leave.
        let sink = global
            .parts()
            .roster
            .players
            .with(crate::player_list::Uuid(player.0), |p| {
                let own = p.details.as_ref().is_some_and(|d| Arc::ptr_eq(d, details));
                own.then(|| Arc::clone(&p.sink))
            });
        let Some(sink) = sink.flatten() else {
            return false;
        };
        let kick = AskedKick {
            player: player.0,
            sink,
            reason: reason.clone(),
            cause: match cause {
                KickCause::Timeout => kick_cause::TIMEOUT,
                KickCause::ResourcePack => kick_cause::RESOURCE_PACK,
                KickCause::InvalidPayload => kick_cause::INVALID_PAYLOAD,
            },
            certain: false,
        };
        global.plugin().ask_kick(kick).is_none()
    }
}
