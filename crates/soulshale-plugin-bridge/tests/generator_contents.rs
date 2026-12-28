//! What a plugin's generator leaves in its chunks besides the blocks: a block entity for every
//! block that has one, the biomes of its biome step under its own terrain, and nothing copied
//! for chunks its populate step has nothing to do for. A plugin written with the SDK runs
//! through the plugin host, the generator adapter and the chunk runtime.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test: a failed step fails it"
)]

#[path = "../../soulshale-worldgen/tests/common/mod.rs"]
mod common;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use soulshale_base::{BlockPos, ChunkPos};
use soulshale_chunk::light::ChunkLight;
use soulshale_chunk::slots::{
    BuiltInChanges, ChunkGenerator, ChunkGeneratorProvider, LightEngine, Neighbours, NullCodec,
    NullStore, ProtoChunk, WorldInfo,
};
use soulshale_data::block::{BlockState, ids};
use soulshale_plugin::Concurrent;
use soulshale_plugin::abi::slots::{GenStepMask, gen_step};
use soulshale_plugin::prelude::{ConcurrentPlugin, Load, Result};
use soulshale_plugin::slots::{self, GenChunkView};
use soulshale_plugin_bridge::chunk_generator::create_named;
use soulshale_plugin_host::PluginHost;
use soulshale_world::chunks::{ChunkSettings, ChunkSlots, Chunks, InlineExecutor};
use soulshale_worldgen::generator::FlatSettings;
use soulshale_worldgen::{SharedTerrain, TerrainGenerator, VanillaChunkGenerator};

const OWN: u32 = gen_step::BIOMES | gen_step::NOISE | gen_step::POPULATE;

/// The generators: (name, built-in steps, own steps).
const GENERATORS: [(&str, u32, u32); 3] = [
    // Everything its own.
    ("own", 0, OWN),
    // Its biomes and a hook after the built-in terrain.
    ("hooks", gen_step::NOISE | gen_step::SURFACE, OWN),
    // Its biomes alone, without any terrain.
    ("void", 0, gen_step::BIOMES),
];

/// The chunks whose area each generator's populate step saw.
static POPULATED: Mutex<BTreeSet<(i32, i32)>> = Mutex::new(BTreeSet::new());

struct Generator(GenStepMask);

/// The populate step has something to do for these chunks.
fn populates(x: i32) -> bool {
    x.rem_euclid(3) == 1
}

impl slots::ChunkGenerator for Generator {
    fn steps(&self) -> GenStepMask {
        self.0
    }

    fn step(&self, step: u32, chunks: &mut [GenChunkView<'_>]) -> Result<()> {
        for chunk in chunks {
            let (x, z, w) = (chunk.x(), chunk.z(), chunk.width());
            if step == gen_step::BIOMES {
                chunk.parts().1.fill(biome(x));
                continue;
            }
            // The noise step puts a chest and a sign into the chunk, the populate step a barrel
            // into it and one into the chunk east of it.
            let mut put = |x: usize, z: usize, state: BlockState| {
                chunk.blocks()[(100 * w + z) * w + x] = u32::from(state.0);
            };
            if step == gen_step::NOISE {
                put(1, 2, ids::CHEST.default_state());
                put(3, 2, ids::OAK_SIGN.default_state());
            } else {
                POPULATED.lock().unwrap().insert((x, z));
                put(16 + 5, 16 + 2, ids::BARREL.default_state());
                put(32 + 7, 16 + 2, ids::BARREL.default_state());
            }
        }
        Ok(())
    }

    fn populates(&self, chunk_x: i32, _chunk_z: i32) -> Result<bool> {
        Ok(populates(chunk_x))
    }
}

/// Stripes of two biomes, one chunk wide.
fn biome(x: i32) -> u32 {
    3 + x.rem_euclid(2).unsigned_abs()
}

struct Contents;

impl ConcurrentPlugin for Contents {
    fn load(_load: &mut Load<Self, Concurrent>) -> Result<Self> {
        for (name, built_in, plugin) in GENERATORS {
            slots::Generator::named(name)
                .populates()
                .register(move |_| {
                    Ok(Box::new(Generator(GenStepMask {
                        size: soulshale_plugin::record_size::<GenStepMask>(),
                        built_in,
                        plugin,
                    })))
                })?;
        }
        Ok(Contents)
    }
}

const MANIFEST: &str = r#"
id = "contents"
name = "contents"
version = "1.0.0"
api = "1.0"
library = "contents"
threading = "concurrent"
"#;

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Contents>>()
}

struct BuiltIn(SharedTerrain);

impl ChunkGeneratorProvider for BuiltIn {
    fn create(&self, world: &WorldInfo) -> std::result::Result<Arc<dyn ChunkGenerator>, String> {
        Ok(Arc::new(VanillaChunkGenerator::new(
            self.0.clone(),
            world.clone(),
        )))
    }

    fn create_with(
        &self,
        world: &WorldInfo,
        _: &BuiltInChanges,
    ) -> std::result::Result<Arc<dyn ChunkGenerator>, String> {
        self.create(world)
    }
}

struct NoLight;

impl LightEngine for NoLight {
    fn initialize_light(&self, _: &mut [ProtoChunk]) {}
    fn light_chunks(&self, _: &mut [ProtoChunk], _: &mut Neighbours<'_>) {}
    fn relight(&self, _: &[BlockPos], _: &Neighbours<'_>) -> Vec<(ChunkPos, ChunkLight)> {
        Vec::new()
    }
}

fn area() -> impl Iterator<Item = ChunkPos> {
    (0..5).flat_map(|x| (0..3).map(move |z| ChunkPos::new(x, z)))
}

fn generated(info: &WorldInfo, generator: Arc<dyn ChunkGenerator>) -> Chunks {
    let slots = ChunkSlots {
        store: Arc::new(NullStore),
        codec: Arc::new(NullCodec),
        generator,
        light: Arc::new(NoLight),
        executor: Arc::new(InlineExecutor),
    };
    let mut chunks = Chunks::new(info.clone(), ChunkSettings::default(), slots);
    for pos in area() {
        chunks.add_ticket(pos, 31);
    }
    for _ in 0..50 {
        chunks.tick();
        chunks.end_tick();
    }
    chunks
}

/// The per-block biomes of all chunks, in sections of `area`.
fn biomes(chunks: &Chunks) -> Vec<u16> {
    let mut out = Vec::new();
    for pos in area() {
        let chunk = chunks.chunk(pos).expect("a finished chunk");
        for section in chunk.chunk.biome_sections() {
            let mut values = [0; 4096];
            section.biomes().copy_to(&mut values);
            out.extend(values);
        }
    }
    out
}

#[test]
fn chunks_of_plugin_generators_keep_biomes_and_get_block_entities() {
    let host = PluginHost::empty();
    host.load_linked(MANIFEST, entry).expect("the plugin loads");
    let packs = common::packs();
    let templates = soulshale_worldgen::template::StructureTemplateManager::new(packs);
    let parts = soulshale_worldgen::parts::SharedParts::new(Arc::new(templates));
    let settings = FlatSettings::classic();
    let flat = TerrainGenerator::flat_with_parts(packs, &settings, -64, 384, true, 372, &parts)
        .expect("flat generator");
    let info = WorldInfo {
        dimension: "minecraft:overworld".to_owned(),
        dir: std::env::temp_dir(),
        min_y: -64,
        height: 384,
        seed: 372,
        has_sky_light: true,
        default_biome: flat.biomes().id_of("minecraft:plains").unwrap(),
        biomes: flat.biomes().all().iter().map(|b| b.name.clone()).collect(),
        air: 0,
    };
    let built_in = BuiltIn(flat.into());
    let kind = |block: soulshale_data::block::BlockId| block.info().block_entity;
    let mut zoomed = Vec::new();
    for (name, ..) in GENERATORS {
        let named = host.named_generator(name).expect("registered");
        let generator = create_named(&named, &info, ("world", 1), "", &built_in).unwrap();
        POPULATED.lock().unwrap().clear();
        let chunks = generated(&info, generator);
        assert_eq!(host.generator_failures().len(), 0, "{name}");
        zoomed.push(biomes(&chunks));
        if name == "void" {
            continue;
        }
        let populated = POPULATED.lock().unwrap();
        assert!(!populated.is_empty() && populated.iter().all(|&(x, _)| populates(x)));
        for pos in area() {
            let chunk = chunks.chunk(pos).expect("a finished chunk");
            let mut tiles: Vec<_> = chunk
                .block_entities
                .iter()
                .map(|tile| (tile.pos.x & 15, tile.pos.y, tile.pos.z & 15, tile.kind))
                .collect();
            tiles.sort_unstable();
            let mut expected = vec![
                (1, 36, 2, Some(kind(ids::CHEST))),
                (3, 36, 2, Some(kind(ids::OAK_SIGN))),
            ];
            if populates(pos.x) {
                expected.push((5, 36, 2, Some(kind(ids::BARREL))));
            }
            if populates(pos.x - 1) {
                expected.push((7, 36, 2, Some(kind(ids::BARREL))));
            }
            assert_eq!(tiles, expected, "{name} {pos:?}");
        }
    }
    // The built-in terrain zooms the biomes as Vanilla does: the plugin's terrain gets the same.
    assert!(zoomed[1].contains(&3) && zoomed[1].contains(&4));
    assert!(zoomed[0] == zoomed[1], "the biomes of its own terrain");
    assert!(zoomed[2] == zoomed[1], "the biomes without terrain");
}
