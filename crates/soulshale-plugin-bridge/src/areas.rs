//! Chunks apart from a world for plugins ([`soulshale_plugin_host::areas`]): those the world's
//! generator makes [apart](ChunkGenerator::detached) from it, driven by a [`ChunkArea`], and
//! copies of loaded ones ([`copy`]); the features and structures plugins plan on either.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Weak};

use soulshale_abi::worldgen::{AreaSpec, area_flag, area_limits, area_status};
use soulshale_abi::{BlockPos, status};
use soulshale_base::ChunkPos;
use soulshale_chunk::slots::{
    Apart, BlockEntityData, ChunkGenerator, ChunkStatus, ProtoChunk, SavedTick, WorldInfo,
};
use soulshale_data::block::BlockState;
use soulshale_game::level::Level;
use soulshale_nbt::{Budget, Compound, List, Tag};
use soulshale_plugin_host::api::chunks::ChunkRead;
use soulshale_plugin_host::api::{Error, Result};
use soulshale_plugin_host::areas::{
    Area, AreaRequest, AreaSource, FeatureRequest, FeatureResult, LaidOut, Layout,
    StructurePlacing, StructureRequest,
};
use soulshale_world::area::ChunkArea;
use soulshale_world::chunks::{CheckpointChunk, ChunkCapture};
use soulshale_worldgen::slot::{self, FeaturePlan, FeaturePlanner, PlanError};

use crate::chunk_batch;

mod structures;

/// The generator of a loaded world, for the areas of plugins.
pub struct WorldAreas {
    generator: Arc<dyn ChunkGenerator>,
    seed: i64,
    /// Whether nobody plays on the server now.
    empty: Box<dyn Fn() -> bool + Send + Sync>,
    /// An area or a structure made the generator build tables it had released.
    rebuilt: Arc<AtomicBool>,
    planner: Option<Arc<FeaturePlanner>>,
}

impl std::fmt::Debug for WorldAreas {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorldAreas")
            .field("seed", &self.seed)
            .finish_non_exhaustive()
    }
}

impl WorldAreas {
    /// The areas of the world with this `generator` and `seed`; `empty` tells whether nobody is
    /// online.
    pub fn new(
        generator: Arc<dyn ChunkGenerator>,
        seed: i64,
        empty: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Self {
        WorldAreas {
            generator,
            seed,
            empty: Box::new(empty),
            rebuilt: Arc::default(),
            planner: None,
        }
    }

    /// Lets features run on the areas; without a planner they are refused.
    #[must_use]
    pub fn with_planner(mut self, planner: Option<Arc<FeaturePlanner>>) -> Self {
        self.planner = planner;
        self
    }
}

impl WorldAreas {
    fn shared(&self) -> Shared {
        Shared {
            world: Arc::downgrade(&self.generator),
            rebuilt: Arc::clone(&self.rebuilt),
        }
    }
}

impl AreaSource for WorldAreas {
    fn seed(&self) -> i64 {
        self.seed
    }

    fn calls_plugins(&self) -> bool {
        self.generator.calls_plugins()
    }

    fn own_tables(&self) -> bool {
        self.generator.own_tables_apart()
    }

    fn open(&self, request: &AreaRequest<'_>) -> Result<Box<dyn Area>> {
        let apart = Apart {
            seed: request.seed,
            structures: request.structures,
            plugin: request.plugin,
            own: None,
        };
        let generator = self
            .generator
            .detached(&apart)
            .map_err(|why| Error::new(area_status::WORLD_UNSUPPORTED, why))?;
        let [x, z] = request.min;
        let [width, depth] = request.size;
        Ok(Box::new(Work {
            chunks: Held::Generated(ChunkArea::new(
                generator,
                ChunkPos::new(x, z),
                (width, depth),
            )),
            planner: self.planner.as_ref().map(Arc::downgrade),
            // Other tables than the world's go with their last area.
            shares: (request.seed.is_none() && !self.own_tables()).then(|| self.shared()),
        }))
    }

    fn lay_out(&self, request: &StructureRequest<'_>) -> Result<(Layout, LaidOut)> {
        structures::lay_out(self, request)
    }

    /// An empty server released the tables, and nothing but an area needed them since.
    fn all_closed(&self) {
        let planned = self.planner.as_ref().filter(|p| p.built_tables());
        let rebuilt = self.rebuilt.swap(false, Ordering::AcqRel) || planned.is_some();
        if rebuilt && (self.empty)() {
            self.generator.release_memory();
            if let Some(planner) = &self.planner {
                planner.release();
            }
        }
    }
}

/// The world's generator whose tables an area or a structure uses.
struct Shared {
    /// Weak: an area keeps nothing of a world that is gone.
    world: Weak<dyn ChunkGenerator>,
    rebuilt: Arc<AtomicBool>,
}

impl Shared {
    /// The tables are about to be used: notes whether that builds them.
    fn used(&self) {
        if let Some(world) = self.world.upgrade()
            && !world.tables_in_memory()
        {
            self.rebuilt.store(true, Ordering::Release);
        }
    }
}

/// An area of a plugin.
struct Work {
    chunks: Held,
    shares: Option<Shared>,
    /// Weak as [`Shared::world`]; `None` in a world without data packs.
    planner: Option<Weak<FeaturePlanner>>,
}

/// The chunks of an area.
enum Held {
    Generated(ChunkArea),
    Copied(Copied),
}

/// Copies of loaded chunks.
struct Copied {
    /// The lowest chunk, and the chunks along X and Z.
    min: ChunkPos,
    size: (u32, u32),
    /// X outer, Z inner; each completed where it is first needed.
    chunks: Vec<LazyLock<ProtoChunk, Box<dyn FnOnce() -> ProtoChunk + Send>>>,
    /// Whether the block entities were copied too.
    contents: bool,
}

impl Copied {
    /// The place of a chunk in [`Self::chunks`].
    fn index(&self, pos: ChunkPos) -> Option<usize> {
        let (width, depth) = self.size;
        let x = u32::try_from(i64::from(pos.x) - i64::from(self.min.x)).ok()?;
        let z = u32::try_from(i64::from(pos.z) - i64::from(self.min.z)).ok()?;
        (x < width && z < depth).then_some((x * depth + z) as usize)
    }
}

impl Held {
    fn chunk(&self, pos: ChunkPos) -> Option<&ProtoChunk> {
        match self {
            Held::Generated(area) => area.chunk(pos),
            Held::Copied(copied) => Some(&*copied.chunks[copied.index(pos)?]),
        }
    }

    fn chunk_mut(&mut self, pos: ChunkPos) -> Option<&mut ProtoChunk> {
        match self {
            Held::Generated(area) => area.chunk_mut(pos),
            Held::Copied(copied) => {
                let index = copied.index(pos)?;
                Some(LazyLock::force_mut(&mut copied.chunks[index]))
            }
        }
    }
}

/// `area_copy`: a finished area with the loaded chunks of `spec` as they are now.
pub(crate) fn copy(level: &Level, spec: &AreaSpec) -> Result<Box<dyn Area>> {
    let contents = spec.flags & area_flag::BLOCK_ENTITIES != 0;
    let min = ChunkPos::new(spec.x, spec.z);
    let size = (spec.width, spec.depth);
    let places = (0..spec.width.cast_signed()).flat_map(|x| {
        (0..spec.depth.cast_signed()).map(move |z| ChunkPos::new(min.x + x, min.z + z))
    });
    if places.clone().any(|pos| level.chunks.chunk(pos).is_none()) {
        return Err(not_loaded());
    }
    if contents {
        let count = places
            .clone()
            .map(|pos| level.block_entities_to_capture(pos));
        if count.sum::<usize>() > area_limits::MAX_COPY_BLOCK_ENTITIES as usize {
            return Err(Error::new(
                status::LIMIT,
                "the chunks have more than 4096 block entities: copy fewer chunks at once",
            ));
        }
    }
    let info = Arc::new(level.chunks.info().clone());
    let copied = places.map(|pos| {
        let chunk = captured(level, pos, contents).ok_or_else(not_loaded)?;
        let info = Arc::clone(&info);
        let complete = move || completed(&chunk, contents, &info);
        Ok(LazyLock::new(Box::new(complete) as Box<_>))
    });
    Ok(Box::new(Work {
        chunks: Held::Copied(Copied {
            min,
            size,
            chunks: copied.collect::<Result<_>>()?,
            contents,
        }),
        shares: None,
        planner: level.feature_planner.as_ref().map(Arc::downgrade),
    }))
}

fn not_loaded() -> Error {
    Error::new(status::NOT_LOADED, "a chunk of the area is not loaded")
}

/// What the world's owner copies of a loaded chunk, `contents`: with its block entities, each of
/// which costs time here.
fn captured(level: &Level, pos: ChunkPos, contents: bool) -> Option<CheckpointChunk> {
    if !contents {
        return level.chunks.checkpoint(pos);
    }
    match level.capture_for_reader(pos) {
        ChunkCapture::Live(live) => Some(live),
        ChunkCapture::Stored { .. } => None,
    }
}

/// A captured chunk as an area holds it: its blocks, biomes and, with `contents`, block entities,
/// without what the world runs (ticks, entities) or stores besides.
fn completed(live: &CheckpointChunk, contents: bool, info: &WorldInfo) -> ProtoChunk {
    let mut chunk = ProtoChunk::empty(live.chunk().pos, info);
    chunk.status = ChunkStatus::Full;
    chunk.chunk = live.chunk().chunk.clone();
    chunk.chunk.pack_blocks();
    if contents {
        chunk.block_entities = live.block_entities().to_vec();
    }
    chunk
}

impl Work {
    /// What the plugin gets of a plan, whose chunks the area takes over unless it is a `discard`.
    fn take_over(&mut self, plan: FeaturePlan, discard: bool) -> Result<FeatureResult> {
        let result = FeatureResult {
            blocks: (plan.blocks.into_iter())
                .map(|(pos, state)| (block_pos(pos), state.0.into()))
                .collect(),
            block_entities: data_of(&plan.block_entities),
            entities: entity_bytes(plan.entities.into_iter().map(Tag::Compound).collect())?,
        };
        if !discard {
            for chunk in plan.chunks {
                if let Some(held) = self.chunks.chunk_mut(chunk.pos) {
                    *held = chunk;
                }
            }
        }
        Ok(result)
    }

    fn chunk(&self, x: i32, z: i32) -> Result<&ProtoChunk> {
        self.chunks.chunk(ChunkPos::new(x, z)).ok_or_else(outside)
    }
}

fn outside() -> Error {
    Error::invalid("the chunk is outside the area")
}

impl Area for Work {
    fn advance(&mut self) -> Result<()> {
        if let Some(shared) = &self.shares {
            shared.used();
        }
        let failed = |_| Error::new(status::ERROR, "the world's generator failed in the area");
        match &mut self.chunks {
            Held::Generated(area) => area.advance().map_err(failed),
            Held::Copied(_) => Ok(()),
        }
    }

    fn progress(&self) -> (u32, u32) {
        match &self.chunks {
            Held::Generated(area) => area.progress(),
            Held::Copied(copied) => {
                let all = copied.size.0 * copied.size.1;
                (all, all)
            }
        }
    }

    fn read(&self, read: &mut ChunkRead<'_>) -> Result<()> {
        if read.block_entities.is_some()
            && let Held::Copied(Copied {
                contents: false, ..
            }) = self.chunks
        {
            return Err(Error::new(
                status::NOT_LOADED,
                "the area was copied without its block entities",
            ));
        }
        let chunk = self.chunk(read.x, read.z)?;
        chunk_batch::read_blocks(&chunk.chunk, &mut read.sections).map_err(Error::code)?;
        if let Some(out) = &mut read.block_entities {
            // A populator may have replaced the block of one after its features.
            let mut list: Vec<_> = (chunk.block_entities.iter())
                .filter(|data| data.kind == block_entity_at(chunk, data.pos))
                .collect();
            list.sort_unstable_by_key(|data| (data.pos.y, data.pos.z, data.pos.x));
            out.extend(
                list.into_iter()
                    .filter_map(soulshale_game::level::stored_block_entity),
            );
        }
        Ok(())
    }

    fn updates(&self, x: i32, z: i32) -> Result<[Vec<BlockPos>; 3]> {
        let chunk = self.chunk(x, z)?;
        let ticks = |ticks: &[SavedTick]| ticks.iter().map(|tick| block_pos(tick.pos)).collect();
        Ok([
            chunk
                .post_processing
                .iter()
                .copied()
                .map(block_pos)
                .collect(),
            ticks(&chunk.block_ticks),
            ticks(&chunk.fluid_ticks),
        ])
    }

    fn entities(&self, x: i32, z: i32) -> Result<Vec<u8>> {
        entity_bytes(generated_entities(self.chunk(x, z)?))
    }

    fn feature(&mut self, request: &FeatureRequest<'_>) -> Result<FeatureResult> {
        let planner = self.planner.as_ref().ok_or_else(|| {
            Error::new(
                area_status::WORLD_UNSUPPORTED,
                "the world has no data packs",
            )
        })?;
        let planner = (planner.upgrade()).ok_or_else(|| Error::not_found("the world unloads"))?;
        let origin = request.origin;
        let origin = soulshale_base::BlockPos::new(origin.x, origin.y, origin.z);
        let center = origin.chunk();
        let around = (0..9).map(|i| ChunkPos::new(center.x + i % 3 - 1, center.z + i / 3 - 1));
        let mut blocks = 0..0;
        for pos in around.clone() {
            let chunk = &self.chunk(pos.x, pos.z)?.chunk;
            blocks = chunk.min_y()..chunk.min_y() + chunk.height().cast_signed();
        }
        if !blocks.contains(&origin.y) {
            return Err(Error::invalid("the origin is outside the world's height"));
        }
        for pos in around {
            slot::prepare_plans(self.chunks.chunk_mut(pos).ok_or_else(outside)?);
        }
        let wanted = slot::FeatureRequest {
            feature: request.feature,
            placed: request.placed,
            any_biome: request.any_biome,
            origin,
            seed: request.seed,
        };
        let plan = planner
            .plan(&wanted, &|pos| self.chunks.chunk(pos))
            .map_err(|e| refused(request.feature, &e))?;
        let Some(plan) = plan else {
            return Ok(FeatureResult {
                entities: entity_bytes(Vec::new())?,
                ..FeatureResult::default()
            });
        };
        self.take_over(plan, request.discard)
    }

    fn structure(&mut self, laid: LaidOut, placing: &StructurePlacing) -> Result<FeatureResult> {
        let plan = structures::place(&self.chunks, laid, placing)?;
        self.take_over(plan, placing.discard)
    }
}

/// Why a feature is not planned, for the plugin.
fn refused(feature: &str, why: &PlanError) -> Error {
    match why {
        PlanError::Unknown => Error::new(
            area_status::UNKNOWN_KEY,
            "the data packs have no such feature",
        ),
        PlanError::Invalid(e) => {
            log::warn!("A plugin's feature {feature} cannot be read: {e}");
            Error::new(status::ERROR, "the feature's definition cannot be read")
        }
        PlanError::OutOfReach => {
            Error::new(status::NOT_LOADED, "the feature reads beyond the area")
        }
    }
}

/// The saved data of block entities with their metadata.
fn data_of(list: &[BlockEntityData]) -> Vec<Compound> {
    (list.iter())
        .filter_map(soulshale_game::level::stored_block_entity)
        .collect()
}

/// Entities in the form of `area_entities`.
fn entity_bytes(mut entities: Vec<Tag>) -> Result<Vec<u8>> {
    entities.iter_mut().for_each(forget_uuids);
    let root = Compound::new().with("entities", Tag::List(List(entities)));
    let mut out = Vec::new();
    soulshale_nbt::write::write_named("", &root, &mut out)
        .map_err(|_| Error::new(status::ERROR, "cannot write entity NBT"))?;
    Ok(out)
}

/// The block entity type of the block at `pos` in `chunk`.
fn block_entity_at(chunk: &ProtoChunk, pos: soulshale_base::BlockPos) -> Option<u16> {
    let [x, z] = [pos.x, pos.z].map(|c| (c & 15).cast_unsigned());
    let state = chunk.chunk.block(x, pos.y, z)?;
    let kind = BlockState(state).block().info().block_entity;
    (kind != u16::MAX).then_some(kind)
}

fn block_pos(pos: soulshale_base::BlockPos) -> BlockPos {
    BlockPos {
        x: pos.x,
        y: pos.y,
        z: pos.z,
    }
}

/// The entities generation added to a chunk that never was live.
fn generated_entities(chunk: &ProtoChunk) -> Vec<Tag> {
    let Some(bytes) = &chunk.extra else {
        return Vec::new();
    };
    let mut budget = Budget::record(bytes.len());
    match soulshale_nbt::read::read_network(&mut &bytes[..], &mut budget) {
        Ok(Some(Tag::Compound(mut tags))) => match tags.remove("entities") {
            Some(Tag::List(List(list))) => list,
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// Removes the UUID of an entity and of those that ride it: an entity put into a world gets its
/// own, and an area may be put into it more than once.
fn forget_uuids(entity: &mut Tag) {
    let Tag::Compound(entity) = entity else {
        return;
    };
    entity.remove("UUID");
    if let Some(Tag::List(List(passengers))) = entity.get_mut("Passengers") {
        passengers.iter_mut().for_each(forget_uuids);
    }
}

#[cfg(test)]
mod sdk_tests;
