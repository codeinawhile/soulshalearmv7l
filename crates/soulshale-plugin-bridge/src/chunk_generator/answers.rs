//! What the built-in parts of a plugin generator's world ask the plugin for.

use std::sync::{Arc, Weak};

use soulshale_abi as abi;
use soulshale_base::ChunkPos;
use soulshale_chunk::slots::{CustomBiomes, DensitySource, FeatureFactors, WorldInfo};
use soulshale_plugin_host::{ForArea, GeneratorInstance, PluginDensity};

use super::{PluginGenerator, valid_biome};

/// The plugin's biomes for the built-in parts of its world ([`PluginGenerator::share_biomes`]);
/// weak, as the world's terrain generator (`/locate`) may outlive the plugin's instance.
pub(super) struct PluginBiomes(pub(super) Weak<PluginGenerator>);

impl std::fmt::Debug for PluginBiomes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PluginBiomes")
    }
}

impl CustomBiomes for PluginBiomes {
    fn biomes(&self, quarts: &[[i32; 3]], out: &mut [u16]) {
        match self.0.upgrade() {
            Some(generator) => {
                cell_biomes(&generator.inner, &generator.world, None, quarts, out);
            }
            None => out.fill(0),
        }
    }
}

/// The biomes of the cells `quarts` a plugin's generator answers (the world's default biome where
/// it has none or failed); `area` as for [`GeneratorInstance::run`].
pub(super) fn cell_biomes(
    instance: &GeneratorInstance,
    world: &WorldInfo,
    area: Option<&ForArea>,
    quarts: &[[i32; 3]],
    out: &mut [u16],
) {
    out.fill(world.default_biome);
    let positions: Vec<abi::BlockPos> = quarts
        .iter()
        .map(|&[x, y, z]| abi::BlockPos {
            x: x << 2,
            y: y << 2,
            z: z << 2,
        })
        .collect();
    let mut ids = vec![u32::from(world.default_biome); positions.len()];
    if !instance.biomes_at(area, &positions, &mut ids) {
        return;
    }
    let count = world.biomes.len();
    for (o, id) in out.iter_mut().zip(ids) {
        if let Some(id) = valid_biome(id, count) {
            *o = id;
        }
    }
}

/// A plugin density function as the built-in generator samples it, for the world or for areas.
#[derive(Debug)]
pub(super) struct DensityFromPlugin(
    pub(super) Arc<PluginDensity>,
    pub(super) Option<Arc<ForArea>>,
);

impl DensitySource for DensityFromPlugin {
    fn sample(&self, min: [i32; 3], step: [i32; 3], count: [i32; 3], out: &mut [f32]) {
        let count = count.map(|c| u32::try_from(c).unwrap_or(0));
        let grid = abi::slots::DensityGrid {
            size: abi::size_of::<abi::slots::DensityGrid>(),
            min_x: min[0],
            min_y: min[1],
            min_z: min[2],
            step_x: step[0],
            step_y: step[1],
            step_z: step[2],
            count_x: count[0],
            count_y: count[1],
            count_z: count[2],
        };
        if !self.0.sample(self.1.as_deref(), &grid, out) {
            // The generator failed and its step is dropped: values within the bounds keep
            // the rest of the step well-defined until then.
            out.fill(self.0.bounds().0);
        }
    }

    fn failed(&self) -> bool {
        match &self.1 {
            Some(area) => area.failed(),
            None => self.0.failed(),
        }
    }
}

/// The per-chunk factors of a plugin generator's feature rules, for the world or for areas.
#[derive(Debug)]
pub(super) struct FeatureFactorsFromPlugin(
    pub(super) Arc<GeneratorInstance>,
    pub(super) Option<Arc<ForArea>>,
);

impl FeatureFactors for FeatureFactorsFromPlugin {
    fn factors(&self, chunk: ChunkPos, out: &mut [f32]) {
        // A failed generator drops its step: the factors left in `out` are never used.
        let _ = (self.0).feature_factors(self.1.as_deref(), chunk.x, chunk.z, out);
    }
}
