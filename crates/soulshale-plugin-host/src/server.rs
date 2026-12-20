//! What the plugin host itself needs from the server, beyond the plugin API ([`crate::api`]).

use crate::{WorldTask, api};

/// The server as the host uses it: every `[global]` function of the plugin API
/// ([`api::Server`]) plus the services the host needs for its own work.
pub trait ServerHost: api::Server {
    /// Runs a job on a background thread (background tasks).
    fn spawn_background(&self, job: Box<dyn FnOnce() + Send>);
    /// Saves and stops the server (a provider failed).
    fn shutdown(&self, reason: &str);
    /// Queues `task` for a world's owner, run between the world's ticks; `false` for an
    /// unknown or unloaded world. A task that cannot run any more (the world unloads, the
    /// server stops) is dropped unrun.
    fn run_on_world(&self, world: u32, task: WorldTask) -> bool;
    /// A plugin was disabled: the server drops what it holds for it (chunk tickets).
    fn plugin_disabled(&self, plugin: &str);
    /// Whether a player is an operator (the fallback of permission checks).
    fn is_operator(&self, player: u128) -> bool;
    /// The index of an online player's world (task owners that follow a player).
    fn player_world(&self, player: u128) -> Option<u32>;
    /// Queues a plugin's chunk request to its world (`soulshale.chunks` 1.1 `request`); the
    /// world reports it with `token` to [`crate::PluginHost::chunk_requests_done`] once it
    /// ended.
    fn request_chunk(
        &self,
        _request: crate::ChunkRequest<'_>,
    ) -> Result<(), soulshale_abi::Status> {
        Err(soulshale_abi::status::UNSUPPORTED)
    }
    /// How a thread reaches a world it does not own (way H); `None` while the server offers
    /// none (such calls answer `WRONG_OWNER`).
    fn handover(&self) -> Option<&dyn Handover> {
        None
    }
}

/// Hands a world to a thread that does not own it: way H of
/// [plugin world access](../../../docs/architecture/plugin-world-access.md). The calling
/// thread waits; the world's current owner serves it at its next safe point, or at once while
/// it waits itself, so no wait can close a cycle.
pub trait Handover: Send + Sync {
    /// Runs `f` once on world `index`, handed to this thread by its owner: the whole world at
    /// the owner's next safe point, or, while the owner waits inside a step, the view it has
    /// lent there (whose writes go to the end of that step). Runs `f` at once when this thread
    /// owns the world. `NOT_FOUND` when no such world is loaded.
    fn with_world(
        &self,
        index: u32,
        f: &mut dyn FnMut(&mut dyn api::World),
    ) -> Result<(), soulshale_abi::Status>;
    /// The index of the loaded world that holds `entity` now.
    fn entity_world(&self, entity: u128) -> Option<u32>;
}

impl dyn ServerHost {
    /// The server as the plugin API sees it.
    pub(crate) fn api(&self) -> &dyn api::Server {
        self
    }
}
