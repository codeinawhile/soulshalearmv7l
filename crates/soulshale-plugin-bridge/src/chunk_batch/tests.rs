//! `chunks.read` and `chunks.write` on a loaded level.

use std::sync::Arc;

use soulshale_abi::status;
use soulshale_chunk::{Chunk, ChunkLight, DensePool, Section};
use soulshale_data::block::BlockId;
use soulshale_game::hooks::HookWorld;
use soulshale_plugin_host::EditSource;
use soulshale_plugin_host::api::chunks::{ChunkRead, ChunkWrite, SectionRead, SectionWrite};

use super::{read_blocks, read_loaded, read_sections, write_loaded, write_sections};
use crate::LevelView;
use crate::items::Stacks;
use crate::test_level::flat_level;

/// Reads the bottom section of chunk `x`, `z` through `view`; the states it holds.
fn read_bottom(view: &LevelView<'_>, x: i32, z: i32, load: bool) -> Result<Vec<u32>, i32> {
    let (mut palette, mut indices) = (vec![0u32; 4096], vec![0u16; 4096]);
    let mut read = ChunkRead {
        x,
        z,
        load,
        sections: vec![SectionRead {
            y: -4,
            palette: &mut palette,
            palette_len: 0,
            indices: &mut indices,
            biomes: None,
        }],
        block_entities: Some(Vec::new()),
    };
    read_loaded(view, &mut read)?;
    let len = read.sections[0].palette_len as usize;
    Ok(palette[..len].to_vec())
}

#[test]
fn a_read_only_view_reads_loaded_chunks() {
    let level = flat_level();
    let stacks = Stacks::default();
    let view = LevelView::new(HookWorld::of(&level), 0, 0, &stacks);
    let states = read_bottom(&view, 0, 0, true).expect("the loaded chunk reads with LOAD too");
    let bedrock = u32::from(
        BlockId::by_name("minecraft:bedrock")
            .expect("bedrock")
            .default_state()
            .0,
    );
    assert!(states.contains(&bedrock), "{states:?}");
    assert_eq!(
        read_bottom(&view, 0, 0, false).map(|s| s.len()),
        Ok(states.len())
    );
    // A chunk that is not loaded: loading it is the owner's, without LOAD it is not loaded.
    assert_eq!(
        read_bottom(&view, 1000, 1000, true),
        Err(status::WRONG_OWNER)
    );
    assert_eq!(
        read_bottom(&view, 1000, 1000, false),
        Err(status::NOT_LOADED)
    );
    // Outside the world, up to the integer limits.
    for c in [i32::MIN, -1_875_001, 1_875_000, i32::MAX] {
        for (x, z) in [(c, 0), (0, c)] {
            assert_eq!(
                read_bottom(&view, x, z, false),
                Err(status::INVALID_ARGUMENT),
                "{x} {z}"
            );
        }
    }
    // A view without the level reads nothing.
    let none = LevelView::new(HookWorld::NONE, 0, 0, &stacks);
    assert_eq!(read_bottom(&none, 0, 0, false), Err(status::WRONG_OWNER));
}

/// The biomes of a section as `chunks.read` gives them, 64 or 4096.
fn biomes(level: &soulshale_game::level::Level, count: usize) -> Vec<u32> {
    let (mut palette, mut indices) = (vec![0u32; 4096], vec![0u16; 4096]);
    let mut out = vec![0u32; count];
    let mut read = ChunkRead {
        x: 0,
        z: 0,
        load: false,
        sections: vec![SectionRead {
            y: -4,
            palette: &mut palette,
            palette_len: 0,
            indices: &mut indices,
            biomes: Some(&mut out),
        }],
        block_entities: None,
    };
    read_sections(level, soulshale_base::ChunkPos::new(0, 0), &mut read).expect("a loaded chunk");
    out
}

/// A write of one section of chunk 0, 0.
fn write<'a>(section: SectionWrite<'a>, entities: &[&str], replace: bool) -> ChunkWrite<'a> {
    ChunkWrite {
        x: 0,
        z: 0,
        load: false,
        update: false,
        sections: vec![section],
        replace_block_entities: replace,
        block_entities: entities
            .iter()
            .map(|s| soulshale_nbt::snbt::parse_compound(s).expect("snbt"))
            .collect(),
    }
}

/// A chunk that is not loaded is `NOT_LOADED`, one outside the world `INVALID_ARGUMENT`, also
/// with `LOAD` (which loads nothing there).
#[test]
fn a_write_names_why_it_has_no_chunk() {
    let mut level = flat_level();
    let mut wrote = |x, z, load| {
        let section = SectionWrite {
            y: -4,
            palette: &[],
            indices: None,
            biomes: None,
        };
        let mut write = write(section, &[], false);
        (write.x, write.z, write.load) = (x, z, load);
        write_sections(&mut level, &write, 2)
    };
    assert_eq!(wrote(0, 0, false), Ok(0));
    assert_eq!(wrote(1000, 1000, false), Err(status::NOT_LOADED));
    for c in [i32::MIN, -1_875_001, 1_875_000, i32::MAX] {
        for (x, z) in [(c, 0), (0, c)] {
            for load in [false, true] {
                assert_eq!(wrote(x, z, load), Err(status::INVALID_ARGUMENT), "{x} {z}");
            }
        }
    }
}

/// A view an event lends its level (a chunk's load event) writes loaded chunks and loads none;
/// one that only reads writes nothing.
#[test]
fn a_view_writes_where_its_level_is_lent() {
    let mut level = flat_level();
    let stacks = Stacks::default();
    let stone = BlockId::by_name("minecraft:stone").expect("stone");
    let palette = [u32::from(stone.default_state().0)];
    let indices = vec![0u16; 4096];
    let section = || SectionWrite {
        y: 0,
        palette: &palette,
        indices: Some(&indices),
        biomes: None,
    };
    let mut read_only = LevelView::new(HookWorld::of(&level), 0, 0, &stacks);
    let to = |x, load| ChunkWrite {
        x,
        load,
        ..write(section(), &[], false)
    };
    assert_eq!(
        write_loaded(&mut read_only, &to(0, false), &EditSource::NONE),
        Err(status::WRONG_OWNER)
    );
    let mut lent = LevelView::new(HookWorld::NONE, 0, 0, &stacks);
    lent.level_mut = Some(&mut level);
    assert_eq!(
        write_loaded(&mut lent, &to(0, true), &EditSource::NONE),
        Ok(4096)
    );
    assert_eq!(
        write_loaded(&mut lent, &to(1000, true), &EditSource::NONE),
        Err(status::WRONG_OWNER)
    );
    assert_eq!(
        write_loaded(&mut lent, &to(1000, false), &EditSource::NONE),
        Err(status::NOT_LOADED)
    );
    assert_eq!(
        level.block(soulshale_base::BlockPos::new(3, 5, 3)),
        stone.default_state()
    );
}

/// Light and properties of a block outside loaded chunks are `NOT_LOADED` too.
#[test]
fn block_reads_outside_loaded_chunks_are_not_loaded() {
    let level = flat_level();
    let stacks = Stacks::default();
    let view = LevelView::new(HookWorld::of(&level), 0, 0, &stacks);
    for x in [16_000, i32::MIN, i32::MAX] {
        let light = crate::biomes_light::light(&view, [x, 0, 0]);
        assert_eq!(light, Err(status::NOT_LOADED), "{x}");
        let pos = soulshale_abi::BlockPos { x, y: 0, z: 0 };
        let prop = soulshale_abi::blocks::block_prop::TEMPERATURE;
        let prop = crate::block_props::get(&view, pos, prop).map_err(|e| e.code);
        assert_eq!(prop.err(), Some(status::NOT_LOADED), "{x}");
    }
}

#[test]
fn biomes_are_written_and_read_per_block() {
    let mut level = flat_level();
    let old = biomes(&level, 4096);
    let Some(other) = (0..2).find(|b| *b != old[0]) else {
        unreachable!("one of two biomes is another one");
    };
    let at = (5 * 16 + 6) * 16 + 7;
    let mut new = vec![u32::MAX; 4096];
    new[at] = other;
    let section = |biomes| SectionWrite {
        y: -4,
        palette: &[],
        indices: None,
        biomes: Some(biomes),
    };
    assert_eq!(
        write_sections(&mut level, &write(section(&new), &[], false), 2),
        Ok(0)
    );
    let now = biomes(&level, 4096);
    assert!((0..4096).all(|i| now[i] == if i == at { other } else { old[i] }));
    // The cell keeps its first block's biome in the 4³ form; written in it, all 64 blocks change.
    let cells = biomes(&level, 64);
    let cell = (4 + 6 / 4) * 4 + 7 / 4;
    assert_eq!(cells[cell], old[0]);
    let mut new = vec![u32::MAX; 64];
    new[cell] = other;
    assert_eq!(
        write_sections(&mut level, &write(section(&new), &[], false), 2),
        Ok(0)
    );
    let changed = biomes(&level, 4096).iter().filter(|&&b| b == other).count();
    assert_eq!(changed, 64);
}

#[test]
fn block_entity_data_is_merged_or_replaced() {
    let mut level = flat_level();
    let chest = BlockId::by_name("minecraft:chest")
        .expect("chest")
        .default_state();
    let mut indices = vec![0u16; 4096];
    indices[(8 * 16 + 2) * 16 + 1] = 1;
    let palette = [u32::MAX, u32::from(chest.0)];
    let section = SectionWrite {
        y: -4,
        palette: &palette,
        indices: Some(&indices),
        biomes: None,
    };
    let at = soulshale_base::BlockPos::new(1, -56, 2);
    let filled =
        "{x:1,y:-56,z:2,CustomName:\"A\",Items:[{Slot:0b,id:\"minecraft:stone\",count:64}]}";
    assert_eq!(
        write_sections(&mut level, &write(section, &[filled], true), 2),
        Ok(1)
    );
    let names = |level: &soulshale_game::level::Level| {
        let nbt = level.block_entity_nbt(at).expect("a chest");
        let items = match nbt.get("Items") {
            Some(soulshale_nbt::Tag::List(l)) => l.0.len(),
            _ => 0,
        };
        (nbt.get("CustomName").is_some(), items)
    };
    assert_eq!(names(&level), (true, 1));
    let empty = "{x:1,y:-56,z:2}";
    assert_eq!(
        write_sections(&mut level, &write(section, &[empty], false), 2),
        Ok(0)
    );
    assert_eq!(names(&level), (true, 1));
    // Data of another chunk or without a position: nothing is written.
    for bad in ["{x:17,y:-56,z:2}", "{x:1,z:2}", "{x:1,y:4000,z:2}"] {
        assert_eq!(
            write_sections(&mut level, &write(section, &[empty, bad], true), 2),
            Err(status::INVALID_ARGUMENT)
        );
        assert_eq!(names(&level), (true, 1));
    }
    // The id and position in the data never move or change the block entity.
    let other = "{x:1,y:-56,z:2,id:\"minecraft:furnace\"}";
    assert_eq!(
        write_sections(&mut level, &write(section, &[other], true), 2),
        Ok(0)
    );
    assert_eq!(names(&level), (false, 0));
    let around = soulshale_base::Aabb::new(-2.0, -60.0, -2.0, 6.0, -50.0, 6.0);
    assert_eq!(
        soulshale_game::block::count_entities(&level, &around, false),
        0,
        "replaced contents never drop"
    );
}

/// Every form a section's blocks can have reads as palette and indices of its states, whatever
/// the buffers held before: one state everywhere (also dense air, and one state written block by
/// block), and mixed ones.
#[test]
fn uniform_and_mixed_sections_read_alike() {
    soulshale_chunk::facts::install_vanilla(&[], &[], 1);
    let state = |name| BlockId::by_name(name).expect(name).default_state().0;
    let (stone, glass) = (state("minecraft:stone"), state("minecraft:glass"));
    let entry = |i: u16| {
        let (x, z) = (u32::from(i & 15), u32::from((i >> 4) & 15));
        (x, i32::from(i >> 8), z)
    };
    let mut paletted = Chunk::new(0, 64, 1, 0);
    let dense = DensePool::new(1)
        .from_columns(&vec![0; 256 * 64], 64, |_| true)
        .expect("dense blocks");
    let light = ChunkLight::new(4);
    let mut dense = Chunk::from_dense(
        0,
        paletted.biome_sections().to_vec(),
        dense,
        light,
        Default::default(),
    );
    for chunk in [&mut paletted, &mut dense] {
        // Section 0 stays air, 1 is all stone, 2 begins with glass, 3 holds one block.
        for i in 0..4096 {
            let (x, y, z) = entry(i);
            chunk.set_block(x, 16 + y, z, stone);
            chunk.set_block(x, 32 + y, z, if i % 3 == 0 { glass } else { stone });
        }
        chunk.set_block(15, 63, 15, glass);
    }
    let shared = Arc::new(Section::new(stone, 1));
    let light = ChunkLight::new(4);
    let shared = Chunk::from_sections(0, vec![shared; 4], light);
    assert!(dense.is_dense() && shared.section_blocks(1).single() == Some(stone));
    for (form, chunk) in [("paletted", &paletted), ("dense", &dense), ("one", &shared)] {
        for y in 0..4 {
            let (mut palette, mut indices) = (vec![9u32; 4096], vec![9u16; 4096]);
            let mut biomes = vec![9u32; 64];
            let mut read = [SectionRead {
                y,
                palette: &mut palette,
                palette_len: 9,
                indices: &mut indices,
                biomes: Some(&mut biomes),
            }];
            read_blocks(chunk, &mut read).expect("inside the height");
            let len = read[0].palette_len as usize;
            let mut expected = Vec::new();
            for i in 0..4096 {
                let (x, by, z) = entry(i);
                let block = u32::from(chunk.block(x, y * 16 + by, z).expect("inside"));
                assert_eq!(
                    palette[usize::from(indices[usize::from(i)])],
                    block,
                    "{form} {y} {i}"
                );
                if !expected.contains(&block) {
                    expected.push(block);
                }
            }
            assert_eq!(palette[..len], expected, "{form} {y}: in order, each once");
            assert_eq!(biomes, [1; 64], "{form} {y}");
        }
    }
}
