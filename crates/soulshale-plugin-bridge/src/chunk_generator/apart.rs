//! A plugin's generator [apart](ChunkGenerator::detached) from its world: the same instance, whose
//! failures end the areas instead of the world.
//!
//! What the built-in parts ask the plugin for (biomes at single cells, density functions, factors
//! of features) goes into their tables. An area therefore never uses the world's when there is
//! such an answer: the areas of a world share tables of their own, and a failed answer ends them
//! and nothing else.

use std::sync::{Arc, Mutex, PoisonError, Weak};

use soulshale_base::ChunkPos;
use soulshale_chunk::slots::{
    Apart, BuiltInChanges, ChunkGenerator, CustomBiomes, LayoutError, OwnTables, PluginDensity,
    StructureLayout, WorldInfo,
};
use soulshale_plugin_host::{ForArea, GeneratorInstance};

use super::PluginGenerator;
use super::answers::{DensityFromPlugin, FeatureFactorsFromPlugin, cell_biomes};

/// What the built-in parts of a plugin generator ask it for and keep.
pub(super) struct Answers {
    /// As the world's generator has them.
    changes: BuiltInChanges,
    /// The functions behind [`BuiltInChanges::densities`], in the same order.
    densities: Vec<Arc<soulshale_plugin_host::PluginDensity>>,
    /// Whether they ask for its biomes.
    biomes: bool,
    /// The tables of the areas there are.
    tables: Mutex<Weak<AreaTables>>,
}

/// The built-in parts with tables of their own, for the areas of one world.
struct AreaTables {
    built_in: Arc<dyn ChunkGenerator>,
    /// Where failed answers go: they end every area that uses the tables.
    calls: Arc<ForArea>,
}

/// Where the failures of a generator apart from its world go.
pub(super) struct AreaCalls {
    /// Those of its steps.
    pub(super) steps: ForArea,
    tables: Option<Arc<AreaTables>>,
}

impl AreaCalls {
    pub(super) fn failed(&self) -> bool {
        self.steps.failed() || self.tables.as_ref().is_some_and(|t| t.calls.failed())
    }
}

impl Answers {
    /// `None` when the built-in parts ask the plugin for nothing.
    pub(super) fn new(
        changes: BuiltInChanges,
        densities: Vec<Arc<soulshale_plugin_host::PluginDensity>>,
        biomes: bool,
    ) -> Option<Answers> {
        let asks = biomes || !densities.is_empty() || changes.feature_factors.is_some();
        asks.then(|| Answers {
            changes,
            densities,
            biomes,
            tables: Mutex::default(),
        })
    }

    /// The tables the areas of `generator`'s world share: those in use, else new ones, whose
    /// answers are asked for by `plugin`. Failed ones are not used again.
    fn tables(
        &self,
        generator: &PluginGenerator,
        built_in: &dyn ChunkGenerator,
        plugin: &str,
    ) -> Result<Arc<AreaTables>, &'static str> {
        let mut shared = self.tables.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(tables) = shared.upgrade().filter(|t| !t.calls.failed()) {
            return Ok(tables);
        }
        let calls = Arc::new(ForArea::new(plugin));
        let (instance, world) = (&generator.inner, &generator.world);
        let mut changes = self.changes.clone();
        for (density, function) in changes.densities.iter_mut().zip(&self.densities) {
            *density = PluginDensity {
                source: Arc::new(DensityFromPlugin(
                    Arc::clone(function),
                    Some(Arc::clone(&calls)),
                )),
                ..density.clone()
            };
        }
        if changes.feature_factors.is_some() {
            let factors = FeatureFactorsFromPlugin(Arc::clone(instance), Some(Arc::clone(&calls)));
            changes.feature_factors = Some(Arc::new(factors));
        }
        let biomes = self.biomes.then(|| {
            Arc::new(AreaBiomes {
                instance: Arc::clone(instance),
                world: world.clone(),
                calls: Arc::clone(&calls),
            }) as Arc<dyn CustomBiomes>
        });
        let tables = Arc::new(AreaTables {
            built_in: built_in.detached(&Apart {
                seed: None,
                structures: true,
                plugin,
                own: Some(&OwnTables { changes, biomes }),
            })?,
            calls,
        });
        *shared = Arc::downgrade(&tables);
        Ok(tables)
    }
}

/// Why a plugin's generator without the flag takes no part.
const CLOSED: &str = "the world's plugin generator makes no chunks apart from it";

impl PluginGenerator {
    /// [`ChunkGenerator::detached`]: the same instance, as it opted in
    /// ([`GeneratorInstance::takes_areas`]). A second one for another seed of the same world is
    /// nothing generators expect.
    pub(super) fn apart(&self, apart: &Apart<'_>) -> Result<Arc<dyn ChunkGenerator>, &'static str> {
        if !self.inner.takes_areas() {
            return Err(CLOSED);
        }
        if apart.seed.is_some_and(|seed| seed != self.world.seed) {
            return Err("a plugin's generator takes no other seed than its world's");
        }
        let (built_in, tables) = match (&self.built_in, &self.answers) {
            (Some(built_in), Some(answers)) => {
                let tables = answers.tables(self, &**built_in, apart.plugin)?;
                (Some(tables.built_in.detached(apart)?), Some(tables))
            }
            (Some(built_in), None) => (Some(built_in.detached(apart)?), None),
            (None, _) => (None, None),
        };
        Ok(Arc::new(PluginGenerator {
            inner: Arc::clone(&self.inner),
            world: self.world.clone(),
            zoom_seed: self.zoom_seed,
            built_in,
            answers: None,
            area: Some(AreaCalls {
                steps: ForArea::new(apart.plugin),
                tables,
            }),
        }))
    }

    /// [`ChunkGenerator::lay_out`] by the built-in parts. Only where they ask the plugin for
    /// biomes or heights it takes part, with the tables of areas and so by their rules.
    pub(super) fn lay_out_apart(
        &self,
        structure: &str,
        chunk: ChunkPos,
        plugin: &str,
    ) -> Result<StructureLayout, LayoutError> {
        let built_in = self.built_in.as_ref().ok_or(LayoutError::Unsupported(
            "the world's plugin generator has no built-in parts to lay out structures",
        ))?;
        let Some(answers) = &self.answers else {
            return built_in.lay_out(structure, chunk, plugin);
        };
        if !self.inner.takes_areas() {
            return Err(LayoutError::Unsupported(CLOSED));
        }
        let tables = answers.tables(self, &**built_in, plugin);
        let tables = tables.map_err(LayoutError::Unsupported)?;
        let laid = tables.built_in.lay_out(structure, chunk, plugin);
        if tables.calls.failed() {
            return Err(LayoutError::Failed);
        }
        Ok(StructureLayout {
            keeps: Some(tables),
            ..laid?
        })
    }
}

/// The plugin's biomes for the tables of areas.
struct AreaBiomes {
    instance: Arc<GeneratorInstance>,
    world: WorldInfo,
    calls: Arc<ForArea>,
}

impl std::fmt::Debug for AreaBiomes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AreaBiomes")
    }
}

impl CustomBiomes for AreaBiomes {
    fn biomes(&self, quarts: &[[i32; 3]], out: &mut [u16]) {
        cell_biomes(&self.instance, &self.world, Some(&self.calls), quarts, out);
    }
}
