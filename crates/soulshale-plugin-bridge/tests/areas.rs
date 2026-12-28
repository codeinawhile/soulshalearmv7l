//! Areas (`soulshale_plugin::area`) through the SDK, the C ABI and the plugin host: worlds whose
//! generators are a plugin's or have its populators, and what fails or ends in an area. The
//! terrain is a stand-in; `soulshale-worldgen/tests/areas.rs` compares Vanilla's with the world's.
//! Structures are placed on Vanilla's; `soulshale-worldgen/tests/structure_plans.rs` compares them.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::Duration;

use soulshale_base::{BlockPos, ChunkPos};
use soulshale_chunk::slots::{
    Apart, BuiltInChanges, ChunkGenerator, ChunkGeneratorProvider, ChunkStatus, CustomBiomes,
    LayoutError, Neighbours, ProtoChunk, SavedTick, StructureLayout, WorldInfo,
};
use soulshale_data::block::ids;
use soulshale_plugin::abi::WorldHandle;
use soulshale_plugin::abi::slots::{GenStepMask, gen_stage, gen_step};
use soulshale_plugin::area::{Area, AreaChunks, AreaOptions, Placement, StructureStart};
use soulshale_plugin::chunk::{ChunkRead, ChunkSection, ChunkSections};
use soulshale_plugin::nbt::Nbt;
use soulshale_plugin::prelude::{ConcurrentPlugin, Load, Result};
use soulshale_plugin::slots::{self, GenChunkView, Population};
use soulshale_plugin::{Concurrent, Error, ErrorCode, World};
use soulshale_plugin_bridge::areas::WorldAreas;
use soulshale_plugin_bridge::chunk_generator::create_named;
use soulshale_plugin_bridge::with_populators;
use soulshale_plugin_host::areas::AreaSource;
use soulshale_plugin_host::{Handover, PluginHost, ServerHost, WorldTask, api};
use soulshale_worldgen::{DimensionSpec, TerrainGenerator, VanillaChunkGenerator};

/// From this chunk X on [`Lands`] fails.
const FAILS: i32 = 100;
/// The populator panics for this chunk X.
const PANICS: i32 = 500;

/// Instances of [`Lands`] that exist.
static INSTANCES: AtomicU32 = AtomicU32::new(0);

/// A plugin's generator: a floor of stone with a chest and a ridden cow on it.
struct Lands(GenStepMask);

impl Drop for Lands {
    fn drop(&mut self) {
        INSTANCES.fetch_sub(1, Ordering::SeqCst);
    }
}

impl slots::ChunkGenerator for Lands {
    fn steps(&self) -> GenStepMask {
        self.0
    }

    fn step(&self, step: u32, chunks: &mut [GenChunkView<'_>]) -> Result<()> {
        if step == gen_step::BIOMES {
            return Ok(());
        }
        for chunk in chunks {
            if chunk.x() >= FAILS {
                return Err(Error::msg("nothing here"));
            }
            let layer = chunk.width() * chunk.width();
            chunk.blocks()[..layer].fill(ids::STONE.default_state().0.into());
        }
        Ok(())
    }

    fn biomes_at(&self, cells: &[soulshale_plugin::BlockPos], out: &mut [u32]) -> Result<()> {
        out.fill(0);
        let fails = cells.iter().any(|cell| cell.x >= FAILS * 16);
        fails
            .then_some(())
            .map_or(Ok(()), |()| Err(Error::msg("no biome")))
    }

    fn populate(
        &self,
        chunks: &mut [GenChunkView<'_>],
        population: &mut Population<'_>,
    ) -> Result<()> {
        for chunk in chunks {
            let (w, corner) = (chunk.width(), 16 * chunk.radius() as usize);
            chunk.blocks()[w * w + corner * w + corner] = ids::CHEST.default_state().0.into();
            let (cx, cz) = (chunk.x(), chunk.z());
            let (x, z) = (cx * 16, cz * 16);
            population.block_entity(
                cx,
                cz,
                &format!("{{id:\"minecraft:chest\",x:{x},y:1,z:{z},LootTable:\"test:loot\"}}"),
            )?;
            let id = "UUID:[I;1,2,3,4]";
            population.entity(&format!(
                "{{id:\"minecraft:cow\",{id},Pos:[{x}.0d,1.0d,{z}.0d],\
                 Passengers:[{{id:\"minecraft:pig\",{id}}}]}}"
            ))?;
        }
        Ok(())
    }
}

struct Plugin;

impl ConcurrentPlugin for Plugin {
    fn load(_: &mut Load<Self, Concurrent>) -> Result<Self> {
        let lands = |built_in, plugin| {
            INSTANCES.fetch_add(1, Ordering::SeqCst);
            Lands(GenStepMask {
                size: soulshale_plugin::record_size::<GenStepMask>(),
                built_in,
                plugin,
            })
        };
        let own = gen_step::NOISE | gen_step::POPULATE;
        slots::Generator::named("lands")
            .block_entities()
            .areas()
            .register(move |_| Ok(Box::new(lands(0, own))))?;
        slots::Generator::named("closed")
            .register(move |_| Ok(Box::new(lands(0, gen_step::NOISE))))?;
        slots::Generator::named("biomes")
            .biomes_at()
            .areas()
            .register(move |_| Ok(Box::new(lands(gen_step::STRUCTURES, gen_step::BIOMES))))?;
        slots::Generator::named("closed_biomes")
            .biomes_at()
            .register(move |_| Ok(Box::new(lands(gen_step::STRUCTURES, gen_step::BIOMES))))?;
        slots::populator(gen_stage::AFTER_FEATURES, |_, chunks| {
            for chunk in chunks {
                assert!(chunk.x() != PANICS, "a populator's bug");
                let layer = chunk.width() * chunk.width();
                chunk.blocks()[2 * layer] = ids::GLASS.default_state().0.into();
            }
            Ok(())
        })?;
        Ok(Plugin)
    }
}

const MANIFEST: &str = r#"
id = "lands"
name = "lands"
version = "1.0.0"
api = "1.0"
library = "lands"
threading = "concurrent"
"#;

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Plugin>>()
}

/// A built-in generator: a floor with a mark and a tick.
struct BuiltIn {
    world: WorldInfo,
    biomes: OnceLock<Arc<dyn CustomBiomes>>,
    structures: bool,
    /// Its tables, as a server without players releases them.
    tables: Arc<AtomicBool>,
}

impl BuiltIn {
    fn new(world: &WorldInfo) -> BuiltIn {
        BuiltIn {
            world: world.clone(),
            biomes: OnceLock::new(),
            structures: true,
            tables: Arc::default(),
        }
    }
}

impl ChunkGenerator for BuiltIn {
    fn new_chunk(&self, pos: ChunkPos) -> ProtoChunk {
        ProtoChunk::empty(pos, &self.world)
    }

    fn generate(&self, status: ChunkStatus, targets: &mut [ProtoChunk], _: &mut Neighbours<'_>) {
        self.tables.store(true, Ordering::SeqCst);
        for target in targets {
            let ChunkPos { x, z } = target.pos;
            if status == ChunkStatus::StructureStarts
                && let Some(biomes) = self.biomes.get()
            {
                biomes.biomes(&[[x * 4, 0, z * 4]], &mut [0]);
            }
            if status == ChunkStatus::Terrain {
                let floor = [ids::DIRT, ids::BRICKS][usize::from(self.world.seed == 2)];
                target.chunk.set_block(0, 0, 0, floor.default_state().0);
                let pos = BlockPos::new(x * 16, 0, z * 16);
                target.post_processing.push(pos);
                target.fluid_ticks.push(SavedTick {
                    kind: 1,
                    pos: BlockPos::new(pos.x + 1, 0, pos.z),
                    delay: 5,
                    priority: 0,
                });
            }
            if status == ChunkStatus::Features && self.structures {
                (target.chunk).set_block(1, 0, 0, ids::OAK_PLANKS.default_state().0);
            }
        }
    }

    /// A box around the chunk's lowest corner, for which it asks for a biome.
    fn lay_out(
        &self,
        _: &str,
        chunk: ChunkPos,
        _: &str,
    ) -> std::result::Result<StructureLayout, LayoutError> {
        self.tables.store(true, Ordering::SeqCst);
        let ChunkPos { x, z } = chunk;
        if let Some(biomes) = self.biomes.get() {
            biomes.biomes(&[[x * 4, 0, z * 4]], &mut [0]);
        }
        let corner = BlockPos::new(x * 16, 0, z * 16);
        Ok(StructureLayout {
            pieces: 3,
            settles: true,
            bounds: (corner, corner),
            start: Box::new(()),
            keeps: None,
        })
    }

    fn detached(
        &self,
        apart: &Apart<'_>,
    ) -> std::result::Result<Arc<dyn ChunkGenerator>, &'static str> {
        Ok(Arc::new(BuiltIn {
            world: WorldInfo {
                seed: apart.seed.unwrap_or(self.world.seed),
                ..self.world.clone()
            },
            biomes: match apart.own {
                Some(own) => own
                    .biomes
                    .clone()
                    .map_or_else(OnceLock::new, OnceLock::from),
                None => self.biomes.clone(),
            },
            structures: apart.structures,
            tables: Arc::clone(&self.tables),
        }))
    }

    fn set_custom_biomes(&self, biomes: Arc<dyn CustomBiomes>) {
        let _ = self.biomes.set(biomes);
    }

    fn release_memory(&self) {
        self.tables.store(false, Ordering::SeqCst);
    }

    fn tables_in_memory(&self) -> bool {
        self.tables.load(Ordering::SeqCst)
    }
}

struct Provider;

impl ChunkGeneratorProvider for Provider {
    fn create(&self, world: &WorldInfo) -> std::result::Result<Arc<dyn ChunkGenerator>, String> {
        Ok(Arc::new(BuiltIn::new(world)))
    }

    fn create_with(
        &self,
        world: &WorldInfo,
        _: &BuiltInChanges,
    ) -> std::result::Result<Arc<dyn ChunkGenerator>, String> {
        self.create(world)
    }
}

fn info() -> WorldInfo {
    soulshale_chunk::facts::install_vanilla(&[], &[], 1);
    WorldInfo {
        dimension: "test:world".to_owned(),
        dir: std::env::temp_dir(),
        min_y: 0,
        height: 32,
        seed: 1,
        has_sky_light: true,
        biomes: vec!["minecraft:plains".to_owned()].into(),
        default_biome: 0,
        air: 0,
    }
}

/// A game server on which every world is loaded.
struct Server;

impl ServerHost for Server {
    fn spawn_background(&self, _: Box<dyn FnOnce() + Send>) {}
    fn shutdown(&self, _: &str) {}
    fn run_on_world(&self, _: u32, _: WorldTask) -> bool {
        false
    }
    fn plugin_disabled(&self, _: &str, _: u32) {}
    fn is_operator(&self, _: u128) -> bool {
        false
    }
    fn player_world(&self, _: u128) -> Option<u32> {
        None
    }
    fn handover(&self) -> Option<&dyn Handover> {
        None
    }
}

impl api::WorldHandles for Server {
    fn current_handle(&self, index: u32) -> Option<WorldHandle> {
        Some(handle(index))
    }
}

impl api::AdvancementsGlobal for Server {}
impl api::AiGlobal for Server {}
impl api::BackupsGlobal for Server {}
impl api::BedrockGlobal for Server {}
impl api::BlocksGlobal for Server {}
impl api::BossBarsGlobal for Server {}
impl api::ChunksGlobal for Server {}
impl api::ClientGlobal for Server {}
impl api::CommandsGlobal for Server {}
impl api::DataGlobal for Server {}
impl api::EntitiesGlobal for Server {}
impl api::HostingGlobal for Server {}
impl api::InventoriesGlobal for Server {}
impl api::ItemsGlobal for Server {}
impl api::MapsGlobal for Server {}
impl api::MenuStorageGlobal for Server {}
impl api::NetworkGlobal for Server {}
impl api::PlayersGlobal for Server {}
impl api::RecipesGlobal for Server {}
impl api::SchedulerGlobal for Server {}
impl api::ScoreboardGlobal for Server {}
impl api::ServerGlobal for Server {}
impl api::StructuresGlobal for Server {}
impl api::TranslationsGlobal for Server {}
impl api::TrimGlobal for Server {}
impl api::WorldsGlobal for Server {}

fn handle(index: u32) -> WorldHandle {
    WorldHandle {
        index,
        generation: 1,
    }
}

/// The plugin is linked into the test, so it loads once.
static HOST: LazyLock<PluginHost> = LazyLock::new(|| {
    let host = PluginHost::empty();
    let loaded = host.load_linked(MANIFEST, entry);
    // The SDK's panic hook writes to the plugin log: the reasons go to the test's output.
    std::panic::set_hook(Box::new(|why| println!("{why}")));
    loaded.expect("the plugin loads");
    host.set_area_places(8);
    host.set_server(Arc::new(Server));
    host
});

/// Loads a world with `generator` at an index of its own.
fn load(generator: &Arc<dyn ChunkGenerator>, empty: bool) -> World {
    static LAST: AtomicU32 = AtomicU32::new(0);
    let index = LAST.fetch_add(1, Ordering::SeqCst);
    let areas = WorldAreas::new(Arc::clone(generator), info().seed, move || empty);
    HOST.set_area_source(index, Arc::new(areas));
    World(handle(index))
}

fn named(name: &str) -> Arc<dyn ChunkGenerator> {
    let named = HOST.named_generator(name).expect("registered");
    create_named(&named, &info(), ("world", 1), "", &Provider).expect("a generator")
}

fn chunks(x: i32) -> AreaChunks {
    AreaChunks {
        x,
        z: -1,
        width: 2,
        depth: 1,
    }
}

fn generate(area: &mut Area, time: Duration) -> Result<()> {
    while !area.generate(time)?.finished() {}
    Ok(())
}

/// The area of `world` from chunk `x` on, finished.
fn finished(world: World, x: i32, options: AreaOptions) -> Result<Area> {
    let mut area = world.open_area(chunks(x), options)?;
    generate(&mut area, Duration::from_secs(1))?;
    Ok(area)
}

/// The blocks at (`x`, `y`, 0) of the area's chunk (`cx`, -1).
fn blocks<const N: usize>(area: &Area, cx: i32, at: [(i32, i32); N]) -> [u32; N] {
    let mut buf = ChunkSections::new();
    area.read_chunk(cx, -1, [0], ChunkRead::new(), &mut buf)
        .expect("a finished chunk");
    let section = buf.get(0).expect("section 0");
    at.map(|(x, y)| {
        section
            .block(ChunkSection::index(x, y, 0))
            .expect("a block")
            .0
    })
}

fn state(block: soulshale_data::block::BlockId) -> u32 {
    block.default_state().0.into()
}

#[test]
fn an_area_has_what_the_plugins_generator_makes() {
    let generator = named("lands");
    let world = load(&generator, false);
    let mut sliced = world.open_area(chunks(3), AreaOptions::new()).unwrap();
    let mut buf = ChunkSections::new();
    let early = sliced.read_chunk(3, -1, [0], ChunkRead::new(), &mut buf);
    assert_eq!(early.unwrap_err().code(), ErrorCode::WrongPhase);
    generate(&mut sliced, Duration::from_millis(1)).unwrap();
    let whole = finished(world, 3, AreaOptions::new()).unwrap();
    for area in [&sliced, &whole] {
        for cx in [3, 4] {
            let read = ChunkRead::new().block_entities();
            area.read_chunk(cx, -1, [0, 1], read, &mut buf).unwrap();
            let floor = buf.get(0).unwrap();
            assert_eq!(floor.block(0).unwrap().0, state(ids::STONE));
            assert_eq!(
                floor.block(ChunkSection::index(0, 1, 0)).unwrap().0,
                state(ids::CHEST)
            );
            let chests = buf.block_entities().unwrap();
            let [chest] = &chests[..] else {
                panic!("one chest, not {chests:?}");
            };
            assert_eq!(
                chest.get("id").and_then(Nbt::as_str),
                Some("minecraft:chest")
            );
            assert_eq!(
                chest.get("x").and_then(Nbt::as_i64),
                Some(i64::from(cx) * 16)
            );
            assert_eq!(
                chest.get("LootTable").and_then(Nbt::as_str),
                Some("test:loot")
            );

            let entities = area.entities(cx, -1).unwrap();
            let [cow] = &entities[..] else {
                panic!("one cow, not {entities:?}");
            };
            assert_eq!(cow.get("id").and_then(Nbt::as_str), Some("minecraft:cow"));
            assert!(cow.get("Pos").is_some() && cow.get("UUID").is_none());
            let riders = cow.get("Passengers").and_then(Nbt::as_list).unwrap();
            let pig = riders[0].as_compound().unwrap();
            assert!(pig.get("id").is_some() && pig.get("UUID").is_none());
        }
        for (cx, cz) in [(2, -1), (5, -1), (3, 0), (3, -2)] {
            let outside = area.read_chunk(cx, cz, [0], ChunkRead::new(), &mut buf);
            assert_eq!(outside.unwrap_err().code(), ErrorCode::InvalidArgument);
        }
        for (sections, read) in [([2], ChunkRead::new()), ([0], ChunkRead::new().load())] {
            let refused = area.read_chunk(3, -1, sections, read, &mut buf);
            assert_eq!(refused.unwrap_err().code(), ErrorCode::InvalidArgument);
        }
    }
    let seed = world.open_area(chunks(3), AreaOptions::new().seed(2));
    assert_eq!(seed.unwrap_err().code(), ErrorCode::WorldUnsupported);
    assert!(finished(world, 3, AreaOptions::new().seed(1)).is_ok());
}

#[test]
fn a_generator_that_did_not_allow_it_makes_no_areas() {
    let world = load(&named("closed"), false);
    let refused = world.open_area(chunks(0), AreaOptions::new());
    assert_eq!(refused.unwrap_err().code(), ErrorCode::WorldUnsupported);
}

#[test]
fn a_failing_step_ends_the_area_and_not_the_world() {
    let generator = named("lands");
    let world = load(&generator, false);
    let mut area = world.open_area(chunks(FAILS), AreaOptions::new()).unwrap();
    for _ in 0..2 {
        let failed = generate(&mut area, Duration::from_millis(100));
        assert_eq!(failed.unwrap_err().code(), ErrorCode::Other);
    }
    assert!(!generator.failed());
    let mut target = [generator.new_chunk(ChunkPos::new(0, 0))];
    generator.generate(
        ChunkStatus::Terrain,
        &mut target,
        &mut Neighbours::new(&mut []),
    );
    assert_eq!(
        target[0].chunk.block(0, 0, 0),
        Some(ids::STONE.default_state().0)
    );
    finished(world, 3, AreaOptions::new()).expect("the next area");
}

#[test]
fn a_failing_biomes_at_ends_the_areas_and_not_the_world() {
    let generator = named("biomes");
    let world = load(&generator, false);
    let mut area = world.open_area(chunks(FAILS), AreaOptions::new()).unwrap();
    let mut other = world.open_area(chunks(3), AreaOptions::new()).unwrap();
    let failed = generate(&mut area, Duration::from_millis(100));
    assert_eq!(failed.unwrap_err().code(), ErrorCode::Other);
    // It may have used what failed.
    let shares = generate(&mut other, Duration::from_millis(100));
    assert_eq!(shares.unwrap_err().code(), ErrorCode::Other);
    finished(world, 3, AreaOptions::new()).expect("the next area has new tables");

    assert!(!generator.failed());
    let starts = |x| {
        let mut target = [generator.new_chunk(ChunkPos::new(x, 0))];
        generator.generate(
            ChunkStatus::StructureStarts,
            &mut target,
            &mut Neighbours::new(&mut []),
        );
        generator.failed()
    };
    assert!(!starts(0));
    assert!(starts(FAILS), "the world's own failure stops it as always");
}

#[test]
fn an_area_has_what_the_populators_add() {
    let built_in: Arc<dyn ChunkGenerator> = Arc::new(BuiltIn::new(&info()));
    let generator = with_populators(built_in, &info(), ("world", 1), HOST.chunk_populators());
    assert!(WorldAreas::new(Arc::clone(&generator), 1, || false).calls_plugins());
    let world = load(&generator, false);
    let places = [(0, 0), (1, 0), (0, 2)];
    let area = finished(world, 7, AreaOptions::new()).unwrap();
    let [dirt, planks, glass] = [ids::DIRT, ids::OAK_PLANKS, ids::GLASS].map(state);
    assert_eq!(blocks(&area, 8, places), [dirt, planks, glass]);
    let other = AreaOptions::new().seed(2).without_structures();
    let area = finished(world, 7, other).unwrap();
    assert_eq!(blocks(&area, 8, places), [state(ids::BRICKS), 0, glass]);

    let updates = area.updates(8, -1).unwrap();
    let at = |list: &[soulshale_plugin::BlockPos]| {
        list.iter().map(|p| (p.x, p.y, p.z)).collect::<Vec<_>>()
    };
    assert_eq!(at(&updates.marks), [(128, 0, -16)]);
    assert_eq!(at(&updates.fluid_ticks), [(129, 0, -16)]);
    assert_eq!(at(&updates.block_ticks), at(&[]));
}

#[test]
fn an_unloaded_world_keeps_nothing_for_its_areas() {
    /// Set in the process that counts the instances alone.
    const CHILD: &str = "SOULSHALE_AREAS_UNLOAD";
    alone(
        CHILD,
        "an_unloaded_world_keeps_nothing_for_its_areas",
        || {
            let generator = named("lands");
            let world = load(&generator, false);
            let mut open = world.open_area(chunks(0), AreaOptions::new()).unwrap();
            open.generate(Duration::from_millis(1)).unwrap();
            let done = finished(world, 0, AreaOptions::new()).unwrap();
            assert_eq!(INSTANCES.load(Ordering::SeqCst), 1);

            // A structure's start keeps the tables it was laid out with, and so the instance.
            let biomes = named("biomes");
            let other = load(&biomes, false);
            let start = other.structure_start("a", (0, 0)).unwrap();
            HOST.close_areas(other.0.index);
            drop(biomes);
            assert_eq!(INSTANCES.load(Ordering::SeqCst), 1);
            let gone = other.structure_start("a", (0, 0));
            assert_eq!(gone.unwrap_err().code(), ErrorCode::NotFound);
            drop(start);
            HOST.close_areas(world.0.index);
            drop(generator);
            assert_eq!(INSTANCES.load(Ordering::SeqCst), 0, "the instance is gone");
            let gone = open.generate(Duration::from_millis(1));
            assert_eq!(gone.unwrap_err().code(), ErrorCode::NotFound);
            assert_eq!(done.updates(0, -1).unwrap_err().code(), ErrorCode::NotFound);
            let closed = world.open_area(chunks(0), AreaOptions::new());
            assert_eq!(closed.unwrap_err().code(), ErrorCode::NotFound);
        },
    );
}

#[test]
fn a_populator_that_panics_stops_neither_area_nor_world() {
    /// Set in the process whose plugin is disabled.
    const CHILD: &str = "SOULSHALE_AREAS_PANIC";
    alone(
        CHILD,
        "a_populator_that_panics_stops_neither_area_nor_world",
        || {
            let built_in: Arc<dyn ChunkGenerator> = Arc::new(BuiltIn::new(&info()));
            let generator =
                with_populators(built_in, &info(), ("world", 1), HOST.chunk_populators());
            let world = load(&generator, false);
            let mut area = world.open_area(chunks(PANICS), AreaOptions::new()).unwrap();
            // The plugin that panicked is also the one that generates, so it loses its area.
            let _ = generate(&mut area, Duration::from_secs(1));
            assert!(!generator.failed());
            let mut target = [generator.new_chunk(ChunkPos::new(0, 0))];
            for status in [ChunkStatus::Terrain, ChunkStatus::Features] {
                generator.generate(status, &mut target, &mut Neighbours::new(&mut []));
            }
            let made = [(0, 0), (1, 0)].map(|(x, y)| target[0].chunk.block(x, y, 0).map(u32::from));
            assert_eq!(made, [ids::DIRT, ids::OAK_PLANKS].map(|b| Some(state(b))));
        },
    );
}

#[test]
fn an_empty_server_releases_what_only_areas_needed() {
    for empty in [true, false] {
        let generator: Arc<dyn ChunkGenerator> = Arc::new(BuiltIn::new(&info()));
        let world = load(&generator, empty);
        let first = finished(world, 0, AreaOptions::new()).unwrap();
        let second = finished(world, 0, AreaOptions::new()).unwrap();
        drop(first);
        assert!(generator.tables_in_memory(), "an area is still open");
        drop(second);
        assert_eq!(generator.tables_in_memory(), !empty);

        // Tables that were there before stay.
        generator.generate(ChunkStatus::Biomes, &mut [], &mut Neighbours::new(&mut []));
        drop(finished(world, 0, AreaOptions::new()).unwrap());
        assert!(generator.tables_in_memory());
    }
}

#[test]
fn structures_are_laid_out_by_the_built_in_parts() {
    let failure = |generator: &Arc<dyn ChunkGenerator>, x| {
        let laid = load(generator, false).structure_start("minecraft:any", (x, 0));
        laid.map(|start| start.pieces()).map_err(|e| e.code())
    };
    // One without such parts, and one whose answers they need but may not have here.
    for name in ["lands", "closed", "closed_biomes"] {
        let refused = failure(&named(name), 0);
        assert_eq!(refused, Err(ErrorCode::WorldUnsupported), "{name}");
    }
    let biomes = named("biomes");
    assert_eq!(failure(&biomes, 0), Ok(3));
    assert_eq!(failure(&biomes, FAILS), Err(ErrorCode::Other));
    assert_eq!(failure(&biomes, 0), Ok(3), "with new tables");
    assert!(!biomes.failed());

    let built_in: Arc<dyn ChunkGenerator> = Arc::new(BuiltIn::new(&info()));
    let populated = with_populators(built_in, &info(), ("world", 1), HOST.chunk_populators());
    let start = load(&populated, false).structure_start("minecraft:any", (-1, 2));
    let start = start.unwrap();
    let corner = start.bounds().min;
    assert_eq!([corner.x, corner.y, corner.z], [-16, 0, 32]);
    assert!(start.settles());

    // Its tables go with it on an empty server.
    let generator: Arc<dyn ChunkGenerator> = Arc::new(BuiltIn::new(&info()));
    let world = load(&generator, true);
    let start = world.structure_start("minecraft:any", (0, 0)).unwrap();
    drop(finished(world, 0, AreaOptions::new()).unwrap());
    assert!(generator.tables_in_memory(), "the structure needs them");
    drop(start);
    assert!(!generator.tables_in_memory());
}

/// An overworld with Vanilla's data pack (extracted into `$SOULSHALE_CACHE`, default
/// `<workspace>/target/vanilla-cache`).
fn overworld() -> Arc<dyn ChunkGenerator> {
    let cache = std::env::var_os("SOULSHALE_CACHE").map_or_else(
        || std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/vanilla-cache"),
        std::path::PathBuf::from,
    );
    let jar = std::env::var_os("SOULSHALE_SERVER_JAR").map(std::path::PathBuf::from);
    let pack = soulshale_datapack::vanilla::ensure_vanilla_pack(&cache, jar.as_deref());
    let packs = soulshale_datapack::load(&[pack.expect("Vanilla data pack").as_path()]);
    let packs = packs.expect("load Vanilla data pack");
    let tag = |name| packs.tag_ids("minecraft:block", name).expect("block tag");
    soulshale_chunk::facts::install_vanilla(
        &tag("minecraft:blocks_motion_in_heightmap"),
        &tag("minecraft:blocks_motion_in_heightmap_no_leaves"),
        1,
    );
    soulshale_block::init(&packs);
    let spec = DimensionSpec {
        noise_settings: "minecraft:overworld",
        biome_source: &serde_json::json!({
            "type": "minecraft:multi_noise", "preset": "minecraft:overworld",
        }),
        min_y: -64,
        height: 384,
        has_sky_light: true,
    };
    let terrain = TerrainGenerator::new(&packs, spec, 372).expect("a generator");
    let biomes = terrain.biomes();
    let world = WorldInfo {
        dimension: "minecraft:overworld".to_owned(),
        dir: std::env::temp_dir(),
        min_y: -64,
        height: 384,
        seed: 372,
        has_sky_light: true,
        default_biome: biomes.id_of("minecraft:plains").expect("plains"),
        biomes: biomes.all().iter().map(|b| b.name.clone()).collect(),
        air: 0,
    };
    Arc::new(VanillaChunkGenerator::new(terrain, world))
}

/// The blocks of a plan, to compare.
fn placed(plan: &Placement) -> Vec<([i32; 3], u32)> {
    let plain = |(pos, state): &(soulshale_plugin::BlockPos, soulshale_plugin::BlockState)| {
        ([pos.x, pos.y, pos.z], state.0)
    };
    plan.blocks.iter().map(plain).collect()
}

/// Where the containers of a plan are.
fn containers(plan: &Placement) -> Vec<[i64; 3]> {
    let at = |data: &soulshale_plugin::nbt::Compound| {
        ["x", "y", "z"].map(|key| data.get(key).and_then(Nbt::as_i64).expect("a position"))
    };
    plan.block_entities.iter().map(at).collect()
}

#[test]
fn a_plugin_places_structures_on_an_area() {
    alone(
        "SOULSHALE_AREAS_STRUCTURES",
        "a_plugin_places_structures_on_an_area",
        // The other tests give the whole process blocks without Vanilla's tags.
        structures_on_an_area,
    );
}

fn structures_on_an_area() {
    let generator = overworld();
    let world = load(&generator, false);
    let other_world = load(&generator, false);
    let portal = || {
        world
            .structure_start("minecraft:ruined_portal", (0, 0))
            .unwrap()
    };
    let temple = || world.structure_start("desert_pyramid", (-2, 2)).unwrap();
    let around = |start: &StructureStart| {
        let mut area = world.open_area(start.chunks(), AreaOptions::new()).unwrap();
        generate(&mut area, Duration::from_secs(1)).unwrap();
        area
    };
    let code = |refused: Result<Placement>| refused.expect_err("refused").code();

    let start = portal();
    let bounds = start.bounds();
    assert_eq!((start.pieces(), start.settles()), (1, false));
    let mut area = around(&start);
    let plan = area.structure(start.discard(), 5, 0).unwrap();
    assert_ne!(plan.blocks, []);
    let [chest] = &plan.block_entities[..] else {
        panic!("one chest, not {:?}", plan.block_entities);
    };
    assert!(chest.get("LootTable").is_some());
    let again = area.structure(portal(), 5, 0).unwrap();
    assert_eq!(placed(&again), placed(&plan), "the first one was discarded");
    let there = area.structure(portal(), 5, 0).unwrap();
    assert!(there.blocks.len() < plan.blocks.len(), "it is there");
    let moved = area.structure(portal(), 5, 60).unwrap();
    let up = containers(&plan)
        .into_iter()
        .map(|[x, y, z]| [x, y + 60, z]);
    assert_eq!(containers(&moved), up.collect::<Vec<_>>());
    for (offset, expected) in [
        (319 - bounds.min.y, None),
        (320 - bounds.min.y, Some(ErrorCode::InvalidArgument)),
        (-64 - bounds.max.y, None),
        (-65 - bounds.max.y, Some(ErrorCode::InvalidArgument)),
        (i32::MAX, Some(ErrorCode::InvalidArgument)),
        (i32::MIN, Some(ErrorCode::InvalidArgument)),
    ] {
        let result = area.structure(portal().discard(), 5, offset);
        assert_eq!(result.err().map(|e| e.code()), expected, "{offset}");
    }

    // Another world's start, one whose box is elsewhere, and one that settles with an offset.
    let foreign = other_world.structure_start("minecraft:ruined_portal", (0, 0));
    let refused = area.structure(foreign.unwrap(), 5, 0);
    assert_eq!(code(refused), ErrorCode::InvalidArgument);
    assert_eq!(
        code(area.structure(temple(), 5, 0)),
        ErrorCode::InvalidArgument
    );
    let start = temple();
    assert!(start.settles());
    let mut area = around(&start);
    assert_eq!(
        code(area.structure(start, 5, 1)),
        ErrorCode::InvalidArgument
    );
    let plan = area.structure(temple().discard(), 5, 0).unwrap();
    assert!(plan.block_entities.len() >= 4, "its chests");

    // Without the lists the area has the same.
    area.place_structure(temple(), 5, 0).unwrap();
    let mut buf = ChunkSections::new();
    for ([x, y, z], state) in placed(&plan) {
        area.read_chunk(x >> 4, z >> 4, [y >> 4], ChunkRead::new(), &mut buf)
            .unwrap();
        let index = ChunkSection::index(x & 15, y & 15, z & 15);
        let block = buf.get(y >> 4).and_then(|section| section.block(index));
        assert_eq!(block.map(|b| b.0), Some(state));
    }

    let refused = |structure, chunk| {
        let start = world.structure_start(structure, chunk);
        start.expect_err("refused").code()
    };
    assert_eq!(refused("minecraft:hut", (0, 0)), ErrorCode::UnknownKey);
    assert_eq!(refused("igloo", (i32::MAX, 0)), ErrorCode::InvalidArgument);
    assert_eq!(
        refused("monument", (0, 0)),
        ErrorCode::CannotStart,
        "no ocean"
    );

    // The world unloads between the two steps.
    let start = temple();
    HOST.close_areas(world.0.index);
    assert_eq!(code(area.structure(start, 5, 0)), ErrorCode::NotFound);
}

/// Runs `check` in a process of its own: this test named `name` again, with `child` set.
fn alone(child: &str, name: &str, check: impl FnOnce()) {
    if std::env::var_os(child).is_some() {
        check();
        println!("{child} done");
        return;
    }
    let output = Command::new(std::env::current_exe().expect("this test"))
        .args(["--exact", name, "--nocapture"])
        .env(child, "1")
        .output()
        .expect("the test runs again");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && text.contains(&format!("{child} done")),
        "{text}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
