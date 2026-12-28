//! Copies of loaded chunks and the features planned on them (`soulshale_plugin::area`) against a
//! loaded level, through the SDK and the C ABI. `soulshale-worldgen/tests/plans.rs` compares the
//! features themselves.

use std::sync::Arc;

use soulshale_data::block::ids;
use soulshale_game::level::update;
use soulshale_plugin::area::{Area, AreaChunks, AreaCopy, Feature, Placement};
use soulshale_plugin::chunk::{ChunkRead, ChunkSection, ChunkSections, ChunkWrite};
use soulshale_plugin::nbt::Nbt;
use soulshale_plugin::prelude::{ConcurrentPlugin, Load, Owner, Result};
use soulshale_plugin::{BlockPos, BlockState, Concurrent, Ctx, ErrorCode, scheduler};
use soulshale_plugin_host::{NoWorlds, PluginHost};
use soulshale_worldgen::biome::BiomeRegistry;
use soulshale_worldgen::slot::{FeaturePlanner, PlannerWorld};
use soulshale_worldgen::template::StructureTemplateManager;

use super::WorldAreas;
use crate::chunk_batch::sdk_tests::{WORLD, Whole, in_own_process};
use crate::test_level::flat_level;

/// A full chest on the grass in the middle chunk.
const CHEST: BlockPos = BlockPos { x: 8, y: -60, z: 8 };
/// The 3 × 3 chunks around chunk 0, 0.
const AROUND: AreaChunks = AreaChunks {
    x: -1,
    z: -1,
    width: 3,
    depth: 3,
};

/// The plugin: its task on the world runs every check, a failed one ends the process.
struct Planner;

impl ConcurrentPlugin for Planner {
    fn load(_: &mut Load<Self, Concurrent>) -> Result<Self> {
        Ok(Planner)
    }

    fn enable(&self, _: &Ctx<'_>) -> Result<()> {
        scheduler::run_on(Owner::World(WORLD), 0, |ctx| {
            type Check = fn(&Ctx<'_>) -> Result<()>;
            let checks: [(&str, Check); 6] = [
                ("contents", contents),
                ("apart", apart),
                ("next to a chest", next_to_a_chest),
                ("trees and mobs", trees_and_mobs),
                ("refusals", refusals),
                ("many chests", many_chests),
            ];
            for (name, check) in checks {
                check(ctx).unwrap_or_else(|e| panic!("{name}: {e}"));
            }
            println!("{DONE}");
            Ok(())
        })?;
        Ok(())
    }
}

/// Without the flag a chest is not said to be empty, with it its real contents are there.
fn contents(ctx: &Ctx<'_>) -> Result<()> {
    let world = ctx.world(WORLD);
    let mut buf = ChunkSections::new();
    let read = ChunkRead::new().block_entities();
    let area = world.copy_area(AROUND, AreaCopy::new())?;
    let refused = area.read_chunk(0, 0, [-4], read, &mut buf);
    let refused = refused.expect_err("not copied").code();
    assert_eq!(refused, ErrorCode::NotLoaded);
    area.read_chunk(0, 0, [-4], ChunkRead::new(), &mut buf)?;
    let index = ChunkSection::index(8, 4, 8);
    assert_eq!(buf.section(-4).block(index), Some(state(ids::CHEST)));

    let area = world.copy_area(AROUND, AreaCopy::new().block_entities())?;
    area.read_chunk(0, 0, [-4], read, &mut buf)?;
    let chests = buf.block_entities()?;
    let [chest] = &chests[..] else {
        panic!("{chests:?}");
    };
    let items = chest.get("Items").and_then(Nbt::as_list).expect("items");
    assert_eq!(items.len(), 1);
    Ok(())
}

/// What happens in the world after a copy does not reach it, nor a plan the world.
fn apart(ctx: &Ctx<'_>) -> Result<()> {
    let world = ctx.world(WORLD);
    let mut area = world.copy_area(AROUND, AreaCopy::new())?;
    let at = BlockPos { y: 100, ..CHEST };
    let platform = Feature::configured("minecraft:end_platform");
    let block = |buf: &mut ChunkSections, y: i32| {
        let index = ChunkSection::index(8, y & 15, 8);
        buf.section(y >> 4).block(index)
    };
    let discarded = area.feature(&platform.discard(), at, 0)?;
    assert_eq!(discarded.blocks.len(), 25);
    let mut buf = ChunkSections::new();
    area.read_chunk(0, 0, [6], ChunkRead::new(), &mut buf)?;
    assert_eq!(block(&mut buf, 99), Some(state(ids::AIR)));
    let kept = area.feature(&platform, at, 0)?;
    assert_eq!(blocks(&kept), blocks(&discarded));
    let again = area.feature(&platform, at, 0)?;
    assert!(again.blocks.is_empty(), "it is there");
    area.read_chunk(0, 0, [6], ChunkRead::new(), &mut buf)?;
    assert_eq!(block(&mut buf, 99), Some(state(ids::OBSIDIAN)));
    world.read_chunk(0, 0, [6], ChunkRead::new(), &mut buf)?;
    assert_eq!(block(&mut buf, 99), Some(state(ids::AIR)));

    let mut edit = ChunkSections::new();
    let section = edit.section(6);
    section.fill(state(ids::STONE));
    world.write_chunk(0, 0, &mut edit, ChunkWrite::new())?;
    area.read_chunk(0, 0, [6], ChunkRead::new(), &mut buf)?;
    assert_eq!(
        block(&mut buf, 105),
        Some(state(ids::AIR)),
        "still as copied"
    );
    section_of_air(&mut edit);
    world.write_chunk(0, 0, &mut edit, ChunkWrite::new())?;
    Ok(())
}

fn section_of_air(edit: &mut ChunkSections) {
    edit.clear();
    edit.section(6).fill(state(ids::AIR));
}

/// The same with and without the block entities, next to a chest and in its place; the chest that
/// was there is not among what a feature made.
fn next_to_a_chest(ctx: &Ctx<'_>) -> Result<()> {
    let run = |copy, name, seed| {
        let mut area = ctx.world(WORLD).copy_area(AROUND, copy)?;
        area.feature(&Feature::configured(name), CHEST, seed)
    };
    let mut made = 0;
    for name in [
        "minecraft:bonus_chest",
        "minecraft:end_platform",
        "minecraft:fancy_oak",
        "minecraft:end_gateway_return",
    ] {
        for seed in 0..4 {
            let with = run(AreaCopy::new().block_entities(), name, seed)?;
            let without = run(AreaCopy::new(), name, seed)?;
            assert_eq!(blocks(&with), blocks(&without), "{name}");
            assert_eq!(with.block_entities, without.block_entities, "{name}");
            assert_eq!(with.entities, without.entities, "{name}");
            let replaced = blocks(&with).iter().any(|(pos, _)| *pos == [8, -60, 8]);
            if name == "minecraft:end_platform" {
                assert!(replaced);
                assert_eq!(with.block_entities.len(), 0);
            }
            let there = |data| at(data) == [8, -60, 8];
            assert!(replaced || !with.block_entities.iter().any(there), "{name}");
            made += with.block_entities.len();
            if name == "minecraft:bonus_chest" {
                assert_eq!(with.block_entities.len(), 1);
                assert!(with.block_entities[0].get("LootTable").is_some());
            }
        }
    }
    assert!(made > 4, "a gateway has one too");
    Ok(())
}

/// Features see each other on one copy; what they add are the area's entities and updates.
fn trees_and_mobs(ctx: &Ctx<'_>) -> Result<()> {
    let mut area = ctx.world(WORLD).copy_area(AROUND, AreaCopy::new())?;
    let count = |area: &Area| -> Result<usize> {
        let of = |(x, z)| Ok(area.entities(x, z)?.len());
        AROUND.iter().map(of).sum()
    };
    assert_eq!(count(&area)?, 0, "live entities are not copied");
    let oak = Feature::configured("minecraft:oak");
    let ground = BlockPos { x: 3, ..CHEST };
    let first = area.feature(&oak, ground, 1)?;
    assert!(first.blocks.len() > 20);
    let second = area.feature(&oak, ground, 1)?;
    assert!(
        second.blocks.len() < first.blocks.len(),
        "most of it is there"
    );

    let spike = Feature::configured("minecraft:end_spike");
    let Placement { entities, .. } = area.feature(&spike, BlockPos { x: 0, y: 0, z: 0 }, 1)?;
    for entity in &entities {
        assert!(entity.get("id").is_some() && entity.get("UUID").is_none());
    }
    assert_eq!(count(&area)?, entities.len());
    area.updates(0, 0)?;
    Ok(())
}

fn refusals(ctx: &Ctx<'_>) -> Result<()> {
    let world = ctx.world(WORLD);
    let copy = |chunks| {
        let refused = world.copy_area(chunks, AreaCopy::new());
        refused.expect_err("refused").code()
    };
    assert_eq!(copy(AreaChunks { x: 1000, ..AROUND }), ErrorCode::NotLoaded);
    let large = AreaChunks {
        width: 21,
        depth: 20,
        ..AROUND
    };
    assert_eq!(copy(large), ErrorCode::Limit);

    let mut area = world.copy_area(AROUND, AreaCopy::new())?;
    let ore = Feature::placed("minecraft:ore_coal_lower");
    let oak = Feature::configured("minecraft:oak");
    let origin = |x, y, z| BlockPos { x, y, z };
    let invalid = [
        (ore, origin(1, 0, 0)),
        (ore, origin(0, 0, -1)),
        (ore, CHEST),
        (oak.any_biome(), CHEST),
        // Without the chunks around it, and outside the world.
        (oak, origin(16, -60, 0)),
        (oak, origin(0, 320, 0)),
        (oak, origin(i32::MAX, 0, i32::MIN)),
    ];
    let mut run = |feature: &Feature<'_>, at| {
        let refused = area.feature(feature, at, 0);
        refused.expect_err("refused").code()
    };
    for (feature, at) in &invalid {
        assert_eq!(
            run(feature, *at),
            ErrorCode::InvalidArgument,
            "{feature:?} {at:?}"
        );
    }
    for unknown in [
        Feature::configured("a:b"),
        Feature::placed("minecraft:oak_2"),
    ] {
        assert_eq!(run(&unknown, origin(0, 0, 0)), ErrorCode::UnknownKey);
    }
    area.feature(&ore.any_biome(), origin(0, -64, 0), 0)?;
    Ok(())
}

/// Only the block entities a copy takes along are limited.
fn many_chests(ctx: &Ctx<'_>) -> Result<()> {
    let world = ctx.world(WORLD);
    let mut edit = ChunkSections::new();
    let mut fill = |block: BlockState| {
        edit.clear();
        edit.section(6).fill(block);
        world
            .write_chunk(1, 1, &mut edit, ChunkWrite::new())
            .map(drop)
    };
    fill(state(ids::CHEST))?;
    let contents = AreaCopy::new().block_entities();
    let alone = AreaChunks {
        x: 1,
        z: 1,
        width: 1,
        depth: 1,
    };
    world.copy_area(alone, contents)?;
    // With the chest in the middle chunk it is one too many.
    let refused = world.copy_area(AROUND, contents).expect_err("refused");
    assert_eq!(refused.code(), ErrorCode::Limit);
    world.copy_area(AROUND, AreaCopy::new())?;
    fill(state(ids::AIR))
}

/// Where a block entity is.
fn at(data: &soulshale_plugin::nbt::Compound) -> [i64; 3] {
    ["x", "y", "z"].map(|key| data.get(key).and_then(Nbt::as_i64).expect("a position"))
}

/// The blocks of a plan, to compare.
fn blocks(plan: &Placement) -> Vec<([i32; 3], u32)> {
    let plain = |(pos, state): &(BlockPos, BlockState)| ([pos.x, pos.y, pos.z], state.0);
    plan.blocks.iter().map(plain).collect()
}

fn state(block: soulshale_data::block::BlockId) -> BlockState {
    BlockState(block.default_state().0.into())
}

/// A flat level with the chest, whose features come from the Vanilla data pack (extracted into
/// `$SOULSHALE_CACHE`, default `<workspace>/target/vanilla-cache`); it has no built-in generator's
/// tables.
fn level(host: &PluginHost) -> soulshale_game::level::Level {
    let cache = std::env::var_os("SOULSHALE_CACHE").map_or_else(
        || std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/vanilla-cache"),
        std::path::PathBuf::from,
    );
    let jar = std::env::var_os("SOULSHALE_SERVER_JAR").map(std::path::PathBuf::from);
    let pack = soulshale_datapack::vanilla::ensure_vanilla_pack(&cache, jar.as_deref())
        .expect("Vanilla data pack (set SOULSHALE_SERVER_JAR for an offline copy)");
    let packs = soulshale_datapack::load(&[pack.as_path()]).expect("load Vanilla data pack");
    let tag = |name| packs.tag_ids("minecraft:block", name).expect("block tag");
    soulshale_chunk::facts::install_vanilla(
        &tag("minecraft:blocks_motion_in_heightmap"),
        &tag("minecraft:blocks_motion_in_heightmap_no_leaves"),
        1,
    );
    soulshale_block::init(&packs);
    let world = PlannerWorld {
        biomes: Arc::new(BiomeRegistry::load(&packs).expect("biomes")),
        templates: Arc::new(StructureTemplateManager::new(&packs)),
        seed: 0,
        legacy_random: false,
        min_y: -64,
        height: 384,
        sea_level: -63,
        has_sky_light: true,
    };
    let planner = Arc::new(FeaturePlanner::without_generator(Arc::new(packs), world));

    let mut level = flat_level();
    let generator = Arc::new(soulshale_chunk::slots::FlatGenerator::classic(
        level.chunks.info(),
    ));
    let areas = WorldAreas::new(generator, 0, || true).with_planner(Some(Arc::clone(&planner)));
    host.set_area_source(WORLD.index, Arc::new(areas));
    level.feature_planner = Some(planner);
    let chest = soulshale_base::BlockPos::new(CHEST.x, CHEST.y, CHEST.z);
    assert!(level.set_block(chest, ids::CHEST.default_state(), update::ALL));
    let stack = soulshale_nbt::Compound::new()
        .with("Slot", soulshale_nbt::Tag::Byte(0))
        .with("id", "minecraft:stone")
        .with("count", soulshale_nbt::Tag::Int(64));
    let items = soulshale_nbt::List(vec![soulshale_nbt::Tag::Compound(stack)]);
    let data = soulshale_nbt::Compound::new().with("Items", soulshale_nbt::Tag::List(items));
    assert!(level.load_block_entity_nbt(chest, &data));
    level
}

const MANIFEST: &str = r#"
id = "planner"
name = "planner"
version = "1.0.0"
api = "1.0"
library = "planner"
threading = "concurrent"
"#;

extern "C" fn entry() -> *const soulshale_abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Planner>>()
}

/// Printed once every check passed.
const DONE: &str = "every area check passed";

#[test]
fn a_plugin_plans_features_on_a_copy() {
    let name = "areas::sdk_tests::a_plugin_plans_features_on_a_copy";
    in_own_process(name, DONE, || {
        let host = PluginHost::empty();
        host.load_linked(MANIFEST, entry).expect("the plugin loads");
        host.enable_all(&mut NoWorlds);
        let level = level(&host);
        // The SDK's own hook tells the server's log, which nobody reads here.
        std::panic::set_hook(Box::new(|panic| eprintln!("{panic}")));
        host.run_world_tasks(&mut Whole(level), 1);
    });
}
