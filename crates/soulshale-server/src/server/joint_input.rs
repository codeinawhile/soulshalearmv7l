//! The server's part of the joint input phase: the plugin events of joins, chat messages,
//! commands, plugin messages and quits run with every world lent and no player borrowed, so
//! their handlers change any world and move players between worlds at once, as on Paper.
//! What comes before and after an event runs on the world the player is in at that moment.

use std::sync::Arc;

use soulshale_abi::events::kick_cause;
use soulshale_plugin_host::{EventWorlds, GlobalWorlds as _};
use soulshale_protocol::text::Component;

use super::LentWorlds;
use crate::chat::JointRequest;
use crate::players::{JointInput, Leave};
use crate::plugins::asked_kicks::AskedKick;

impl LentWorlds<'_> {
    /// Runs what world `index` queued for the server's part of the joint input phase.
    pub(super) fn run_joint(&mut self, index: usize) {
        while let Some(input) = self
            .visit_world(index, crate::world::ServerWorld::take_joint)
            .flatten()
        {
            match input {
                JointInput::Join { uuid, name, back } => self.joint_join(index, uuid, &name, back),
                JointInput::Requests(uuid) => self.joint_requests(uuid),
                JointInput::Idle(uuid) => {
                    self.joint_kick(uuid, crate::players::idling(), kick_cause::IDLING);
                }
                JointInput::Leave(uuid, how) => self.joint_leave(uuid, how),
            }
        }
    }

    /// The world the player `uuid` is in.
    fn world_holding(&mut self, uuid: u128) -> Option<usize> {
        let listed = self
            .global
            .roster
            .players
            .world_of(crate::player_list::Uuid(uuid))
            .map(soulshale_server_state::WorldId::index);
        if let Some(index) = listed
            && self.world(index).is_some_and(|w| w.holds_player(uuid))
        {
            return Some(index);
        }
        (0..self.global.world.dimensions.len())
            .find(|&index| self.world(index).is_some_and(|w| w.holds_player(uuid)))
    }

    /// The join event of a player world `index` placed, then the join message and the
    /// player's first chunks there. A player kicked in its join event leaves at once, before
    /// any of its input and without a join message (`PlayerList.placeNewPlayer` on Paper).
    fn joint_join(&mut self, index: usize, uuid: u128, name: &str, back: bool) {
        let global = Arc::clone(&self.global);
        let frame = Arc::clone(&self.server.frame);
        let plugins = global.plugin.plugins.clone();
        let message = crate::players::joined_message(&global, name, uuid);
        let world = u32::try_from(index).unwrap_or_default();
        // A client that is gone already still has the input it sent before handled.
        let open = self
            .on_player(uuid, |w| w.player_sink(uuid))
            .filter(|sink| !sink.is_closed());
        let message = crate::plugins::player_message(&*frame, message, |json| {
            plugins.player_join(
                EventWorlds::All {
                    worlds: self,
                    world,
                },
                uuid,
                name,
                json,
            )
        });
        if open.is_some_and(|sink| sink.is_closed()) {
            self.joint_leave(uuid, Leave::Disconnected);
            return;
        }
        if let Some(message) = message.filter(|_| !back) {
            global
                .roster
                .players
                .broadcast_join(crate::player_list::Uuid(uuid), message);
        }
        crate::players::send_player_list(&global, &frame, uuid);
        self.visit_world(index, |w| w.send_joined_chunks(uuid));
    }

    /// The chat requests of the player `uuid` in order, each where the player is then.
    fn joint_requests(&mut self, uuid: u128) {
        let global = Arc::clone(&self.global);
        let plugins = global.plugin.plugins.clone();
        while let Some(index) = self.world_holding(uuid) {
            let Some(request) = self
                .visit_world(index, |w| w.joint_request(&global, uuid))
                .flatten()
            else {
                return;
            };
            let world = u32::try_from(index).unwrap_or_default();
            let kicked = match request {
                JointRequest::Done(kicked) => kicked,
                JointRequest::Chat { name, message } => {
                    let worlds = EventWorlds::All {
                        worlds: self,
                        world,
                    };
                    crate::chat::deliver(&global, worlds, &name, uuid, message);
                    self.on_player(uuid, |w| w.chat_spam(&global, uuid))
                }
                JointRequest::Command(ready) => {
                    let worlds = EventWorlds::All {
                        worlds: self,
                        world,
                    };
                    let decision =
                        plugins.player_command(worlds, uuid, &ready.name, &ready.command);
                    self.on_player(uuid, |w| w.finish_command(&global, ready, decision))
                }
                JointRequest::PluginMessage { channel, data } => {
                    let worlds = EventWorlds::All {
                        worlds: self,
                        world,
                    };
                    plugins.plugin_message(worlds, uuid, &channel, &data);
                    None
                }
            };
            // The spam kicks; a plugin may keep the player.
            if let Some(reason) = kicked
                && self.joint_kick(uuid, reason, kick_cause::SPAM)
            {
                return;
            }
        }
    }

    /// Kicks the player `uuid` unless a plugin keeps it: its kick event with every world lent,
    /// then [`Self::joint_leave`]. Whether it left.
    fn joint_kick(&mut self, uuid: u128, reason: Component, cause: u32) -> bool {
        let Some(index) = self.world_holding(uuid) else {
            return true;
        };
        let Some(reason) = self.kick_event(index, uuid, reason, cause) else {
            return false;
        };
        self.joint_leave(uuid, Leave::Kick(Box::new(reason)));
        true
    }

    /// The kick event of the player `uuid` in world `index`: the reason the handlers left, `None`
    /// when they keep the player.
    fn kick_event(
        &mut self,
        index: usize,
        uuid: u128,
        reason: Component,
        cause: u32,
    ) -> Option<Component> {
        let plugins = self.global.plugin.plugins.clone();
        let world = u32::try_from(index).unwrap_or_default();
        let worlds = EventWorlds::All {
            worlds: self,
            world,
        };
        crate::plugins::player_kick(&plugins, (world, worlds), uuid, reason, cause)
    }

    /// A kick that waited for its event. Nothing when the connection closed meanwhile: the
    /// player leaves like any that disconnects, and no handler can keep it.
    fn asked_kick(&mut self, kick: AskedKick) {
        let uuid = kick.player;
        if kick.sink.is_closed() {
            return;
        }
        let Some(index) = self.world_holding(uuid) else {
            // Not in a world yet, or between two: no event could show it.
            kick.sink.kick(kick.reason);
            return;
        };
        let given = kick.certain.then(|| kick.reason.clone());
        let Some(reason) = self
            .kick_event(index, uuid, kick.reason, kick.cause)
            .or(given)
        else {
            return;
        };
        self.joint_leave(uuid, Leave::Kick(Box::new(reason)));
    }

    /// Runs `f` on the world the player `uuid` is in now.
    fn on_player<R>(
        &mut self,
        uuid: u128,
        f: impl FnOnce(&mut crate::world::ServerWorld) -> Option<R>,
    ) -> Option<R> {
        let index = self.world_holding(uuid)?;
        self.visit_world(index, f).flatten()
    }

    /// The player `uuid` leaves: its quit event with every world lent, then it is saved and
    /// removed on the world it is in then, and its connection closes.
    fn joint_leave(&mut self, uuid: u128, how: Leave) {
        let global = Arc::clone(&self.global);
        let frame = Arc::clone(&self.server.frame);
        let plugins = global.plugin.plugins.clone();
        let Some(index) = self.world_holding(uuid) else {
            return;
        };
        let Some(leaving) = self
            .visit_world(index, |w| w.leave_start(&global, uuid, how))
            .flatten()
        else {
            return;
        };
        let world = u32::try_from(index).unwrap_or_default();
        let message = crate::plugins::player_message(&*frame, leaving.message.clone(), |json| {
            plugins.player_leave(
                EventWorlds::All {
                    worlds: self,
                    world,
                },
                uuid,
                &leaving.name,
                json,
            )
        });
        // Where the handlers left the player: it is saved and removed there.
        let index = self.world_holding(uuid).unwrap_or(index);
        let closed = self.visit_world(index, |w| {
            w.leave_end(&global, leaving, message);
            w.unlist_left(&global, &frame)
        });
        // Paper closes the connection right after the quit, before anything else happens.
        for entry in closed.into_iter().flatten() {
            let closed = crate::players::closed(&entry);
            crate::plugins::connection_close(&*frame, &closed, Some(self));
        }
    }
}

impl super::Server {
    /// Runs the kicks that waited for their event, before this tick's input and joins: a player
    /// who logged in again left and is saved before the new connection joins.
    pub(crate) fn run_asked_kicks(&mut self) {
        for (uuid, sink) in self.global.roster.players.take_unacknowledging() {
            let kick = AskedKick {
                player: uuid.0,
                sink,
                reason: Component::translatable(
                    "multiplayer.disconnect.too_many_pending_chats",
                    vec![],
                ),
                cause: kick_cause::TOO_MANY_PENDING_CHATS,
                // Each message stays in memory until it is acknowledged.
                certain: true,
            };
            crate::players::kick_asking(&self.global, kick);
        }
        let asked = self.global.plugin.kicks.take();
        if asked.is_empty() {
            return;
        }
        let mut worlds = LentWorlds::new(self);
        worlds.lend();
        for kick in asked {
            worlds.asked_kick(kick);
        }
    }

    /// `disconnectAllPlayersWithProfile`: the player `uuid` logged in again; its older session
    /// goes, unless a plugin keeps it: then the new one waits in vain.
    pub(crate) fn kick_older_session(&self, uuid: u128) {
        let connection = (self.global.roster.players).connection(crate::player_list::Uuid(uuid));
        let Some((sink, _)) = connection else {
            return;
        };
        let kick = AskedKick {
            player: uuid,
            sink,
            reason: Component::translatable("multiplayer.disconnect.duplicate_login", vec![]),
            cause: kick_cause::DUPLICATE_LOGIN,
            certain: false,
        };
        crate::players::kick_asking(&self.global, kick);
    }
}
