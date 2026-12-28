//! The block packets of sections written at once: byte for byte those of the same blocks
//! written a few at a time.

use super::*;
use soulshale_config::{AntiXrayMode, Profile, RuleSet, WorldRules};
use soulshale_data::block::BlockId;

use crate::chunk_packets::ChunkPackets;

const CHUNK: ChunkPos = ChunkPos::new(0, 0);

fn state(name: &str) -> BlockState {
    BlockId::by_name(name).expect(name).default_state()
}

fn level() -> Level {
    level_of(crate::anti_xray::tests::flat_chunks())
}

fn level_of(chunks: soulshale_world::chunks::Chunks) -> Level {
    Level::new(
        chunks,
        soulshale_game::level::LevelSettings::default(),
        Arc::new(soulshale_game::block::Behaviours::vanilla()),
        Arc::new(soulshale_world::entity::NetworkIds::new()),
        0,
    )
}

/// Writes `new` to a section, `at_once` blocks per call.
fn write(level: &mut Level, y: i32, at_once: usize, new: impl Fn(usize) -> Option<BlockState>) {
    for from in (0..4096usize).step_by(at_once) {
        let part = from..from + at_once;
        level
            .set_section_blocks(CHUNK, y, |i| {
                new(i).filter(|_| part.contains(&i)).map(|state| state.0)
            })
            .expect("a loaded chunk");
    }
}

/// What a tick sends of the changes `change` makes with so many blocks per call; `later`
/// changes blocks after the packets' states were read. Then what the next tick sends.
fn sent(
    at_once: usize,
    anti_xray: bool,
    change: impl Fn(&mut Level, usize),
    later: impl Fn(&mut Level, usize),
) -> Vec<Vec<Vec<u8>>> {
    let mut level = level();
    let mut packets = ChunkPackets::default();
    let mut rules = WorldRules::for_profile(Profile::Balanced);
    rules.anti_xray.engine_mode = if anti_xray {
        AntiXrayMode::Hide
    } else {
        AntiXrayMode::Disabled
    };
    packets.set_anti_xray(&rules.anti_xray, "minecraft:overworld");
    let mut updates = WorldUpdates::default();
    change(&mut level, at_once);
    let mut ticks = Vec::new();
    for tick in 0..2 {
        updates.chunk_source_tick(&mut level);
        if tick == 0 {
            later(&mut level, at_once);
        }
        let (light, ready) = updates.light_and_ready();
        packets.invalidate(&mut level.chunks, light, ready);
        let mut output = LevelOutput {
            changed: std::mem::take(&mut updates.ready),
            ..LevelOutput::default()
        };
        updates.encode_chunks(&level, &mut output, |_| true);
        let mut chunks: Vec<_> = updates.per_chunk.drain().collect();
        chunks.sort_unstable_by_key(|(pos, _)| *pos);
        ticks.push(
            chunks
                .iter()
                .flat_map(|(_, updates)| updates.blocks.iter().map(|p| p.body().to_vec()))
                .collect(),
        );
    }
    ticks
}

fn assert_same_packets(
    anti_xray: bool,
    change: impl Fn(&mut Level, usize) + Copy,
    later: impl Fn(&mut Level, usize) + Copy,
) -> Vec<Vec<Vec<u8>>> {
    let expected = sent(128, anti_xray, change, later);
    assert_ne!(expected[0].len(), 0);
    assert_eq!(sent(4096, anti_xray, change, later), expected);
    expected
}

fn single(level: &mut Level, x: i32, y: i32, z: i32, name: &str) {
    level.set_block(
        BlockPos::new(x, y, z),
        state(name),
        soulshale_game::level::update::CLIENTS,
    );
}

#[test]
fn sections_written_at_once_send_the_same_packets() {
    let mixed = |i: usize| {
        let names = [
            "minecraft:stone",
            "minecraft:dirt",
            "minecraft:chest",
            "minecraft:air",
        ];
        (!i.is_multiple_of(7)).then(|| state(names[i % 4]))
    };
    let stone = |_| Some(state("minecraft:stone"));
    let nothing = |_: &mut Level, _| {};
    // Alone, all blocks and some.
    let whole = |level: &mut Level, n| write(level, 0, n, stone);
    let some = |level: &mut Level, n| write(level, -4, n, mixed);
    assert_same_packets(false, whole, nothing);
    assert_same_packets(false, some, nothing);
    // Blocks changed before and after it, the section twice.
    let before = |level: &mut Level, n| {
        single(level, 9, 3, 9, "minecraft:dirt");
        single(level, 1, 2, 3, "minecraft:gold_block");
        write(level, 0, n, stone);
    };
    let after = |level: &mut Level, n| {
        write(level, 0, n, mixed);
        single(level, 0, 0, 0, "minecraft:gold_block");
        single(level, 9, 3, 9, "minecraft:dirt");
    };
    let twice = |level: &mut Level, n| {
        write(level, 0, n, stone);
        write(level, 0, n, mixed);
    };
    assert_same_packets(false, before, nothing);
    assert_same_packets(false, after, nothing);
    assert_same_packets(false, twice, nothing);
    // Changed after the chunk source tick: goes out with the next one.
    let ticks = assert_same_packets(false, whole, some);
    assert_ne!(ticks[1].len(), 0);
    let ticks = assert_same_packets(false, whole, twice);
    assert_ne!(ticks[1].len(), 0);
}

#[test]
fn anti_xray_reveals_the_same_blocks_around_a_section() {
    // Ores in the ground of this chunk and the ones next to it, then air up to the border.
    let ores = |level: &mut Level| {
        for (x, z) in [(-1, 4), (16, 5), (6, -1), (7, 16), (3, 3)] {
            single(level, x, -65 + 2, z, "minecraft:diamond_ore");
        }
    };
    let dig = |level: &mut Level, n| {
        ores(level);
        write(level, -4, n, |i| (i >> 8 > 0).then_some(BlockState::AIR));
    };
    let ticks = assert_same_packets(true, dig, |_, _| {});
    // The neighbours' ores became visible.
    assert!(ticks[0].len() > 1);
}

#[test]
fn a_section_nobody_sees_makes_no_packets() {
    for seen in [true, false] {
        let mut level = level();
        write(&mut level, 0, 4096, |_| Some(state("minecraft:oak_sign")));
        single(&mut level, 1, 40, 1, "minecraft:oak_sign");
        let mut updates = WorldUpdates::default();
        updates.chunk_source_tick(&mut level);
        let mut output = std::mem::take(level.output());
        output.changed = std::mem::take(&mut updates.ready);
        assert_eq!(output.block_entity_updates.len(), 4097);
        updates.encode_chunks(&level, &mut output, |chunk| {
            assert_eq!(chunk, CHUNK);
            seen
        });
        // A block changed alone is made ready either way: with its block entity two packets.
        let packets = updates.per_chunk[&CHUNK].blocks.len();
        assert_eq!(packets, if seen { 1 + 4096 + 2 } else { 2 });
        assert_eq!(output.block_entity_updates.len(), 0);
    }
}

/// Between an edit and its light, no packet carries the light layers no block keeps any more: a
/// client would use them for what is built there next. Built over before the light is there,
/// they go out once it is.
#[test]
fn light_of_blocks_that_are_gone_is_left_out() {
    let chunks = crate::anti_xray::tests::flat_chunks_with(|info| {
        Arc::new(soulshale_light::BfsLightEngine::new(info))
    });
    let mut level = level_of(chunks);
    let stone = |_| Some(state("minecraft:stone"));
    // The chunk next to the changed one: the blocks there keep its layers 4 to 6.
    let beside = ChunkPos::new(1, 0);
    let mut layers = SectionMask::default();
    (4..7).for_each(|layer| layers.set(layer));
    let mut packets = ChunkPackets::default();
    let mut updates = WorldUpdates::default();
    let mut settle = |level: &mut Level, packets: &mut ChunkPackets, changed: bool| {
        updates.owe_light(packets.left_out());
        updates.light.clear();
        level.chunks.take_light_changes(&mut updates.light);
        packets.invalidate(&mut level.chunks, &updates.light, &mut Changes::default());
        if changed {
            let (sky, block) = (layers, layers);
            let change = LightChange {
                sky,
                block,
                stamp: 0,
            };
            updates.light.push((beside, change));
        }
        updates.per_chunk.clear();
        updates.encode_chunks(level, &mut LevelOutput::default(), |_| true);
        updates
            .per_chunk
            .get(&beside)
            .is_some_and(|u| u.light.is_some())
    };
    let light_sent = |level: &Level, packets: &ChunkPackets, left_out: &SectionMask| {
        let source = packets.source(&level.chunks, &level.block_entities);
        let packet = soulshale_game::player::ChunkSource::chunk_packet(&source, beside).unwrap();
        let light = level.chunks.chunk(beside).unwrap().chunk.light();
        let mut expected = Vec::new();
        soulshale_chunk::packet::encode_light_data(&mut expected, &light.without_layers(left_out));
        packet.body().ends_with(&expected)
    };
    let none = SectionMask::default();
    write(&mut level, 0, 4096, stone);
    level.chunks.flush_light();
    assert!(settle(&mut level, &mut packets, true));
    assert_eq!(level.chunks.stale_layers(beside), none);
    assert!(light_sent(&level, &packets, &none));

    write(&mut level, 0, 4096, |_| Some(BlockState::AIR));
    assert_eq!(level.chunks.stale_layers(beside), layers);
    assert!(!settle(&mut level, &mut packets, true));
    assert!(light_sent(&level, &packets, &layers));

    // Kept again: the cached packet of the chunk beside goes as well.
    write(&mut level, 0, 4096, stone);
    assert_eq!(level.chunks.stale_layers(beside), none);
    assert!(settle(&mut level, &mut packets, true));
    assert!(light_sent(&level, &packets, &none));
    // The light is what it was, so only what was left out goes out.
    level.chunks.flush_light();
    assert!(settle(&mut level, &mut packets, false));
    assert!(!settle(&mut level, &mut packets, false));
}

/// A chunk packet between an edit and its light also lacks the old light that only blocks of a
/// chunk around keep: the client may get that chunk once they are gone. It follows with the light
/// of the edit, also where later changes keep more light coming.
#[test]
fn light_only_chunks_around_keep_follows_the_chunk() {
    let chunks = crate::anti_xray::tests::flat_chunks_with(|info| {
        Arc::new(soulshale_light::BfsLightEngine::new(info))
    });
    let mut level = level_of(chunks);
    let stone = Some(state("minecraft:stone").0);
    let beside = ChunkPos::new(1, 0);
    let mut packets = ChunkPackets::default();
    let mut updates = WorldUpdates::default();
    let mut tick = |level: &mut Level, packets: &mut ChunkPackets| {
        updates.owe_light(packets.left_out());
        updates.light.clear();
        level.chunks.take_light_changes(&mut updates.light);
        packets.invalidate(&mut level.chunks, &updates.light, &mut Changes::default());
        // Only what is owed.
        updates.light.clear();
        updates.per_chunk.clear();
        updates.encode_chunks(level, &mut LevelOutput::default(), |_| true);
        let chunk = updates.per_chunk.get(&CHUNK);
        chunk.is_some_and(|chunk| chunk.light.is_some())
    };
    for chunk in [CHUNK, beside] {
        assert!(level.set_section_blocks(chunk, 0, |_| stone).is_some());
    }
    level.chunks.flush_light();
    assert!(!tick(&mut level, &mut packets));
    assert!(level.chunks.packet_leaves_out(CHUNK).is_empty());

    write(&mut level, 0, 4096, |_| Some(BlockState::AIR));
    assert!(level.chunks.stale_layers(CHUNK).is_empty());
    let left_out = level.chunks.packet_leaves_out(CHUNK);
    assert!(left_out.contains(5), "the dark of the blocks that are gone");
    let source = packets.source(&level.chunks, &level.block_entities);
    let packet = soulshale_game::player::ChunkSource::chunk_packet(&source, CHUNK).unwrap();
    let light = level.chunks.chunk(CHUNK).unwrap().chunk.light();
    let mut expected = Vec::new();
    soulshale_chunk::packet::encode_light_data(&mut expected, &light.without_layers(&left_out));
    assert!(packet.body().ends_with(&expected));

    assert!(
        !tick(&mut level, &mut packets),
        "the light is still to come"
    );
    level.chunks.flush_light();
    single(&mut level, 20, 1, 1, "minecraft:air");
    assert!(level.chunks.relight_reaches(CHUNK));
    assert!(tick(&mut level, &mut packets));
    assert!(!tick(&mut level, &mut packets));
}
