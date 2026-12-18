//! A world's side of the server's part of the joint input phase (`server/joint_input.rs`):
//! the steps of a player's input before and after its plugin event, on the world the player
//! is in at that moment.

use std::sync::Arc;

use soulshale_protocol::text::Component;

use super::ServerWorld;
use crate::global::Global;
use crate::players::{JointInput, Leave, Leaving};

impl ServerWorld {
    /// The next input the world queued for the server's part of the joint input phase.
    pub(crate) fn take_joint(&mut self) -> Option<JointInput> {
        self.players.take_joint()
    }

    /// Whether the player `uuid` is in this world.
    pub(crate) fn holds_player(&self, uuid: u128) -> bool {
        self.level.entities.player_by_uuid(uuid).is_some()
    }

    /// The next chat request of the player `uuid` ([`crate::chat::next_joint_request`]).
    pub(crate) fn joint_request(
        &mut self,
        global: &Global,
        uuid: u128,
    ) -> Option<crate::chat::JointRequest> {
        let id = self.level.entities.player_by_uuid(uuid)?;
        let frame = Arc::clone(&self.frame);
        crate::chat::next_joint_request(&mut self.level, global, &frame, (id, self.id))
    }

    /// A chat message of the player `uuid` was delivered: its spam limit.
    pub(crate) fn chat_spam(&mut self, global: &Global, uuid: u128) -> Option<Component> {
        let id = self.level.entities.player_by_uuid(uuid)?;
        crate::chat::chat_spam(&mut self.level, global, id, uuid)
    }

    /// A command after its event, run by its player here.
    pub(crate) fn finish_command(
        &mut self,
        global: &Global,
        ready: soulshale_command_exec::ReadyCommand,
        decision: soulshale_plugin_host::TextDecision,
    ) -> Option<Component> {
        let id = self.level.entities.player_by_uuid(ready.uuid)?;
        let frame = Arc::clone(&self.frame);
        soulshale_command_exec::finish_player_command(
            &mut self.level,
            &global.parts(),
            &*frame,
            id,
            self.id,
            ready,
            decision,
        )
    }

    /// The player `uuid` leaves: up to its quit event.
    pub(crate) fn leave_start(
        &mut self,
        global: &Global,
        uuid: u128,
        how: Leave,
    ) -> Option<Leaving> {
        let id = self.level.entities.player_by_uuid(uuid)?;
        self.players.leave_start(&mut self.level, global, id, how)
    }

    /// The player leaves after its quit event: saved and removed here.
    pub(crate) fn leave_end(
        &mut self,
        global: &Global,
        leaving: Leaving,
        message: Option<Component>,
    ) {
        let Some(id) = self.level.entities.player_by_uuid(leaving.uuid) else {
            return;
        };
        let frame = Arc::clone(&self.frame);
        self.players
            .leave_end(&mut self.level, global, &frame, id, leaving, message);
    }
}
