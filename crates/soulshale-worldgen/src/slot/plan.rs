//! Any configured or placed feature on copies of chunks ([`FeaturePlanner`]): what it changes is
//! given as lists, and the copies with it, to go on from there. No world is touched.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use rustc_hash::{FxHashMap, FxHashSet};
use serde_json::Value;
use soulshale_base::jmath::MathOracle;
use soulshale_base::random::{DecorationRandom, LegacyRandom};
use soulshale_base::{BlockPos, ChunkPos, jcast};
use soulshale_chunk::slots::{self, BlockEntityData, GenerationState};
use soulshale_chunk::{Chunk, HeightmapKind};
use soulshale_data::block::BlockState;
use soulshale_data::ident::qualify;
use soulshale_data::names;
use soulshale_datapack::LoadedPacks;
use soulshale_nbt::{Compound, List, Tag};

use super::{InFlight, SharedTerrain, extra, lock, put, set_extra, stored_block, take};
use crate::anchor::WorldGenerationContext;
use crate::biome::BiomeRegistry;
use crate::feature::mobs::StructureMobs;
use crate::feature::region::FarBlocks;
use crate::feature::{
    FeatureContext, FeatureEnv, FeatureId, FeatureParser, PlacedFeatureId, WorldGenRegion,
    place_placed,
};
use crate::place::has_entry;
use crate::structure::StructureRegistry;
use crate::template::StructureTemplateManager;
use crate::{Error, ProtoChunk, RandomState, TerrainGenerator};

/// A feature to plan ([`FeaturePlanner::plan`]).
#[derive(Clone, Copy, Debug)]
pub struct FeatureRequest<'a> {
    /// Its id; without a namespace Vanilla's.
    pub feature: &'a str,
    /// A placed feature, else a configured one.
    pub placed: bool,
    /// The biome rule of a placed feature accepts every biome.
    pub any_biome: bool,
    /// Where it is placed, or where the placement rules of a placed feature start.
    pub origin: BlockPos,
    /// The seed of its random.
    pub seed: i64,
}

/// What a feature ([`FeaturePlanner::plan`]) or a structure ([`LaidStructure::place`]) did.
///
/// [`LaidStructure::place`]: super::LaidStructure::place
#[derive(Debug, Default)]
pub struct FeaturePlan {
    /// The 3×3 chunks around the origin as the feature left them; those a structure changed.
    pub chunks: Vec<slots::ProtoChunk>,
    /// Every block that is another one now, once.
    pub blocks: Vec<(BlockPos, BlockState)>,
    /// The block entities it created or gave new data.
    pub block_entities: Vec<BlockEntityData>,
    /// The entities it added, mobs with their start values.
    pub entities: Vec<Compound>,
}

/// Why a feature or structure could not be planned.
#[derive(Debug)]
pub enum PlanError {
    /// The data packs have no feature of that id.
    Unknown,
    /// Its definition does not parse.
    Invalid(Error),
    /// It asked for a chunk that is not there.
    OutOfReach,
}

/// What a world without a built-in generator gives its features.
#[derive(Debug)]
pub struct PlannerWorld {
    /// The data packs' biomes, in the order of the world's ids.
    pub biomes: Arc<BiomeRegistry>,
    /// The server's structure templates.
    pub templates: Arc<StructureTemplateManager>,
    /// The world's seed.
    pub seed: i64,
    /// `legacy_random_source` of its noise settings.
    pub legacy_random: bool,
    /// The lowest block and the height.
    pub min_y: i32,
    /// See [`Self::min_y`].
    pub height: i32,
    /// The sea level.
    pub sea_level: i32,
    /// Whether the dimension has sky light.
    pub has_sky_light: bool,
}

/// Plans the features of a world's data packs on copies of its chunks, on any thread. Each feature
/// is parsed at its first use and kept as long as the tables it is placed with.
pub struct FeaturePlanner {
    packs: Arc<LoadedPacks>,
    tables: Tables,
    /// A plan built the tables since [`Self::built_tables`].
    built: AtomicBool,
}

enum Tables {
    /// Those of the world's generator.
    Generator(SharedTerrain),
    /// Of a world without one, built at the first use.
    Own {
        world: PlannerWorld,
        built: Mutex<Option<Arc<OwnTables>>>,
        mobs: OnceLock<Arc<dyn StructureMobs>>,
    },
}

struct OwnTables {
    random_state: RandomState,
    java_math: OnceLock<Arc<dyn MathOracle>>,
    structures: StructureRegistry,
    parsed: ParsedFeatures,
}

/// The features planned so far, by id, kind and biome rule.
#[derive(Debug, Default)]
pub(crate) struct ParsedFeatures(Mutex<FxHashMap<(String, Kind), Arc<Parsed>>>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Kind {
    Configured,
    Placed { any_biome: bool },
}

/// A feature with what it is placed with.
#[derive(Debug)]
struct Parsed {
    env: FeatureEnv,
    root: Root,
}

#[derive(Clone, Copy, Debug)]
enum Root {
    Configured(FeatureId),
    Placed(PlacedFeatureId),
}

/// What features are parsed and placed with: of a generator or a world without one.
struct Environment<'a> {
    packs: &'a LoadedPacks,
    biomes: &'a BiomeRegistry,
    templates: &'a Arc<StructureTemplateManager>,
    random_state: &'a RandomState,
    java_math: &'a OnceLock<Arc<dyn MathOracle>>,
    context: WorldGenerationContext,
    sea_level: i32,
    has_sky_light: bool,
    structures: &'a StructureRegistry,
    parsed: &'a ParsedFeatures,
}

/// The area's chunks around those a feature or structure works on.
pub(super) struct Around<'f, 'c>(pub(super) &'f dyn Fn(ChunkPos) -> Option<&'c slots::ProtoChunk>);

impl FarBlocks for Around<'_, '_> {
    fn far_block(&self, pos: BlockPos) -> Option<BlockState> {
        (self.0)(pos.chunk()).map(|chunk| stored_block(chunk, pos))
    }
}

impl std::fmt::Debug for FeaturePlanner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let own = matches!(self.tables, Tables::Own { .. });
        f.debug_struct("FeaturePlanner")
            .field("own_tables", &own)
            .finish_non_exhaustive()
    }
}

impl FeaturePlanner {
    /// The planner of a world whose built-in generator is `terrain`, made from `packs`.
    pub fn for_generator(packs: Arc<LoadedPacks>, terrain: SharedTerrain) -> Self {
        Self {
            packs,
            tables: Tables::Generator(terrain),
            built: AtomicBool::new(false),
        }
    }

    /// The planner of a world without a built-in generator.
    pub fn without_generator(packs: Arc<LoadedPacks>, world: PlannerWorld) -> Self {
        Self {
            packs,
            tables: Tables::Own {
                world,
                built: Mutex::default(),
                mobs: OnceLock::new(),
            },
            built: AtomicBool::new(false),
        }
    }

    /// Gives the mobs features place their start values by the game's rules, once before the
    /// first plan. With a generator they are its structures' mobs' too.
    pub fn set_structure_mobs(&self, mobs: Arc<dyn StructureMobs>) {
        match &self.tables {
            Tables::Generator(terrain) => terrain.set_structure_mobs(mobs),
            Tables::Own { mobs: own, .. } => {
                let _ = own.set(mobs);
            }
        }
    }

    /// Whether a plan built the tables, which were not in memory, since the last call.
    pub fn built_tables(&self) -> bool {
        self.built.swap(false, Ordering::AcqRel)
    }

    /// Frees the tables of a world without a generator; a generator frees its own.
    pub fn release(&self) {
        if let Tables::Own { built, .. } = &self.tables {
            *lock(built) = None;
        }
    }

    /// Runs a feature on copies: `chunk` gives the finished chunks there are, at least the 3×3
    /// around the origin. It writes only into these and reads up to
    /// [`FAR_RADIUS`](crate::feature::region::FAR_RADIUS) chunks away. `None` when it was not
    /// placed. The chunks given stay as they are; the plan has their next version.
    ///
    /// Chunks that went through [`prepare`] save it the same work each time.
    pub fn plan<'c>(
        &self,
        request: &FeatureRequest<'_>,
        chunk: &dyn Fn(ChunkPos) -> Option<&'c slots::ProtoChunk>,
    ) -> Result<Option<FeaturePlan>, PlanError> {
        soulshale_base::fpenv::ensure_default();
        let mobs = match &self.tables {
            Tables::Generator(terrain) => terrain.0.structure_mobs.get(),
            Tables::Own { mobs, .. } => mobs.get(),
        };
        let mobs = mobs.map(|mobs| &**mobs);
        match &self.tables {
            Tables::Generator(terrain) => {
                if !terrain.is_built() {
                    self.built.store(true, Ordering::Release);
                }
                terrain
                    .get()
                    .environment(&self.packs)
                    .plan(request, chunk, mobs)
            }
            Tables::Own { world, built, .. } => {
                let tables = self.own_tables(world, built).map_err(PlanError::Invalid)?;
                Environment::of(&self.packs, world, &tables).plan(request, chunk, mobs)
            }
        }
    }

    fn own_tables(
        &self,
        world: &PlannerWorld,
        built: &Mutex<Option<Arc<OwnTables>>>,
    ) -> Result<Arc<OwnTables>, Error> {
        if let Some(tables) = &*lock(built) {
            return Ok(Arc::clone(tables));
        }
        // Not under the lock: a world's owner may plan too and would wait for this thread.
        soulshale_block::init(&self.packs);
        let tables = Arc::new(OwnTables {
            random_state: RandomState::new(&self.packs, world.seed, world.legacy_random)?,
            java_math: OnceLock::new(),
            structures: StructureRegistry::default(),
            parsed: ParsedFeatures::default(),
        });
        let tables = Arc::clone(lock(built).get_or_insert(tables));
        self.built.store(true, Ordering::Release);
        Ok(tables)
    }
}

impl TerrainGenerator {
    /// What features are planned with in the generator's world, made from `packs`.
    fn environment<'a>(&'a self, packs: &'a LoadedPacks) -> Environment<'a> {
        let env = &self.features().env;
        Environment {
            packs,
            biomes: self.biomes(),
            templates: self.templates(),
            random_state: self.random_state(),
            java_math: &env.java_math,
            context: env.context,
            sea_level: self.settings().sea_level,
            has_sky_light: self.has_sky_light(),
            structures: self.structures(),
            parsed: self.planned_features(),
        }
    }
}

impl<'a> Environment<'a> {
    fn of(packs: &'a LoadedPacks, world: &'a PlannerWorld, tables: &'a OwnTables) -> Self {
        Environment {
            packs,
            biomes: &world.biomes,
            templates: &world.templates,
            random_state: &tables.random_state,
            java_math: &tables.java_math,
            context: WorldGenerationContext::new(world.min_y, world.height, world.sea_level),
            sea_level: world.sea_level,
            has_sky_light: world.has_sky_light,
            structures: &tables.structures,
            parsed: &tables.parsed,
        }
    }

    /// The feature of `request`, parsed at its first use.
    fn parsed(&self, request: &FeatureRequest<'_>) -> Result<Arc<Parsed>, PlanError> {
        let kind = if request.placed {
            Kind::Placed {
                any_biome: request.any_biome,
            }
        } else {
            Kind::Configured
        };
        let key = (qualify(request.feature).into_owned(), kind);
        if let Some(parsed) = lock(&self.parsed.0).get(&key) {
            return Ok(Arc::clone(parsed));
        }
        let parsed = Arc::new(self.parse(&key.0, kind)?);
        let mut all = lock(&self.parsed.0);
        Ok(Arc::clone(all.entry(key).or_insert(parsed)))
    }

    fn parse(&self, name: &str, kind: Kind) -> Result<Parsed, PlanError> {
        let registry = match kind {
            Kind::Configured => names::registry::WORLDGEN_FEATURE,
            Kind::Placed { .. } => names::registry::WORLDGEN_PLACED_FEATURE,
        };
        if !has_entry(self.packs, registry, name) {
            return Err(PlanError::Unknown);
        }
        let mut parser = FeatureParser::new(self.packs, self.biomes).with_templates(self.templates);
        let id = Value::String(name.to_owned());
        let mut biome_feature_sets = Vec::new();
        let root = match kind {
            Kind::Configured => Root::Configured(parser.feature(&id).map_err(PlanError::Invalid)?),
            Kind::Placed { any_biome } => {
                let id = parser.placed(&id).map_err(PlanError::Invalid)?;
                for biome in self.biomes.all() {
                    let has = any_biome
                        || (biome.features(self.packs))
                            .and_then(|steps| lists(&parser, &steps, name))
                            .map_err(PlanError::Invalid)?;
                    biome_feature_sets
                        .push(has.then_some(id).into_iter().collect::<FxHashSet<_>>());
                }
                Root::Placed(id)
            }
        };
        let parsed = Arc::new(crate::feature::ParsedFeatures {
            registry: parser.finish(),
            biome_feature_sets,
            ..Default::default()
        });
        let env = FeatureEnv {
            java_math: self.java_math.clone(),
            ..FeatureEnv::new(parsed, self.context, self.random_state.seed())
        };
        Ok(Parsed { env, root })
    }

    fn plan<'c>(
        &self,
        request: &FeatureRequest<'_>,
        chunk: &dyn Fn(ChunkPos) -> Option<&'c slots::ProtoChunk>,
        mobs: Option<&dyn StructureMobs>,
    ) -> Result<Option<FeaturePlan>, PlanError> {
        let parsed = self.parsed(request)?;
        let center = request.origin.chunk();
        let before: Option<Vec<&slots::ProtoChunk>> = (0..9)
            .map(|i| ChunkPos::new(center.x + i % 3 - 1, center.z + i / 3 - 1))
            .map(chunk)
            .collect();
        let before = before.ok_or(PlanError::OutOfReach)?;
        let flight = InFlight::default();
        let job = flight.start();
        let mut protos: Vec<ProtoChunk> = before.iter().map(|c| take(c, &job)).collect();

        let around = Around(chunk);
        let mut region = WorldGenRegion::new(
            protos.iter_mut().collect(),
            1,
            1,
            self.random_state,
            self.sea_level,
        );
        region.set_generation_context(self.context);
        region.set_has_sky_light(self.has_sky_light);
        region.set_far_blocks(Some(&around));
        region.set_structure_mobs(mobs, self.structures);
        region.allow_missing_chunks();
        let mut random = DecorationRandom::legacy(LegacyRandom::new(request.seed));
        let mut ctx = FeatureContext {
            level: &mut region,
            env: &parsed.env,
            random: &mut random,
        };
        let placed = match parsed.root {
            Root::Configured(id) => ctx.place_feature(id, request.origin),
            Root::Placed(id) => place_placed(&mut ctx, id, request.origin, Some(id)),
        };
        if region.missed_chunk() {
            return Err(PlanError::OutOfReach);
        }
        drop(region);
        if !placed {
            return Ok(None);
        }
        let mut plan = FeaturePlan::default();
        for (before, proto) in before.into_iter().zip(protos) {
            plan.finish(before, proto);
        }
        Ok(Some(plan))
    }
}

/// Whether one of a biome's decoration `steps` lists the placed feature `name`.
fn lists(parser: &FeatureParser<'_>, steps: &[Value], name: &str) -> Result<bool, Error> {
    for step in steps {
        let listed = match step {
            Value::String(tag) if tag.starts_with('#') => parser
                .resolve_set(step, names::registry::WORLDGEN_PLACED_FEATURE)?
                .iter()
                .any(|id| id == name),
            Value::Array(features) => {
                (features.iter().filter_map(Value::as_str)).any(|id| qualify(id) == name)
            }
            one => one.as_str().is_some_and(|id| qualify(id) == name),
        };
        if listed {
            return Ok(true);
        }
    }
    Ok(false)
}

impl FeaturePlan {
    /// Adds the chunk a feature or structure left as `proto`, which was `before`.
    pub(super) fn finish(&mut self, before: &slots::ProtoChunk, mut proto: ProtoChunk) {
        // Where the block is the same one the world keeps its block entity: nothing is new.
        let kept: Vec<BlockPos> = (proto.block_entities().iter())
            .filter(|(pos, data)| {
                data.get("id").and_then(Tag::as_str) == Some("DUMMY")
                    && stored_block(before, **pos).block()
                        == proto.block(pos.x, pos.y, pos.z).block()
            })
            .map(|(&pos, _)| pos)
            .collect();
        for pos in kept {
            proto.remove_block_entity(pos);
        }
        if proto
            .exact_final_heightmap(HeightmapKind::WorldSurface)
            .is_none()
        {
            // Written past the heightmaps, as ores are.
            proto.finish_terrain();
        }
        let mut made: Vec<BlockPos> = proto.block_entities().keys().copied().collect();
        made.sort_unstable_by_key(|pos| (pos.y, pos.z, pos.x));
        let entities = proto.entities().to_vec();
        let mut chunk = before.clone();
        put(&mut chunk, proto);
        forget_additions(&mut chunk);
        changed_blocks(chunk.pos, &before.chunk, &chunk.chunk, &mut self.blocks);
        // As they are stored: placeholders have become block entities of their blocks.
        let stored = |pos| chunk.block_entities.iter().find(|data| data.pos == pos);
        self.block_entities
            .extend(made.into_iter().filter_map(stored).cloned());
        if !entities.is_empty() {
            let mut tags = extra(&chunk);
            let mut all = match tags.remove("entities") {
                Some(Tag::List(List(list))) => list,
                _ => Vec::new(),
            };
            all.extend(entities.iter().cloned().map(Tag::Compound));
            tags.insert("entities", Tag::List(List(all)));
            set_extra(&mut chunk, &tags);
            self.entities.extend(entities);
        }
        self.chunks.push(chunk);
    }
}

/// Works out ahead what every plan on this finished chunk needs (its heightmaps), which the chunk
/// then keeps; nothing the chunk is changes.
pub fn prepare(chunk: &mut slots::ProtoChunk) {
    if chunk.generation.is_some() {
        return;
    }
    let flight = InFlight::default();
    let mut proto = take(chunk, &flight.start());
    let _shared = proto.take_parts();
    chunk.generation = Some(GenerationState {
        heap_bytes: proto.state_heap_bytes(),
        state: Arc::new(proto),
    });
    // The state knows them now.
    chunk.plugin_writes = slots::PluginWrites::default();
}

/// Lets the next feature on `chunk` start without what the last one added, which `chunk` has.
fn forget_additions(chunk: &mut slots::ProtoChunk) {
    let state = chunk.generation.as_mut().map(|g| &mut g.state);
    let state = state.and_then(Arc::get_mut);
    if let Some(proto) = state.and_then(|state| state.downcast_mut::<ProtoChunk>()) {
        proto.forget_additions();
    }
}

/// The blocks that differ between two versions of the chunk at `pos`. Sections they share are
/// equal; not every write goes through the region, so nothing else tells.
fn changed_blocks(
    pos: ChunkPos,
    before: &Chunk,
    after: &Chunk,
    out: &mut Vec<(BlockPos, BlockState)>,
) {
    let (mut old, mut new) = ([0; 4096], [0; 4096]);
    let sections = before.sections().iter().zip(after.sections());
    for (index, (was, is)) in sections.enumerate() {
        if Arc::ptr_eq(was, is) {
            continue;
        }
        was.blocks().copy_to(&mut old);
        is.blocks().copy_to(&mut new);
        let min_y = before.min_y() + jcast::len(index) * 16;
        for (at, (_, &state)) in (old.iter().zip(&new).enumerate()).filter(|(_, (a, b))| a != b) {
            let at = jcast::len(at);
            let block = BlockPos::new(
                pos.min_block_x() + (at & 15),
                min_y + (at >> 8),
                pos.min_block_z() + (at >> 4 & 15),
            );
            out.push((block, BlockState(state)));
        }
    }
}
