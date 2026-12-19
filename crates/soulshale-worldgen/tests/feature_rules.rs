//! A plugin generator's feature rules (`soulshale.slots` 1.9) scale how often the features step
//! places the placed features they name ([`FeatureSet::apply_rules`]): the diamond ore features
//! of one decorated area at 0, Vanilla's and 4 times Vanilla's rate; unknown features and
//! scales out of range are refused.
//!
//! Seed 12345, the 3×3 chunks around 0, 0 of the overworld, the centre decorated.

mod common;

use serde_json::json;
use soulshale_base::{ChunkPos, jcast};
use soulshale_chunk::slots::FeatureRule;
use soulshale_worldgen::{
    DimensionSpec, NeighbourBiomes, ProtoChunk, ReferencedStarts, TerrainGenerator, TerrainJob,
};

/// The placed features of diamond ore.
const DIAMONDS: [&str; 4] = [
    "minecraft:ore_diamond",
    "minecraft:ore_diamond_medium",
    "minecraft:ore_diamond_large",
    "minecraft:ore_diamond_buried",
];

fn generator() -> TerrainGenerator {
    let source = json!({"type": "minecraft:multi_noise", "preset": "minecraft:overworld"});
    let spec = DimensionSpec {
        noise_settings: "minecraft:overworld",
        biome_source: &source,
        min_y: -64,
        height: 384,
        has_sky_light: true,
    };
    TerrainGenerator::new(common::packs(), spec, 12345).expect("overworld generator")
}

/// The terrain of the 3×3 chunks around 0, 0.
fn terrain(generator: &TerrainGenerator) -> Vec<ProtoChunk> {
    let mut biomes: Vec<ProtoChunk> = (0..25)
        .map(|i| generator.new_chunk(ChunkPos::new(i % 5 - 2, i / 5 - 2)))
        .collect();
    generator.generate_biomes(&mut biomes);
    let at = |dx: i32, dz: i32| jcast::index((dz + 2) * 5 + dx + 2);
    let mut jobs = Vec::new();
    for dz in -1..=1 {
        for dx in -1..=1 {
            jobs.push(TerrainJob {
                chunk: biomes[at(dx, dz)].clone(),
                neighbours: NeighbourBiomes::collect(|ox, oz| &biomes[at(dx + ox, dz + oz)]),
                structures: ReferencedStarts::empty(),
                blender: None,
            });
        }
    }
    generator.generate_terrain(&mut jobs);
    jobs.into_iter().map(|job| job.chunk).collect()
}

/// The diamond ore blocks after decorating the centre of a copy of `terrain`.
fn diamonds(generator: &TerrainGenerator, terrain: &[ProtoChunk]) -> usize {
    let mut chunks = terrain.to_vec();
    let area: [&mut ProtoChunk; 9] = chunks
        .iter_mut()
        .collect::<Vec<_>>()
        .try_into()
        .expect("nine chunks");
    generator.generate_features(area, &ReferencedStarts::empty());
    let mut count = 0;
    for chunk in &chunks {
        let pos = chunk.pos();
        for x in pos.min_block_x()..pos.min_block_x() + 16 {
            for z in pos.min_block_z()..pos.min_block_z() + 16 {
                for y in -64..16 {
                    let name = chunk.block(x, y, z).block().name();
                    count += usize::from(name.ends_with("diamond_ore"));
                }
            }
        }
    }
    count
}

fn rules(scale: f32) -> Vec<FeatureRule> {
    DIAMONDS
        .iter()
        .map(|&feature| FeatureRule {
            feature: feature.to_owned(),
            scale,
        })
        .collect()
}

#[test]
fn rules_scale_the_placed_features_they_name() {
    let mut generator = generator();
    let terrain = terrain(&generator);
    let vanilla = diamonds(&generator, &terrain);
    assert!(vanilla > 0, "the area has diamonds");

    let packs = common::packs();
    generator
        .features_mut()
        .apply_rules(packs, &rules(0.0))
        .expect("skip rules");
    assert_eq!(diamonds(&generator, &terrain), 0, "skipped");

    // A later rule overrides an earlier one.
    generator
        .features_mut()
        .apply_rules(packs, &rules(4.0))
        .expect("scale rules");
    let scaled = diamonds(&generator, &terrain);
    assert!(scaled > 2 * vanilla, "4×: {scaled}, Vanilla {vanilla}");

    generator
        .features_mut()
        .apply_rules(packs, &rules(1.0))
        .expect("Vanilla rules");
    assert_eq!(diamonds(&generator, &terrain), vanilla, "1× is Vanilla");
}

#[test]
fn unknown_features_and_invalid_scales_are_refused() {
    let mut generator = generator();
    let packs = common::packs();
    for (feature, scale) in [
        ("minecraft:no_such_feature", 1.0),
        ("#minecraft:no_such_tag", 1.0),
        ("minecraft:ore_diamond", -1.0),
        ("minecraft:ore_diamond", f32::NAN),
        ("minecraft:ore_diamond", 65.0),
    ] {
        let rule = FeatureRule {
            feature: feature.to_owned(),
            scale,
        };
        let error = generator
            .features_mut()
            .apply_rules(packs, &[rule])
            .expect_err("refused");
        assert!(error.to_string().contains(feature), "{feature}: {error}");
    }
}
