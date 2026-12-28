//! Chunks generated apart from the world ([`ChunkArea`] on [`ChunkGenerator::detached`]): the
//! blocks of the chunk runtime in Vanilla's order, the same every time, and nothing of it left
//! in the world's generator. Every area here runs on a thread with the 2 MiB stack a plugin's
//! own thread has by default.

mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};
use soulshale_base::{BlockPos, ChunkPos};
use soulshale_chunk::light::ChunkLight;
use soulshale_chunk::slots::{
    Apart, ChunkGenerator, LightEngine, Neighbours, NullCodec, NullStore, OwnTables, ProtoChunk,
    WorldInfo,
};
use soulshale_world::area::ChunkArea;
use soulshale_world::chunks::{ChunkSettings, ChunkSlots, Chunks, InlineExecutor};
use soulshale_worldgen::parts::SharedParts;
use soulshale_worldgen::template::StructureTemplateManager;
use soulshale_worldgen::{
    DimensionSpec, FlatSettings, SharedTerrain, TerrainGenerator, VanillaChunkGenerator,
};

const SEED: i64 = 372;

struct NoLight;

impl LightEngine for NoLight {
    fn initialize_light(&self, _: &mut [ProtoChunk]) {}
    fn light_chunks(&self, _: &mut [ProtoChunk], _: &mut Neighbours<'_>) {}
    fn relight(&self, _: &[BlockPos], _: &Neighbours<'_>) -> Vec<(ChunkPos, ChunkLight)> {
        Vec::new()
    }
}

/// The noise settings, biome source, lowest block and height of a dimension.
fn dimension(name: &str) -> (&'static str, Value, i32, i32) {
    let preset = |p: &str| json!({"type": "minecraft:multi_noise", "preset": p});
    match name {
        "overworld" => (
            "minecraft:overworld",
            preset("minecraft:overworld"),
            -64,
            384,
        ),
        "the_nether" => ("minecraft:nether", preset("minecraft:nether"), 0, 256),
        _ => (
            "minecraft:end",
            json!({"type": "minecraft:the_end"}),
            0,
            256,
        ),
    }
}

fn terrain(name: &str, seed: i64) -> TerrainGenerator {
    let (noise_settings, source, min_y, height) = dimension(name);
    let spec = DimensionSpec {
        noise_settings,
        biome_source: &source,
        min_y,
        height,
        has_sky_light: name == "overworld",
    };
    TerrainGenerator::new(common::packs(), spec, seed).expect("generator")
}

/// A flat world on data packs: its own layers with the features of its biome or without.
fn flat(features: bool) -> TerrainGenerator {
    let settings = FlatSettings {
        features,
        lakes: features,
        ..FlatSettings::classic()
    };
    let packs = common::packs();
    let parts = SharedParts::new(Arc::new(StructureTemplateManager::new(packs)));
    TerrainGenerator::flat_with_parts(packs, &settings, -64, 384, true, SEED, &parts)
        .expect("generator")
}

fn world(name: &str, terrain: &TerrainGenerator, seed: i64) -> WorldInfo {
    let (_, _, min_y, height) = dimension(name);
    let biomes = terrain.biomes();
    WorldInfo {
        dimension: format!("minecraft:{name}"),
        dir: std::env::temp_dir(),
        min_y,
        height: height.cast_unsigned(),
        seed,
        has_sky_light: name == "overworld",
        default_biome: biomes.id_of("minecraft:plains").expect("plains"),
        biomes: biomes.all().iter().map(|b| b.name.clone()).collect(),
        air: 0,
    }
}

/// The world generator of a dimension.
fn live(name: &str, seed: i64) -> VanillaChunkGenerator {
    let terrain = terrain(name, seed);
    let info = world(name, &terrain, seed);
    let name = name.to_owned();
    VanillaChunkGenerator::new(terrain, info)
        .with_other_tables(move |other, _| Ok(self::terrain(&name, other.unwrap_or(seed))))
}

const APART: Apart<'static> = Apart {
    seed: None,
    structures: true,
    plugin: "test",
    own: None,
};

/// The finished area of `size` chunks from `min`, made on a 2 MiB thread.
fn generated(live: &dyn ChunkGenerator, apart: &Apart<'_>, min: ChunkPos, size: u32) -> ChunkArea {
    let generator = live.detached(apart).expect("can run apart");
    let work = move || {
        let mut area = ChunkArea::new(generator, min, (size, size));
        while !area.finished() {
            area.advance().expect("does not fail");
        }
        area
    };
    let thread = thread::Builder::new().stack_size(2 << 20);
    thread.spawn(work).unwrap().join().expect("no overflow")
}

/// The chunks around `min` through the chunk runtime in Vanilla's order.
fn runtime(generator: Arc<dyn ChunkGenerator>, info: &WorldInfo, min: ChunkPos, n: i32) -> Chunks {
    let slots = ChunkSlots {
        store: Arc::new(NullStore),
        codec: Arc::new(NullCodec),
        generator,
        light: Arc::new(NoLight),
        executor: Arc::new(InlineExecutor),
    };
    let mut chunks = Chunks::new(info.clone(), ChunkSettings::default(), slots);
    for pos in square(min, n) {
        chunks.add_ticket(pos, 31);
    }
    for _ in 0..80 {
        chunks.tick();
        chunks.end_tick();
    }
    chunks
}

fn square(min: ChunkPos, n: i32) -> impl Iterator<Item = ChunkPos> {
    (0..n).flat_map(move |x| (0..n).map(move |z| ChunkPos::new(min.x + x, min.z + z)))
}

/// The blocks that differ between two chunks.
fn differences(a: &ProtoChunk, b: &ProtoChunk) -> usize {
    let (min_y, top) = (
        a.chunk.min_y(),
        a.chunk.min_y() + a.chunk.height().cast_signed(),
    );
    (min_y..top)
        .flat_map(|y| (0..256).map(move |i| (i & 15, y, i >> 4)))
        .filter(|&(x, y, z)| a.chunk.block(x, y, z) != b.chunk.block(x, y, z))
        .count()
}

/// Everything an area gives of its chunks is equal.
fn assert_same(a: &ChunkArea, b: &ChunkArea, min: ChunkPos, size: u32) {
    for pos in square(min, size.cast_signed()) {
        let (a, b) = (a.chunk(pos).expect("in a"), b.chunk(pos).expect("in b"));
        assert_eq!(differences(a, b), 0, "{pos:?}");
        let mut tiles = [a.block_entities.clone(), b.block_entities.clone()];
        for tiles in &mut tiles {
            tiles.sort_by_key(|tile| tile.pos);
        }
        assert_eq!(tiles[0], tiles[1], "{pos:?}");
        assert_eq!(a.block_ticks, b.block_ticks, "{pos:?}");
        assert_eq!(a.fluid_ticks, b.fluid_ticks, "{pos:?}");
        assert_eq!(a.post_processing, b.post_processing, "{pos:?}");
        assert_eq!(a.extra, b.extra, "{pos:?}");
    }
}

/// Checks an area of `live` against the runtime and against itself. The runtime decorates the
/// chunks around the area in an order of its own, so only what lies two chunks inside must be
/// equal.
fn check(live: VanillaChunkGenerator, name: &str, min: ChunkPos, size: u32) {
    let info = world(name, &live.generator(), SEED);
    let live = Arc::new(live);
    let area = generated(&*live, &APART, min, size);
    assert_eq!(
        live.generator().dense_pool().live(),
        0,
        "its own dense pool"
    );
    assert_eq!(live.jobs_in_flight(), (0, 0));
    assert_same(&area, &generated(&*live, &APART, min, size), min, size);

    let n = size.cast_signed();
    // After the areas: the pieces of the world's starts are as nobody had placed them.
    let chunks = runtime(live, &info, min, n);
    let mut differ = 0;
    for pos in square(min, n) {
        let full = chunks.chunk(pos).expect("full");
        let found = differences(area.chunk(pos).expect("in the area"), full);
        let inside = |c: i32, min: i32| (min + 2..min + n - 2).contains(&c);
        if inside(pos.x, min.x) && inside(pos.z, min.z) {
            assert_eq!(found, 0, "{name} {pos:?}");
        }
        differ += found;
    }
    println!("{name}: {differ} blocks at the area's edge differ from the runtime's");
}

#[test]
fn overworld_areas_equal_the_runtime() {
    check(
        live("overworld", SEED),
        "overworld",
        ChunkPos::new(100, 100),
        8,
    );
}

#[test]
fn nether_areas_equal_the_runtime() {
    check(
        live("the_nether", SEED),
        "the_nether",
        ChunkPos::new(10, -9),
        7,
    );
}

#[test]
fn end_areas_equal_the_runtime() {
    check(live("the_end", SEED), "the_end", ChunkPos::new(-3, -3), 7);
}

#[test]
fn flat_areas_equal_the_runtime() {
    for features in [true, false] {
        let terrain = flat(features);
        let info = world("overworld", &terrain, SEED);
        let live = VanillaChunkGenerator::new(terrain, info);
        check(live, "overworld", ChunkPos::new(0, 0), 6);
    }
}

/// Another seed gives the chunks of a world with that seed; its tables go with the last area.
#[test]
fn another_seed_is_the_world_of_that_seed() {
    let min = ChunkPos::new(5, 5);
    let (here, there) = (live("overworld", SEED), live("overworld", 99));
    let apart = Apart {
        seed: Some(99),
        ..APART
    };
    let area = generated(&here, &apart, min, 2);
    assert_same(&area, &generated(&there, &APART, min, 2), min, 2);
    assert_ne!(
        area.chunk(min).map(|c| c.chunk.block(0, 40, 0)),
        None,
        "a chunk of the area"
    );
    let own = generated(&here, &APART, min, 2);
    let same =
        square(min, 2).all(|p| differences(area.chunk(p).unwrap(), own.chunk(p).unwrap()) == 0);
    assert!(!same, "the other seed changes something");
    // Without a way to build other seeds there is none.
    let terrain = SharedTerrain::from(terrain("overworld", SEED));
    let info = world("overworld", &terrain.get(), SEED);
    assert!(
        VanillaChunkGenerator::new(terrain, info)
            .detached(&apart)
            .is_err()
    );
}

/// Tables of its own, as for a plugin's generator, make the world's blocks.
#[test]
fn own_tables_make_the_same_blocks() {
    let min = ChunkPos::new(-20, 31);
    let live = live("overworld", SEED);
    let own = OwnTables::default();
    let apart = Apart {
        own: Some(&own),
        ..APART
    };
    let area = generated(&live, &apart, min, 3);
    assert_same(&area, &generated(&live, &APART, min, 3), min, 3);
}

/// Every structure found in `side` × `side` chunks around the origin of a dimension is placed in
/// an area, on a 2 MiB stack, the same twice; without structures none is.
fn check_structures(name: &str, side: i32, expected: usize) {
    /// Threads that share the work.
    const THREADS: usize = 8;
    let live = &live(name, SEED);
    let terrain = &live.generator();
    let find = move |part: usize| {
        let mut sites = BTreeMap::new();
        for x in (-side / 2..side / 2).skip(part).step_by(THREADS) {
            for z in -side / 2..side / 2 {
                let mut proto = terrain.new_chunk(ChunkPos::new(x, z));
                terrain.generate_structure_starts(std::slice::from_mut(&mut proto));
                for (structure, _) in proto.structure_starts() {
                    let name = &terrain.structures().structure(*structure).name;
                    sites.entry(name.clone()).or_insert((x, z));
                }
            }
        }
        sites
    };
    let sites: Vec<BTreeMap<_, _>> = thread::scope(|scope| {
        let parts: Vec<_> = (0..THREADS).map(|n| scope.spawn(move || find(n))).collect();
        parts.into_iter().map(|part| part.join().unwrap()).collect()
    });
    let sites: BTreeMap<String, (i32, i32)> = sites.into_iter().flatten().collect();
    println!("{name}: {:?}", sites.keys());
    assert!(sites.len() >= expected, "{name}: {} kinds", sites.len());
    let check = |structure: &str, pos: ChunkPos| {
        let area = generated(live, &APART, pos, 1);
        assert_same(&area, &generated(live, &APART, pos, 1), pos, 1);
        let bare = Apart {
            structures: false,
            ..APART
        };
        let bare = generated(live, &bare, pos, 1);
        let starts = |area: &ChunkArea| {
            let extra = area.chunk(pos).and_then(|c| c.extra.clone()).expect("tags");
            let name = structure.as_bytes();
            extra.windows(name.len()).any(|w| w == name)
        };
        assert!(starts(&area), "{structure} at {pos:?}");
        assert!(!starts(&bare), "{structure} at {pos:?}");
    };
    let next = &Mutex::new(sites.into_iter());
    thread::scope(|scope| {
        for _ in 0..THREADS {
            scope.spawn(|| {
                loop {
                    let site = next.lock().unwrap().next();
                    let Some((structure, (x, z))) = site else {
                        return;
                    };
                    check(&structure, ChunkPos::new(x, z));
                }
            });
        }
    });
}

#[test]
fn overworld_structures_fit_a_small_stack() {
    check_structures("overworld", 400, 20);
}

#[test]
fn nether_structures_fit_a_small_stack() {
    check_structures("the_nether", 100, 3);
}

#[test]
fn end_structures_fit_a_small_stack() {
    check_structures("the_end", 200, 1);
}
