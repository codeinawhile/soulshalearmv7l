//! The entities plugins hold that left the level with their chunk ([`crate::level`] keeps them).

use soulshale_base::ChunkPos;
use soulshale_base::hash::FxHashMap;
use soulshale_world::chunks::TicketId;
use soulshale_world::entity::EntityId;

/// A watched entity that left the level with its chunk.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Noted {
    pub chunk: ChunkPos,
    /// Whether a plugin made it: its chunk is held.
    pub held: bool,
    /// The entity, once it is in the level again.
    pub back: Option<EntityId>,
}

/// A stored entity that is in the level for one change by a plugin, with what rides with it.
#[derive(Debug)]
pub(crate) struct Opened {
    pub uuid: u128,
    pub members: Vec<(EntityId, u128)>,
}

/// The watched entities that left the level with their chunk, by UUID, until the chunk leaves
/// memory or, in the level again, they are gone.
#[derive(Debug, Default)]
pub(crate) struct UnloadedWatched {
    pub entities: FxHashMap<u128, Noted>,
    /// The entities between `open_unloaded` and `close_unloaded`: none of them is stored.
    pub open: Vec<Opened>,
    /// Chunks that stay loaded after the last player left them, with their ticket and the tick
    /// it ends.
    pub lingering: FxHashMap<ChunkPos, (TicketId, u64)>,
}
