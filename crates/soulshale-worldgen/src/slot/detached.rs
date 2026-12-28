//! [`VanillaChunkGenerator`] apart from its world ([`ChunkGenerator::detached`]): the same tables
//! or others (another seed's, or its own with a plugin's answers), with structure starts and dense
//! blocks of its own. The pieces of a start remember what they did while they were placed, so the
//! world's starts must not be used, and the world's dense blocks are for the chunks players wait
//! for.

use std::sync::{Arc, Mutex, Weak};

use soulshale_chunk::DensePool;
use soulshale_chunk::slots::{Apart, BuiltInChanges, ChunkGenerator, OwnTables, WorldInfo};

use super::{SharedTerrain, TerrainSlot, VanillaChunkGenerator, lock};
use crate::TerrainGenerator;
use crate::generator::TerrainMemo;

/// Most chunks whose blocks are dense at once in all areas of a world: about what the most areas
/// that work at the same time need. Beyond it a chunk is packed early, with the same blocks.
pub const DETACHED_DENSE_CHUNKS: usize = 256;

/// Builds the terrain generator of a world for another seed (`None`: the world's) and with other
/// changes of a plugin (`None`: the world's).
type Build = Arc<
    dyn Fn(Option<i64>, Option<&BuiltInChanges>) -> Result<TerrainGenerator, crate::Error>
        + Send
        + Sync,
>;

/// Other tables than the world's.
pub(super) struct OtherTables {
    build: Build,
    /// Those of other seeds, kept while a generator uses them.
    seeds: Mutex<Vec<(i64, Weak<TerrainSlot>)>>,
}

impl std::fmt::Debug for OtherTables {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OtherTables").finish_non_exhaustive()
    }
}

impl OtherTables {
    /// The tables of `seed`: those another generator uses, else new ones that the first step
    /// builds.
    fn of_seed(&self, seed: i64, world: &SharedTerrain) -> SharedTerrain {
        let mut seeds = lock(&self.seeds);
        seeds.retain(|(_, slot)| slot.strong_count() > 0);
        let used = seeds.iter().find(|(s, _)| *s == seed);
        if let Some(slot) = used.and_then(|(_, slot)| slot.upgrade()) {
            return SharedTerrain(slot);
        }
        let build = Arc::clone(&self.build);
        let terrain = SharedTerrain::deferred(move || build(Some(seed), None));
        terrain.share_structure_mobs(world);
        seeds.push((seed, Arc::downgrade(&terrain.0)));
        terrain
    }

    /// New tables like the world's that ask the plugin through `own`, built by the first step.
    fn own(&self, own: &OwnTables, world: &SharedTerrain) -> SharedTerrain {
        let (build, changes) = (Arc::clone(&self.build), own.changes.clone());
        let terrain = SharedTerrain::deferred(move || build(None, Some(&changes)));
        terrain.share_structure_mobs(world);
        if let Some(biomes) = &own.biomes {
            terrain.set_custom_biomes(Arc::clone(biomes));
        }
        terrain.take_searched(world);
        terrain
    }
}

impl SharedTerrain {
    fn share_structure_mobs(&self, world: &SharedTerrain) {
        if let Some(mobs) = world.0.structure_mobs.get() {
            self.set_structure_mobs(Arc::clone(mobs));
        }
    }

    /// Takes over what `world`, the same generator, has searched for: a search asks a plugin for
    /// the biomes of whole regions.
    fn take_searched(&self, world: &SharedTerrain) {
        let mut memo = TerrainMemo::clone(&world.0.memo.load());
        if let Some(generator) = world.current()
            && generator.custom_biomes().is_some() == self.0.custom_biomes.get().is_some()
        {
            memo.merge(generator.memo());
        }
        self.0.memo.store(Arc::new(memo));
    }
}

impl VanillaChunkGenerator {
    /// Lets the generator run apart from its world with another seed or with tables of its own:
    /// `build` makes the terrain generator of a seed (`None`: the world's) with a plugin's changes
    /// (`None`: the world's), otherwise as the world's. It must name nothing that belongs to the
    /// world itself (its memo, its place in `/locate`).
    #[must_use]
    pub fn with_other_tables(
        mut self,
        build: impl Fn(Option<i64>, Option<&BuiltInChanges>) -> Result<TerrainGenerator, crate::Error>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.others = Some(OtherTables {
            build: Arc::new(build),
            seeds: Mutex::default(),
        });
        self
    }

    /// [`ChunkGenerator::detached`].
    pub(super) fn apart(&self, apart: &Apart<'_>) -> Result<Arc<dyn ChunkGenerator>, &'static str> {
        let others = || {
            let others = self.others.as_ref();
            others.ok_or("this world's generator takes no other seed")
        };
        let seed = apart.seed.filter(|&seed| seed != self.world.seed);
        let mut world = self.world.clone();
        let terrain = match (seed, apart.own) {
            (Some(seed), _) => {
                world = WorldInfo { seed, ..world };
                others()?.of_seed(seed, &self.terrain)
            }
            (None, Some(own)) => others()?.own(own, &self.terrain),
            (None, None) => self.terrain.clone(),
        };
        let mut generator = Self::new(terrain, world);
        generator.structures = self.structures && apart.structures;
        generator.dense = Some(self.apart_dense());
        Ok(Arc::new(generator))
    }

    /// The dense blocks all generators apart from this one share.
    fn apart_dense(&self) -> Arc<DensePool> {
        let mut shared = lock(&self.apart_dense);
        shared.upgrade().unwrap_or_else(|| {
            let pool = DensePool::new(DETACHED_DENSE_CHUNKS);
            *shared = Arc::downgrade(&pool);
            pool
        })
    }
}
