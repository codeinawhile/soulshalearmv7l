//! Structures laid out for plugins and placed on copies of chunks
//! ([`ChunkGenerator::lay_out`], [`LaidStructure`]): every structure of the Vanilla pack gives what
//! `/place structure` places on the same chunks, moves with an offset, and stays in its area.

mod common;

use std::collections::BTreeSet;
use std::sync::{Arc, LazyLock};

use common::dimension::{Blocks, Dimension, given, made, square, tiles};
use soulshale_base::random::{DecorationRandom, LegacyRandom};
use soulshale_base::{BlockPos, ChunkPos};
use soulshale_chunk::slots::{ChunkGenerator, LayoutError, ProtoChunk as Stored, StructureLayout};
use soulshale_data::block::ids;
use soulshale_datapack::LoadedPacks;
use soulshale_nbt::{Budget, Compound, Tag};
use soulshale_worldgen::place;
use soulshale_worldgen::slot::{FeaturePlan, LaidStructure, PlanError};
use soulshale_worldgen::structure::LevelHeight;

/// Chunks along each side of the areas: the largest structures reach 8 chunks from their start.
const SIDE: i32 = 22;
/// How far the test moves structures.
const OFFSET: i32 = 24;

static PACKS: LazyLock<Arc<LoadedPacks>> = LazyLock::new(|| Arc::new(common::own_packs()));

fn structures() -> Vec<String> {
    let registry = PACKS.registry("minecraft:worldgen/structure");
    let entries = registry.expect("structures").entries();
    entries.iter().map(|entry| entry.id.clone()).collect()
}

/// The dimension a Vanilla structure belongs to.
fn home(structure: &str) -> &'static str {
    let name = structure.trim_start_matches("minecraft:");
    match name {
        "end_city" => "the_end",
        "fortress" | "bastion_remnant" | "nether_fossil" | "ruined_portal_nether" => "the_nether",
        _ => "overworld",
    }
}

type Chunks = (ChunkPos, ChunkPos);

fn chunks((min, max): (BlockPos, BlockPos)) -> Chunks {
    (min.chunk(), max.chunk())
}

fn within((min, max): Chunks, pos: ChunkPos, more: i32) -> bool {
    (min.x - more..=max.x + more).contains(&pos.x) && (min.z - more..=max.z + more).contains(&pos.z)
}

/// The chunks in which `structure` starts, the nearest to chunk 0, 0 first: up to 4 chunks away,
/// then every eighth, as a monument needs an ocean.
fn starts<'d>(
    dimension: &'d Dimension,
    structure: &'d str,
) -> impl Iterator<Item = (ChunkPos, StructureLayout)> + 'd {
    let mut near: Vec<ChunkPos> = square(4).collect();
    near.extend(square(24).map(|pos| ChunkPos::new(pos.x * 8, pos.z * 8)));
    near.sort_by_key(|pos| (pos.x * pos.x + pos.z * pos.z, pos.x, pos.z));
    near.into_iter().filter_map(move |pos| {
        match dimension.generator.lay_out(structure, pos, "test") {
            Ok(layout) => Some((pos, layout)),
            Err(e) => {
                assert_eq!(e, LayoutError::NoStart, "{structure}");
                None
            }
        }
    })
}

/// The same layout as before: it is used up by its placement.
fn layout_again(dimension: &Dimension, structure: &str, start: ChunkPos) -> StructureLayout {
    let again = dimension.generator.lay_out(structure, start, "test");
    again.expect("starts there")
}

fn place<'c>(
    layout: StructureLayout,
    seed: i64,
    offset_y: i32,
    chunk: &dyn Fn(ChunkPos) -> Option<&'c Stored>,
) -> Result<FeaturePlan, PlanError> {
    let laid = layout.start.downcast::<LaidStructure>().expect("Vanilla's");
    laid.place(seed, offset_y, chunk)
}

/// What tells entities apart: their type and position.
fn kinds<'e>(entities: impl IntoIterator<Item = &'e Compound>) -> Vec<String> {
    let kind = |e: &Compound| format!("{:?} {:?}", e.get("id"), e.get("Pos"));
    let mut all: Vec<String> = entities.into_iter().map(kind).collect();
    all.sort_unstable();
    all
}

/// The data of block entities by position, without what tells which they are.
fn contents<'a>(of: impl IntoIterator<Item = (BlockPos, &'a Compound)>) -> BTreeSet<String> {
    let mut all = BTreeSet::new();
    for (pos, data) in of {
        for (key, tag) in data.iter() {
            if !matches!(key, "id" | "x" | "y" | "z" | "keepPacked" | "components") {
                all.insert(format!("{pos:?} {key} {tag:?}"));
            }
        }
    }
    all
}

/// Every structure of a dimension as `/place structure` places it on the same chunks.
fn check(name: &str) {
    let dimension = Dimension::new(name, &PACKS, SIDE);
    let mut failed = Vec::new();
    for structure in structures().iter().filter(|s| home(s) == name) {
        let Some((start, layout)) = starts(&dimension, structure).next() else {
            failed.push(format!("{structure} starts nowhere"));
            continue;
        };
        if square(4).any(|pos| pos == start) {
            failed.extend(differences(&dimension, structure, start, layout));
        } else {
            let there = Dimension::around(name, &PACKS, start, 8);
            failed.extend(differences(&there, structure, start, layout));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// What `layout`, laid out in the chunk `start`, places differently from `/place structure`.
fn differences(
    dimension: &Dimension,
    structure: &str,
    start: ChunkPos,
    layout: StructureLayout,
) -> Vec<String> {
    let generator = dimension.generator.generator();
    let bounds = dimension.chunk(start);
    let height = LevelHeight {
        min_y: bounds.chunk.min_y(),
        height: bounds.chunk.height().cast_signed(),
    };
    let mut failed = Vec::new();
    let boxed = chunks(layout.bounds);
    let (pieces, settles, bounds) = (layout.pieces, layout.settles, layout.bounds);
    let plan = place(layout, 7, 0, &|pos| dimension.area.chunk(pos)).expect("placed");

    let id = generator.structures().structure_id(structure).expect("id");
    let expected = place::structure_start(&generator, id, start, height).expect("starts");
    assert_eq!(expected.pieces().len(), pieces, "{structure}");
    let center = ChunkPos::new(
        boxed.0.x + (boxed.1.x - boxed.0.x) / 2,
        boxed.0.z + (boxed.1.z - boxed.0.z) / 2,
    );
    let radius = (boxed.1.x - center.x).max(boxed.1.z - center.z) + 2;
    let copy = |(x, z): (i32, i32)| {
        let pos = ChunkPos::new(center.x + x, center.z + z);
        // As chunks of the world that are not loaded.
        dimension.area.chunk(pos).map_or_else(
            || generator.new_chunk(pos),
            |chunk| {
                let chunk = &chunk.chunk;
                let sections = chunk.sections().to_vec();
                soulshale_worldgen::ProtoChunk::from_sections(pos, chunk.min_y(), sections, true)
            },
        )
    };
    let square = (-radius..=radius).flat_map(|z| (-radius..=radius).map(move |x| (x, z)));
    let mut protos: Vec<_> = square.map(copy).collect();
    let mut region = generator.region(protos.iter_mut().collect(), radius);
    region.set_far_blocks(Some(dimension));
    region.record_writes();
    let mut random = DecorationRandom::legacy(LegacyRandom::new(7));
    place::place_structure(&generator, &expected, &mut region, &mut random, boxed);
    let entities = region.take_entities();
    drop(region);

    let here = |pos| within(boxed, pos, 2) && dimension.area.chunk(pos).is_some();
    let (blocks, new_tiles, _) = made(dimension, &protos, here);
    let planned = given(dimension, &plan);
    let data: Vec<(BlockPos, Compound)> = (plan.block_entities.iter())
        .map(|b| {
            let mut nbt = &b.nbt[..];
            let tag = soulshale_nbt::read::read_network(&mut nbt, &mut Budget::file());
            let Ok(Some(Tag::Compound(tag))) = tag else {
                panic!("the data of {:?}", b.pos);
            };
            (b.pos, tag)
        })
        .collect();
    let of_command = protos.iter().filter(|p| here(p.pos())).flat_map(|p| {
        let tiles = p.block_entities().iter().map(|(pos, data)| (*pos, data));
        tiles.filter(|(pos, _)| new_tiles.contains(&(pos.x, pos.y, pos.z)))
    });
    let missing: Vec<String> = contents(of_command)
        .difference(&contents(data.iter().map(|(pos, data)| (*pos, data))))
        .take(3)
        .cloned()
        .collect();
    println!(
        "{structure}: {pieces} pieces in {bounds:?}, settles {settles}, {} blocks, {} block \
             entities, {} entities, {} chunks",
        planned.len(),
        data.len(),
        plan.entities.len(),
        plan.chunks.len(),
    );
    let differences = blocks.symmetric_difference(&planned).count();
    if differences != 0 || planned.is_empty() {
        failed.push(format!("{structure}: {differences} other blocks"));
    }
    if tiles(&plan) != new_tiles || !missing.is_empty() {
        failed.push(format!("{structure}: other block entities {missing:?}"));
    }
    if kinds(&plan.entities) != kinds(entities.iter().map(|e| &e.nbt)) {
        failed.push(format!("{structure}: other entities"));
    }
    let on_ground = [
        "desert_pyramid",
        "jungle_pyramid",
        "swamp_hut",
        "igloo",
        "shipwreck",
        "ocean_ruin",
        "buried_treasure",
    ];
    assert_eq!(
        settles,
        on_ground.iter().any(|kind| structure.contains(kind)),
        "{structure}"
    );
    failed
}

/// On a stack as large as a plugin's thread has.
fn on_a_thread(run: impl FnOnce() + Send + 'static) {
    let thread = std::thread::Builder::new().stack_size(2 << 20).spawn(run);
    let done = thread.expect("a thread").join();
    done.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

#[test]
fn overworld_structures_equal_the_command() {
    on_a_thread(|| check("overworld"));
}

#[test]
fn nether_structures_equal_the_command() {
    on_a_thread(|| check("the_nether"));
}

#[test]
fn end_structures_equal_the_command() {
    on_a_thread(|| check("the_end"));
}

/// Flat and void worlds have the built-in generator too.
#[test]
fn flat_and_void_structures_equal_the_command() {
    on_a_thread(|| {
        for (name, structures) in [
            (
                "flat",
                &["village_plains", "desert_pyramid", "trial_chambers"][..],
            ),
            ("void", &["trial_chambers"]),
        ] {
            let dimension = Dimension::new(name, &PACKS, SIDE);
            for structure in structures {
                let (start, layout) = starts(&dimension, structure).next().expect("starts");
                let failed = differences(&dimension, structure, start, layout);
                assert!(failed.is_empty(), "{name}: {failed:#?}");
            }
        }
    });
}

/// Without ground a structure is placed the same `OFFSET` blocks higher. A monument stays below the
/// sea level, to which its water goes: above it is dry and lacks what only replaces water. Settling ones take no offset. Where the position of a block is
/// the seed of its damage (`minecraft:rule`, `block_rot`) or of a dried ghast, others are drawn.
#[test]
fn an_offset_moves_every_kind_of_piece() {
    let by_position = [
        "ancient_city",
        "bastion_remnant",
        "end_city",
        "nether_fossil",
        "pillager_outpost",
        "ruined_portal",
        "trail_ruins",
        "trial_chambers",
        "village",
    ];
    for name in ["overworld", "the_nether", "the_end"] {
        let dimension = Dimension::new(name, &PACKS, 1);
        let mut failed = Vec::new();
        for structure in structures().iter().filter(|s| home(s) == name) {
            let (start, first) = starts(&dimension, structure).next().expect("starts");
            if first.settles {
                continue;
            }
            let second = layout_again(&dimension, structure, start);
            assert_eq!(second.bounds, first.bounds);
            let offset = if structure.contains("monument") {
                -OFFSET
            } else {
                OFFSET
            };
            let (min, max) = chunks(first.bounds);
            let (low, high) = (first.bounds.0.y, first.bounds.1.y);
            let xs = min.x - 2..=max.x + 2;
            let empty: Vec<Stored> = xs
                .flat_map(|x| (min.z - 2..=max.z + 2).map(move |z| ChunkPos::new(x, z)))
                .map(|pos| dimension.generator.new_chunk(pos))
                .collect();
            let chunk = |pos: ChunkPos| empty.iter().find(|chunk| chunk.pos == pos);
            let solid = |plan: FeaturePlan, up: i32| -> Blocks {
                let water = [ids::WATER, ids::LAVA, ids::BUBBLE_COLUMN];
                (plan.blocks.iter())
                    .filter(|(pos, state)| {
                        (low + up..=high + up).contains(&pos.y) && !water.contains(&state.block())
                    })
                    .map(|(pos, state)| (pos.x, pos.y - up, pos.z, state.0))
                    .collect()
            };
            let as_laid = solid(place(first, 3, 0, &chunk).expect("placed"), 0);
            let moved = solid(place(second, 3, offset, &chunk).expect("placed"), offset);
            let all = as_laid.len();
            let other = as_laid.symmetric_difference(&moved).count();
            let places = |blocks: Blocks| -> BTreeSet<(i32, i32, i32)> {
                blocks.into_iter().map(|(x, y, z, _)| (x, y, z)).collect()
            };
            let (as_laid, moved) = (places(as_laid), places(moved));
            let elsewhere: Vec<_> = as_laid.symmetric_difference(&moved).collect();
            println!(
                "{structure} from {low} to {high}: {all} blocks, {other} others, {} elsewhere",
                elsewhere.len()
            );
            let drawn = by_position.iter().any(|kind| structure.contains(kind));
            if all == 0
                || (if drawn {
                    elsewhere.len() * 4 > all
                } else {
                    other > 0
                })
            {
                let some = &elsewhere[..elsewhere.len().min(4)];
                failed.push(format!("{structure}: {other} of {all}, {some:?}"));
            }
        }
        assert!(failed.is_empty(), "{failed:#?}");
    }
}

/// One chunk around the box gives the whole structure. On an area with just the chunks of the box
/// nothing is written elsewhere, and what would be read elsewhere is an error, no panic. Without one
/// of them it is not placed.
#[test]
fn a_structure_stays_in_its_area() {
    let dimension = Dimension::new("overworld", &PACKS, SIDE);
    let mut placed = 0;
    for structure in structures().iter().filter(|s| home(s) == "overworld") {
        let Some((start, first)) = starts(&dimension, structure).next() else {
            continue;
        };
        if square(4).all(|pos| pos != start) {
            continue;
        }
        let boxed = chunks(first.bounds);
        let area = &dimension.area;
        let lay_out = || layout_again(&dimension, structure, start);
        let around = |more| {
            let chunk = |pos| area.chunk(pos).filter(|_| within(boxed, pos, more));
            place(lay_out(), 7, 0, &chunk).expect("placed")
        };
        let blocks = |plan: FeaturePlan| -> BTreeSet<_> {
            (plan.blocks.iter().map(|(p, s)| (p.x, p.y, p.z, s.0))).collect()
        };
        let (one, all) = (blocks(around(1)), blocks(around(SIDE)));
        let other = one.symmetric_difference(&all).count();
        println!(
            "{structure}: {other} of {} blocks need more than a chunk around",
            all.len()
        );
        assert_eq!(other, 0, "{structure}");
        let chunk = |pos: ChunkPos| dimension.area.chunk(pos).filter(|_| within(boxed, pos, 0));
        match place(first, 7, 0, &chunk) {
            Ok(plan) => {
                placed += 1;
                assert!(plan.chunks.iter().all(|c| within(boxed, c.pos, 0)));
                given(&dimension, &plan);
            }
            Err(e) => {
                assert!(matches!(e, PlanError::OutOfReach), "{structure}: {e:?}");
                println!("{structure} reads around its box");
            }
        }
        let second = layout_again(&dimension, structure, start);
        let corner = boxed.1;
        let cut = |pos: ChunkPos| dimension.area.chunk(pos).filter(|_| pos != corner);
        let refused = place(second, 7, 0, &cut);
        assert!(matches!(refused, Err(PlanError::OutOfReach)), "{structure}");
    }
    assert!(placed > 20, "{placed}");
}

#[test]
fn a_layout_names_what_is_wrong() {
    let dimension = Dimension::new("the_end", &PACKS, 1);
    let lay_out = |structure: &str, chunk: ChunkPos| {
        let laid = dimension.generator.lay_out(structure, chunk, "test");
        laid.map(|layout| layout.pieces)
    };
    let here = ChunkPos::new(0, 0);
    assert_eq!(lay_out("test:none", here), Err(LayoutError::Unknown));
    // No land.
    let sea = ChunkPos::new(40, 0);
    assert_eq!(lay_out("end_city", sea), Err(LayoutError::NoStart));
}
