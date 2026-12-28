//! A search for a biome or structure on a world's published generator (`plugin_locate_biome_in`
//! and `plugin_locate_in` with a copy of the level's `Generation`, from a plugin's thread) finds
//! what the search on the world finds, also while the world's own thread searches the same
//! generator at the same time, and ends when the world is unloaded.
//!
//! The Vanilla pack is extracted from the pinned server jar into `$SOULSHALE_CACHE` (default
//! `<workspace>/target/vanilla-cache`); `$SOULSHALE_SERVER_JAR` points at a local copy.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;
use soulshale_base::BlockPos;
use soulshale_chunk::facts::BiomeId;
use soulshale_chunk::slots::CustomBiomes;
use soulshale_game::hooks::HookWorld;
use soulshale_game::level::{Generation, Search, StructureReferences, search_with_event};
use soulshale_worldgen::structure::LevelHeight;
use soulshale_worldgen::{DimensionSpec, TerrainGenerator};

const SEED: i64 = 4_711;
const HEIGHTS: (i32, i32) = (-64, 319);

fn generation() -> Generation {
    soulshale_chunk::facts::install_vanilla(&[], &[], 1);
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let cache = std::env::var_os("SOULSHALE_CACHE")
        .map_or_else(|| root.join("target/vanilla-cache"), PathBuf::from);
    let jar = std::env::var_os("SOULSHALE_SERVER_JAR").map(PathBuf::from);
    let pack = soulshale_datapack::vanilla::ensure_vanilla_pack(&cache, jar.as_deref())
        .expect("Vanilla data pack (set SOULSHALE_SERVER_JAR for an offline copy)");
    let packs = soulshale_datapack::load(&[pack.as_path()]).expect("load Vanilla data pack");
    let biome_source = json!({"type": "minecraft:multi_noise", "preset": "minecraft:overworld"});
    let terrain = TerrainGenerator::new(
        &packs,
        DimensionSpec {
            noise_settings: "minecraft:overworld",
            biome_source: &biome_source,
            min_y: HEIGHTS.0,
            height: HEIGHTS.1 - HEIGHTS.0 + 1,
            has_sky_light: true,
        },
        SEED,
    )
    .expect("overworld generator");
    Generation {
        shared: terrain.into(),
        dimension: "minecraft:overworld".to_owned(),
        structures: true,
    }
}

#[test]
fn a_search_on_the_published_generator_finds_what_the_world_finds() {
    let level = generation();
    let published = level.clone();
    let tags = soulshale_datapack::Tags::new();
    let biomes = ["minecraft:mushroom_fields", "minecraft:jungle"];
    let search = |generation: &Generation, x: i32| {
        soulshale_command_exec::plugin_locate_biome_in(
            Some(generation),
            HEIGHTS,
            &tags,
            &biomes,
            BlockPos::new(x, 64, -x),
            (2048, 32, 64),
        )
    };
    for x in [0, 3_000, -6_000] {
        let (on_world, on_published) = std::thread::scope(|s| {
            let other = s.spawn(|| search(&published, x));
            let own = search(&level, x);
            (own, other.join().expect("plugin thread"))
        });
        assert_eq!(on_world, on_published, "search from x {x}");
    }
    assert!(
        search(&level, 0).is_some() || search(&level, 3_000).is_some(),
        "nothing found"
    );
}

#[test]
fn a_structure_search_on_the_published_generator_finds_what_the_world_finds() {
    let level = generation();
    let published = level.clone();
    let tags = soulshale_datapack::Tags::new();
    let height = LevelHeight {
        min_y: HEIGHTS.0,
        height: HEIGHTS.1 - HEIGHTS.0 + 1,
    };
    let names = [
        "minecraft:village_plains",
        "minecraft:village_taiga",
        "minecraft:stronghold",
    ];
    for x in [0, 3_000, -6_000] {
        for name in names {
            let origin = BlockPos::new(x, 64, -x);
            let (on_world, on_published) = std::thread::scope(|s| {
                let other = s.spawn(|| {
                    let generation = Some(&published);
                    let radius = 100;
                    soulshale_command_exec::plugin_locate_in(
                        generation, HEIGHTS, &tags, name, origin, radius,
                    )
                });
                let terrain = level.terrain();
                let id = terrain.structures().structure_id(name).expect("structure");
                let search = Search {
                    wanted: vec![id],
                    origin,
                    radius: 100,
                    find_unexplored: false,
                };
                let refs = StructureReferences::default();
                let own =
                    search_with_event(None, HookWorld::default(), &level, search, height, &refs);
                (own, other.join().expect("plugin thread"))
            });
            let on_world = on_world.expect("searched");
            assert!(on_world.is_some(), "{name} from {x}");
            assert_eq!(on_world, on_published, "{name} from {x}");
        }
    }
}

/// Biomes of a plugin that are nowhere what is searched for; the world is unloaded meanwhile.
#[derive(Debug)]
struct UnloadedMeanwhile {
    calls: AtomicUsize,
    world: std::sync::OnceLock<Generation>,
}

const UNLOADED_AT: usize = 50;

impl CustomBiomes for UnloadedMeanwhile {
    fn biomes(&self, _: &[[i32; 3]], out: &mut [BiomeId]) {
        out.fill(BiomeId::default());
        if self.calls.fetch_add(1, Ordering::SeqCst) + 1 == UNLOADED_AT {
            let world = self.world.get().expect("world");
            world.shared.stop_searches();
        }
    }
}

#[test]
fn an_unloaded_world_ends_the_searches_on_its_generator() {
    let tags = soulshale_datapack::Tags::new();
    let origin = BlockPos::new(0, 64, 0);
    let search = |structure: bool| {
        let world = generation();
        let biomes = Arc::new(UnloadedMeanwhile {
            calls: AtomicUsize::new(0),
            world: std::sync::OnceLock::new(),
        });
        let _ = biomes.world.set(world.clone());
        (world.shared).set_custom_biomes(Arc::clone(&biomes) as Arc<dyn CustomBiomes>);
        let found = if structure {
            let name = "minecraft:village_desert";
            soulshale_command_exec::plugin_locate_in(
                Some(&world),
                HEIGHTS,
                &tags,
                name,
                origin,
                100,
            )
        } else {
            soulshale_command_exec::plugin_locate_biome_in(
                Some(&world),
                HEIGHTS,
                &tags,
                &["minecraft:desert"],
                origin,
                (6400, 32, 64),
            )
        };
        assert_eq!(found, None);
        assert!(world.shared.stopped());
        let calls = biomes.calls.load(Ordering::SeqCst);
        // It ends with the column or start it is at.
        assert!((UNLOADED_AT..UNLOADED_AT + 20).contains(&calls), "{calls}");
    };
    search(false);
    search(true);
}
