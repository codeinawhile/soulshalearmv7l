//! The stand-in for a plugin generator that is not there.

use std::sync::Arc;

use soulshale_base::ChunkPos;
use soulshale_chunk::slots::{ChunkGenerator, ChunkStatus, Neighbours, ProtoChunk, WorldInfo};
use soulshale_plugin_host::{MissingGeneratorGuard, PluginHost};

/// A stand-in for the plugin generator `generator` (`<name>:<id>`) of an existing world that is
/// not there (its plugin did not load, or created none): failed from the start, so the world
/// loads its saved chunks but generates none, and operators and `/plugins` are told like for a
/// generator that failed. `what` says why it is missing.
pub fn missing_generator(
    host: &PluginHost,
    world: &WorldInfo,
    generator: &str,
    what: String,
) -> Arc<dyn ChunkGenerator> {
    Arc::new(MissingGenerator {
        _failure: host.missing_generator(&world.dimension, generator, what),
        world: world.clone(),
    })
}

/// [`missing_generator`].
struct MissingGenerator {
    /// Clears the failure when the world is gone.
    _failure: MissingGeneratorGuard,
    world: WorldInfo,
}

impl std::fmt::Debug for MissingGenerator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MissingGenerator")
            .field("world", &self.world.dimension)
            .finish_non_exhaustive()
    }
}

impl ChunkGenerator for MissingGenerator {
    fn new_chunk(&self, pos: ChunkPos) -> ProtoChunk {
        ProtoChunk::empty(pos, &self.world)
    }

    fn generate(&self, _: ChunkStatus, _: &mut [ProtoChunk], _: &mut Neighbours<'_>) {}

    fn plugins_write_blocks(&self) -> bool {
        true
    }

    fn failed(&self) -> bool {
        true
    }
}
