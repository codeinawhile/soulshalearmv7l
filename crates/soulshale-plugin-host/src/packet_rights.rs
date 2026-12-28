//! What a child plugin needs to see or send some packets, besides its right to packets at all:
//! those that do what a function with a right of its own does (`players.kick`,
//! `client.store_cookie`, ...), and the private messages of others, which are commands.

use soulshale_abi::{Status, status};

use super::{Direction, PacketProtocol, Packets, State, abi_direction, abi_state, varint};
use crate::api::{Caller, Result};
use crate::{Inner, Plugin, PluginHost};

/// What a guarded packet does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Does {
    Kick,
    Transfer,
    /// Asks for a cookie; what it is, only the answer shows.
    AskCookie,
    /// Carries a cookie.
    Cookie,
    /// Moves the connection to its next state.
    NextState,
    /// A plugin message, which a proxy may take as an order.
    Message,
    /// A chat message, which may be private.
    Chat,
}

/// The guarded packets by name.
const GUARDED: &[(State, Direction, &str, Does)] = {
    use Direction::{Clientbound as Out, Serverbound as In};
    use State::{Configuration, Login, Play};
    &[
        (Login, Out, "login_disconnect", Does::Kick),
        (Login, Out, "login_finished", Does::NextState),
        (Login, Out, "cookie_request", Does::AskCookie),
        (Login, In, "cookie_response", Does::Cookie),
        (Configuration, Out, "disconnect", Does::Kick),
        (Configuration, Out, "transfer", Does::Transfer),
        (Configuration, Out, "cookie_request", Does::AskCookie),
        (Configuration, Out, "store_cookie", Does::Cookie),
        (Configuration, Out, "finish_configuration", Does::NextState),
        (Configuration, Out, "custom_payload", Does::Message),
        (Configuration, In, "cookie_response", Does::Cookie),
        (Play, Out, "disconnect", Does::Kick),
        (Play, Out, "transfer", Does::Transfer),
        (Play, Out, "cookie_request", Does::AskCookie),
        (Play, Out, "store_cookie", Does::Cookie),
        (Play, Out, "start_configuration", Does::NextState),
        (Play, Out, "custom_payload", Does::Message),
        (Play, Out, "player_chat", Does::Chat),
        (Play, Out, "disguised_chat", Does::Chat),
        (Play, In, "cookie_response", Does::Cookie),
    ]
};

const COOKIES: &str = "players.cookies";
const LOGIN: &str = "network.login";

/// A right, and what a plugin needs it for.
type Need = (&'static str, &'static str);

/// The ids of the guarded packets.
#[derive(Debug, Default)]
pub(crate) struct Guarded(Vec<(State, Direction, i32, Does)>);

impl Guarded {
    pub(super) fn new(protocol: Option<&dyn PacketProtocol>) -> Self {
        let ids = GUARDED
            .iter()
            .filter_map(|&(state, direction, name, does)| {
                let names = protocol?.names(abi_state(state), abi_direction(direction));
                Some((state, direction, super::position(names, name)?, does))
            });
        Self(ids.collect())
    }

    /// What the packet `body` does, and its fields.
    fn does<'b>(
        &self,
        state: State,
        direction: Direction,
        body: &'b [u8],
    ) -> Option<(Does, &'b [u8])> {
        let (id, len) = varint(body)?;
        let of = |g: &&(State, Direction, i32, Does)| (g.0, g.1, g.2) == (state, direction, id);
        let does = self.0.iter().find(of)?.3;
        Some((does, body.get(len..).unwrap_or_default()))
    }
}

/// Whether a plugin message goes to a channel on which a proxy in front of the server takes
/// orders (send a player elsewhere, kick it).
fn to_proxy(fields: &[u8]) -> bool {
    let Some((len, at)) = varint(fields) else {
        return false;
    };
    let text = fields.get(at..).unwrap_or_default();
    let len = usize::try_from(len).unwrap_or(0).min(text.len());
    let channel = String::from_utf8_lossy(text.get(..len).unwrap_or_default());
    let channel = channel.trim().to_ascii_lowercase();
    let channel = channel.strip_prefix("minecraft:").unwrap_or(&channel);
    let name = channel.split(':').next().unwrap_or_default();
    ["bungeecord", "velocity"].contains(&name)
}

impl Packets {
    /// What a child plugin needs to send `body`, or to put it in place of another packet.
    fn to_send(&self, state: State, direction: Direction, body: &[u8]) -> Option<Need> {
        let (does, fields) = self.guarded.does(state, direction, body)?;
        Some(match does {
            Does::Kick => ("players.kick", "sending a disconnect packet"),
            Does::Transfer => ("players.transfer", "sending a transfer packet"),
            Does::AskCookie | Does::Cookie => (COOKIES, "sending a cookie packet"),
            Does::NextState => (
                LOGIN,
                "sending a packet that starts or ends the configuration",
            ),
            Does::Message if to_proxy(fields) => {
                ("network.proxy", "sending a plugin message to the proxy")
            }
            Does::Message | Does::Chat => return None,
        })
    }

    /// What a child plugin needs to see `body`.
    fn to_see(&self, state: State, direction: Direction, body: &[u8]) -> Option<Need> {
        match self.guarded.does(state, direction, body)?.0 {
            Does::Cookie => Some((COOKIES, "getting packets with a cookie")),
            Does::Chat => {
                let private = self.protocol.as_ref().is_none_or(|p| p.is_private(body));
                private.then_some(("commands.watch", "getting packets with a private message"))
            }
            _ => None,
        }
    }
}

impl Inner {
    fn has(&self, plugin: &Plugin, need: Option<Need>) -> Result<()> {
        need.map_or(Ok(()), |(right, what)| {
            self.require_right(plugin, right, what)
        })
    }

    /// Whether a listener of the child plugin `plugin` is called with `body`.
    #[cold]
    pub(super) fn may_see(
        &self,
        plugin: &Plugin,
        state: State,
        direction: Direction,
        body: &[u8],
    ) -> bool {
        let need = self.packets.to_see(state, direction, body);
        self.has(plugin, need).is_ok()
    }

    /// Whether a listener of the child plugin `plugin` may put `body` in place of `current`.
    pub(super) fn may_replace(
        &self,
        plugin: &Plugin,
        (state, direction): (State, Direction),
        current: &[u8],
        body: &[u8],
    ) -> std::result::Result<(), Status> {
        if body == current {
            return Ok(());
        }
        let need = self.packets.to_send(state, direction, body);
        self.has(plugin, need).map_err(|e| e.code)
    }

    /// Whether a listener of the child plugin `plugin` may put `body` around `current`, a
    /// clientbound play packet.
    pub(super) fn may_insert(
        &self,
        plugin: &Plugin,
        current: &[u8],
        body: &[u8],
    ) -> std::result::Result<(), Status> {
        let (state, direction) = (State::Play, Direction::Clientbound);
        let does = self.packets.guarded.does(state, direction, current);
        // What follows the last packet of a state, the client reads as one of the next.
        let last = does.is_some_and(|(does, _)| does == Does::NextState);
        let last = last.then_some((LOGIN, "sending a packet after the end of play"));
        let need = self.packets.to_send(state, direction, body);
        self.has(plugin, last)
            .and_then(|()| self.has(plugin, need))
            .map_err(|e| e.code)
    }
}

impl PluginHost {
    /// Refuses a child plugin a packet for a client that does what a function with a right of
    /// its own does, unless the plugin has that right. `state` is the connection's
    /// [`packet_state`](soulshale_abi::network::packet_state). The client can be one state ahead of the server, so a body that
    /// is nothing special in a state before play counts as one of the next.
    pub fn require_to_send(&self, caller: &Caller<'_>, state: u32, body: &[u8]) -> Result<()> {
        let Some(plugin) = caller.plugin().filter(|p| p.parent.is_some()) else {
            return Ok(());
        };
        let state = super::state_of(state)
            .ok_or_else(|| crate::api::Error::new(status::INVALID_ARGUMENT, "no packet state"))?;
        let next = match state {
            State::Handshake => Some(State::Login),
            State::Login => Some(State::Configuration),
            State::Configuration => Some(State::Play),
            State::Status | State::Play => None,
        };
        let need = [Some(state), next]
            .into_iter()
            .flatten()
            .find_map(|s| self.inner.packets.to_send(s, Direction::Clientbound, body));
        self.inner.has(plugin, need)
    }

    /// As [`Self::require_to_send`] for a packet a child plugin sends as a client.
    pub fn require_to_receive(&self, caller: &Caller<'_>, state: u32, body: &[u8]) -> Result<()> {
        let Some(plugin) = caller.plugin().filter(|p| p.parent.is_some()) else {
            return Ok(());
        };
        let need = super::state_of(state)
            .and_then(|s| self.inner.packets.to_send(s, Direction::Serverbound, body));
        self.inner.has(plugin, need)
    }
}

#[cfg(test)]
#[path = "packet_rights_tests.rs"]
mod tests;
