//! Features planned on copies of chunks ([`FeaturePlanner`]): every feature of the Vanilla pack
//! places what `/place feature` and the generation pipeline place, and what is particular to a
//! plan: what it gives, what it leaves, and how far it reads.

mod common;

use std::sync::{Arc, LazyLock};

use common::dimension::{Dimension, SEED, given, made, square, tiles};
use serde_json::{Value, json};
use soulshale_base::random::{DecorationRandom, LegacyRandom};
use soulshale_base::{BlockPos, ChunkPos};
use soulshale_chunk::HeightmapKind;
use soulshale_chunk::slots::{BlockEntityData, ChunkStatus};
use soulshale_data::block::ids;
use soulshale_data::registry::BLOCK_ENTITY_TYPE;
use soulshale_datapack::LoadedPacks;
use soulshale_nbt::Tag;
use soulshale_worldgen::ProtoChunk;
use soulshale_worldgen::feature::{FeatureContext, place_placed};
use soulshale_worldgen::place::CommandFeature;
use soulshale_worldgen::slot::{
    FeaturePlan, FeaturePlanner, FeatureRequest, PlanError, PlannerWorld, prepare_plans,
};

/// Chunks along each side of an area; the features start in its middle chunk.
const SIDE: i32 = 5;

/// The Vanilla pack and one with features that test a plan's borders.
static PACKS: LazyLock<Arc<LoadedPacks>> = LazyLock::new(|| {
    let folder = std::env::temp_dir().join(format!("soulshale-plans-{}", std::process::id()));
    let write = |path: &str, json: &Value| {
        let path = folder.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, json.to_string()).unwrap();
    };
    let block = |name: &str| json!({"type": "minecraft:simple_block", "to_place": name});
    write(
        "pack.mcmeta",
        &json!({"pack": {"description": "", "min_format": 1, "max_format": 9999}}),
    );
    write(
        "data/test/worldgen/feature/gold.json",
        &block("minecraft:gold_block"),
    );
    write(
        "data/test/worldgen/feature/chest.json",
        &block("minecraft:chest"),
    );
    // Gold where the block `chunks` chunks on along X and Z is a diamond block.
    for chunks in [1, 2, 3] {
        let step = |by: i32| json!({"type": "minecraft:offset", "x": by, "y": 0, "z": by});
        let mut placement = vec![step(16); chunks];
        placement.push(json!({
            "type": "minecraft:block_predicate_filter",
            "predicate": {"type": "minecraft:matching_blocks", "blocks": "minecraft:diamond_block"},
        }));
        placement.extend(vec![step(-16); chunks]);
        write(
            &format!("data/test/worldgen/placed_feature/look_{chunks}.json"),
            &json!({"feature": "test:gold", "placement": placement}),
        );
    }
    let packs = common::packs_with(&folder);
    std::fs::remove_dir_all(&folder).unwrap();
    Arc::new(packs)
});

fn overworld() -> Dimension {
    Dimension::new("overworld", &PACKS, SIDE)
}

fn random(seed: i64) -> DecorationRandom {
    DecorationRandom::legacy(LegacyRandom::new(seed))
}

fn configured(feature: &str, origin: BlockPos, seed: i64) -> FeatureRequest<'_> {
    FeatureRequest {
        feature,
        placed: false,
        any_biome: false,
        origin,
        seed,
    }
}

fn placed(feature: &str, min_y: i32, seed: i64) -> FeatureRequest<'_> {
    FeatureRequest {
        placed: true,
        ..configured(feature, BlockPos::new(0, min_y, 0), seed)
    }
}

fn names(registry: &str) -> Vec<String> {
    let entries = PACKS.registry(registry).expect("registry").entries();
    entries
        .iter()
        .map(|entry| entry.id.clone())
        .filter(|id| !id.starts_with("test:"))
        .collect()
}

/// Every configured feature as `/place feature` places it on the same chunks.
fn check_configured(dimension: &Dimension) {
    let generator = dimension.generator.generator();
    let middle = dimension.chunk(ChunkPos::new(0, 0));
    let column = ProtoChunk::from_sections(
        middle.pos,
        middle.chunk.min_y(),
        middle.chunk.sections().to_vec(),
        true,
    );
    let surface = column.heightmap(HeightmapKind::WorldSurface, 7, 9) + 1;
    let mut worked = 0;
    for name in names("minecraft:worldgen/feature") {
        let id = Value::String(name.clone());
        let feature = CommandFeature::load(&generator, &PACKS, &id).expect("parses");
        for (y, seed) in [(surface, 1), (surface, 2), (20, 3), (50, 4)] {
            let origin = BlockPos::new(7, y, 9);
            let plan = dimension
                .plan(&configured(&name, origin, seed))
                .expect("runs");
            let mut protos = dimension.protos(2);
            let mut region = generator.region(protos.iter_mut().collect(), 2);
            region.set_far_blocks(Some(dimension));
            region.record_writes();
            let did = feature.place(&mut region, &mut random(seed), origin);
            let entities = region.take_entities().len();
            drop(region);
            assert_eq!(did, plan.is_some(), "{name} at {origin:?}");
            let Some(plan) = plan else {
                continue;
            };
            let (blocks, new_tiles, _) =
                made(dimension, &protos, |pos| pos.x.abs().max(pos.z.abs()) <= 1);
            assert_eq!(given(dimension, &plan), blocks, "{name} at {origin:?}");
            assert_eq!(tiles(&plan), new_tiles, "{name} at {origin:?}");
            assert_eq!(plan.entities.len(), entities, "{name} at {origin:?}");
            worked += usize::from(!blocks.is_empty());
        }
    }
    println!("{worked} runs of configured features changed blocks");
    assert!(worked > 50);
}

/// Every placed feature, ores too, as the features step places it on the same chunks.
fn check_placed(dimension: &Dimension) {
    let generator = dimension.generator.generator();
    let env = &generator.features().env;
    let min_y = dimension.chunk(ChunkPos::new(0, 0)).chunk.min_y();
    let (mut worked, mut ores) = (0, 0);
    for name in names("minecraft:worldgen/placed_feature") {
        let id = env
            .parsed
            .registry
            .placed_id(&name)
            .expect("parsed with the generator");
        for seed in [1, 2] {
            let request = placed(&name, min_y, seed);
            let plan = dimension.plan(&request).expect("runs");
            let mut protos = dimension.protos(1);
            let mut region = generator.feature_region(protos.iter_mut().collect());
            region.set_far_blocks(Some(dimension));
            let mut ctx = FeatureContext {
                level: &mut region,
                env,
                random: &mut random(seed),
            };
            let did = place_placed(&mut ctx, id, request.origin, Some(id));
            drop(region);
            assert_eq!(did, plan.is_some(), "{name}");
            if let Some(plan) = plan {
                let (blocks, new_tiles, entities) =
                    made(dimension, &protos, |pos| pos.x.abs().max(pos.z.abs()) <= 1);
                assert_eq!(given(dimension, &plan), blocks, "{name}");
                assert_eq!(tiles(&plan), new_tiles, "{name}");
                assert_eq!(plan.entities.len(), entities, "{name}");
                worked += usize::from(!blocks.is_empty());
                ores += usize::from(name.contains(":ore_") && !blocks.is_empty());
            }
            let anywhere = FeatureRequest {
                any_biome: true,
                ..request
            };
            dimension.plan(&anywhere).expect("runs");
        }
    }
    println!("{worked} runs of placed features changed blocks, {ores} of ores");
    assert!(worked > 5 && ores > 0 || min_y == 0, "{worked} {ores}");
}

#[test]
fn overworld_features_equal_place_and_the_pipeline() {
    let dimension = overworld();
    check_configured(&dimension);
    check_placed(&dimension);
}

#[test]
fn nether_features_equal_place_and_the_pipeline() {
    let dimension = Dimension::new("the_nether", &PACKS, SIDE);
    check_configured(&dimension);
    check_placed(&dimension);
}

#[test]
fn end_features_equal_place_and_the_pipeline() {
    let dimension = Dimension::new("the_end", &PACKS, SIDE);
    check_configured(&dimension);
    check_placed(&dimension);
}

#[test]
fn a_dungeon_has_its_spawner_and_chests_and_no_other_ones() {
    let mut dimension = overworld();
    // Block entities that are there already, around where the rooms are.
    let kind = BLOCK_ENTITY_TYPE.id("minecraft:chest").expect("chest");
    for x in 0..16 {
        let pos = BlockPos::new(x, 100, 3);
        dimension.set(pos, ids::CHEST);
        let chunk = dimension.area.chunk_mut(pos.chunk()).unwrap();
        chunk.block_entities.push(BlockEntityData {
            pos,
            kind: Some(kind),
            nbt: Arc::from([10, 0]),
        });
    }
    let of = |plan: &FeaturePlan, name: &str| {
        let id = BLOCK_ENTITY_TYPE.id(name);
        plan.block_entities.iter().filter(|b| b.kind == id).count()
    };
    let room = (0..400).find_map(|seed| {
        let request = placed("minecraft:monster_room", -64, seed);
        let plan = dimension.plan(&request).expect("runs")?;
        let whole = of(&plan, "minecraft:mob_spawner") > 0 && of(&plan, "minecraft:chest") > 0;
        whole.then_some(plan)
    });
    let room = room.expect("a room with a chest");
    assert!(room.block_entities.iter().all(|b| b.pos.y != 100));
    for data in &room.block_entities {
        let mut nbt = &data.nbt[..];
        let tag = soulshale_nbt::read::read_network(&mut nbt, &mut soulshale_nbt::Budget::file());
        let Ok(Some(Tag::Compound(tag))) = tag else {
            panic!("the data of {:?}", data.pos);
        };
        let has = |key| tag.get(key).is_some();
        assert!(has("LootTable") || has("SpawnData"), "{tag:?}");
    }
    let before = room.blocks.len();
    dimension.take_over(room);
    let chunk = dimension.chunk(ChunkPos::new(0, 0));
    let kept = chunk
        .block_entities
        .iter()
        .filter(|b| b.pos.y == 100)
        .count();
    assert_eq!(kept, 16, "the area's own block entities stay");
    println!("a room of {before} blocks");
}

/// The next feature starts from what the last one left; the chunks given stay as they are.
#[test]
fn features_see_each_other_and_only_a_plan_changes() {
    let mut dimension = overworld();
    let at = BlockPos::new(8, 200, 8);
    let gold = configured("test:gold", at, 0);
    let first = dimension.plan(&gold).unwrap().expect("placed");
    assert_eq!(first.blocks, [(at, ids::GOLD_BLOCK.default_state())]);
    let again = dimension.plan(&gold).unwrap().expect("placed");
    assert_eq!(again.blocks.len(), 1, "the first plan changed nothing");
    dimension.take_over(first);
    let seen = dimension.plan(&gold).unwrap().expect("placed");
    assert!(seen.blocks.is_empty(), "the block is there");

    // A chest over gold is new, one over a chest is the one that is there.
    let chest = configured("test:chest", at, 0);
    let new = dimension.plan(&chest).unwrap().expect("placed");
    assert_eq!((new.blocks.len(), new.block_entities.len()), (1, 1));
    dimension.take_over(new);
    let same = dimension.plan(&chest).unwrap().expect("placed");
    assert_eq!((same.blocks.len(), same.block_entities.len()), (0, 0));
    assert_eq!(same.chunks[4].block_entities.len(), 1);
    // As on a copy without the block entities: the chest is not told to be new.
    let kept = std::mem::take(&mut dimension.area.chunk_mut(at.chunk()).unwrap().block_entities);
    let without = dimension.plan(&chest).unwrap().expect("placed");
    assert_eq!((without.blocks.len(), without.block_entities.len()), (0, 0));
    dimension.area.chunk_mut(at.chunk()).unwrap().block_entities = kept;

    // Prepared chunks give the same.
    let ore = placed("minecraft:ore_coal_lower", -64, 5);
    let plain = dimension.plan(&ore).unwrap().expect("placed");
    for pos in square(2) {
        let chunk = dimension.area.chunk_mut(pos).unwrap();
        let before = chunk.clone();
        prepare_plans(chunk);
        assert_eq!(chunk.block_entities, before.block_entities);
        assert_eq!(chunk.extra, before.extra);
    }
    let prepared = dimension.plan(&ore).unwrap().expect("placed");
    assert_ne!(plain.blocks.len(), 0);
    assert_eq!(plain.blocks, prepared.blocks);
}

#[test]
fn a_placed_feature_asks_its_own_biome_rule() {
    let dimension = overworld();
    // Only in mountains, of which there is none.
    let emeralds = |any_biome| {
        let plans = (0..16).filter_map(|seed| {
            let request = FeatureRequest {
                any_biome,
                ..placed("minecraft:ore_emerald", -64, seed)
            };
            dimension.plan(&request).expect("runs")
        });
        plans.map(|plan| plan.blocks.len()).sum::<usize>()
    };
    assert_eq!(emeralds(false), 0);
    assert!(emeralds(true) > 0, "the other rules let some through");
}

#[test]
fn a_plan_reads_the_area_and_not_beyond() {
    let mut dimension = overworld();
    let y = 200;
    let look = |dimension: &Dimension, name: &str| dimension.plan(&placed(name, y, 0));
    // Inside the 3×3 chunks and in the area's ring around them.
    for (name, chunks) in [("test:look_1", 1), ("test:look_2", 2)] {
        assert!(look(&dimension, name).unwrap().is_none(), "{name} sees air");
        dimension.set(
            BlockPos::new(16 * chunks, y, 16 * chunks),
            ids::DIAMOND_BLOCK,
        );
        let plan = look(&dimension, name).unwrap().expect("sees the diamonds");
        assert_eq!(plan.blocks.len(), 1);
    }
    let beyond = look(&dimension, "test:look_3");
    assert!(matches!(beyond, Err(PlanError::OutOfReach)), "{beyond:?}");
    // And without the chunks a feature writes into there is no plan.
    let gold = configured("test:gold", BlockPos::new(16 * (SIDE / 2), y, 0), 0);
    assert!(matches!(dimension.plan(&gold), Err(PlanError::OutOfReach)));
    // What it would write beyond them is dropped.
    let mut request = placed("test:look_1", y, 0);
    request.origin = BlockPos::new(8, y, 8);
    dimension.set(BlockPos::new(24, y, 24), ids::DIAMOND_BLOCK);
    assert_eq!(
        dimension
            .plan(&request)
            .unwrap()
            .expect("placed")
            .blocks
            .len(),
        1
    );
    for (name, placed) in [
        ("test:none", false),
        ("test:gold", true),
        ("test:look_1", false),
    ] {
        let request = FeatureRequest {
            placed,
            ..configured(name, BlockPos::new(0, y, 0), 0)
        };
        assert!(
            matches!(dimension.plan(&request), Err(PlanError::Unknown)),
            "{name}"
        );
    }
}

/// A world without a built-in generator plans with tables of its own, and the same.
#[test]
fn a_world_without_a_generator_plans_the_same() {
    let dimension = overworld();
    let generator = dimension.generator.generator();
    let world = PlannerWorld {
        biomes: Arc::new(generator.biomes().clone()),
        templates: Arc::clone(generator.templates()),
        seed: SEED,
        legacy_random: false,
        min_y: -64,
        height: 384,
        sea_level: 63,
        has_sky_light: true,
    };
    let own = FeaturePlanner::without_generator(Arc::clone(&PACKS), world);
    assert!(
        !own.built_tables(),
        "nothing is built before the first plan"
    );
    let mut worked = 0;
    let all = names("minecraft:worldgen/placed_feature");
    for (round, name) in all.iter().enumerate() {
        let request = placed(name, -64, 9);
        let here = dimension.plan(&request).expect("runs");
        let there = own
            .plan(&request, &|pos| dimension.area.chunk(pos))
            .expect("runs");
        let blocks = |plan: Option<FeaturePlan>| plan.map(|plan| plan.blocks);
        let (here, there) = (blocks(here), blocks(there));
        assert_eq!(here, there, "{name}");
        worked += usize::from(here.is_some_and(|blocks| !blocks.is_empty()));
        if round == all.len() / 2 {
            assert!(own.built_tables() && !own.built_tables());
            own.release();
        }
    }
    assert!(own.built_tables(), "released ones are built again");
    assert!(worked > 5);
    assert_eq!(
        dimension.chunk(ChunkPos::new(0, 0)).status,
        ChunkStatus::Features
    );
}
