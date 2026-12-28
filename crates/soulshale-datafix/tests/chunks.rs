//! Chunk records plugins keep themselves through [`upgrade_chunk_record`]: what they become, what
//! is refused, and the time and memory hostile ones take. The deepest ones are in `records.rs`.

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    reason = "test code builds its records by hand"
)]

use std::time::{Duration, Instant};

use soulshale_base::peak_alloc::{Tracking, peak};
use soulshale_data::version::DATA_VERSION;
use soulshale_datafix::{MAX_CHUNK_NBT, RecordError, upgrade_chunk_record};
use soulshale_nbt::read::{MAX_DEPTH, read_named};
use soulshale_nbt::write::write_named;
use soulshale_nbt::{Budget, Compound, List, Tag, snbt};

#[global_allocator]
static ALLOC: Tracking = Tracking;

const V1_12_2: i32 = 1343;
const V1_13_2: i32 = 1631;
const V1_16_5: i32 = 2586;
const V1_17_1: i32 = 2730;
const V1_20_1: i32 = 3465;

const OVERWORLD: &str = "minecraft:overworld";
const NOISE: &str = "minecraft:noise";

fn c() -> Compound {
    Compound::new()
}

fn bytes(record: &Compound) -> Vec<u8> {
    let mut out = Vec::new();
    write_named("", record, &mut out).unwrap();
    out
}

fn read(nbt: &[u8]) -> Compound {
    read_named(&mut { nbt }, &mut Budget::new(u64::MAX, MAX_DEPTH)).unwrap()
}

fn compounds(entries: impl IntoIterator<Item = Compound>) -> List {
    List(entries.into_iter().map(Tag::Compound).collect())
}

/// A chunk at 3, -2 with `fields`, where its version has them.
fn chunk(version: i32, fields: Compound) -> Compound {
    let mut fields = fields.with("xPos", 3).with("zPos", -2);
    let root = c().with("DataVersion", version);
    if version < 2842 {
        return root.with("Level", fields);
    }
    fields.insert("DataVersion", version);
    fields
}

fn upgrade(chunk: &Compound) -> Result<Vec<u8>, RecordError> {
    upgrade_chunk_record(OVERWORLD, NOISE, &bytes(chunk)).map(std::borrow::Cow::into_owned)
}

#[track_caller]
fn upgraded(chunk: &Compound) -> Compound {
    let root = read(&upgrade(chunk).unwrap());
    assert_eq!(root.get("DataVersion"), Some(&Tag::Int(DATA_VERSION)));
    assert_eq!(root.get("xPos"), Some(&Tag::Int(3)));
    assert_eq!(root.get("zPos"), Some(&Tag::Int(-2)));
    root
}

fn list<'a>(c: &'a Compound, key: &str) -> &'a [Tag] {
    match c.get(key) {
        Some(Tag::List(list)) => &list.0,
        _ => &[],
    }
}

/// The section `y` of an upgraded chunk.
fn section(root: &Compound, y: i64) -> &Compound {
    let mut sections = list(root, "sections").iter().filter_map(Tag::as_compound);
    sections
        .find(|s| s.get("Y").and_then(Tag::as_i64) == Some(y))
        .unwrap()
}

fn palette(section: &Compound) -> &[Tag] {
    list(
        section.get("block_states").unwrap().as_compound().unwrap(),
        "palette",
    )
}

/// The block state at a position of an upgraded section, as sorted SNBT.
fn block(section: &Compound, x: usize, y: usize, z: usize) -> String {
    let palette = palette(section);
    let states = section.get("block_states").unwrap().as_compound().unwrap();
    let index = match states.get("data") {
        Some(Tag::LongArray(data)) => {
            let bits = palette.len().next_power_of_two().ilog2().max(4) as usize;
            let (at, per_long) = ((y << 4 | z) << 4 | x, 64 / bits);
            let word = data[at / per_long].cast_unsigned();
            usize::try_from(word >> (at % per_long * bits) & ((1 << bits) - 1)).unwrap()
        }
        _ => 0,
    };
    palette
        .get(index)
        .map_or_else(|| "outside the palette".to_owned(), snbt::to_sorted_string)
}

/// A 1.12 section `y` of the blocks `(position, id, metadata)`, air elsewhere.
fn numeric_section(y: i8, blocks: &[(usize, u8, u8)]) -> Compound {
    let mut ids = vec![0i8; 4096];
    let mut data = vec![0i8; 2048];
    for &(at, id, meta) in blocks {
        ids[at] = id.cast_signed();
        data[at / 2] |= (meta << (at % 2 * 4)).cast_signed();
    }
    c().with("Y", y)
        .with("Blocks", Tag::ByteArray(ids))
        .with("Data", Tag::ByteArray(data))
}

/// The states 1.12 kept in block entities or in the other half of a block.
#[test]
fn a_1_12_chunk_gets_the_states_of_its_block_entities() {
    // A row along x at y 65: bed, flower pot, skull on the floor, and a door two blocks high.
    let at = |x: usize, y: usize| (y & 15) << 8 | x;
    let entity = |id: &str, x: i32| {
        c().with("id", id)
            .with("x", 48 + x)
            .with("y", 65)
            .with("z", -32)
    };
    let old = chunk(
        V1_12_2,
        c().with("TerrainPopulated", true)
            .with("LightPopulated", true)
            .with("Biomes", Tag::ByteArray(vec![4; 256]))
            .with(
                "Sections",
                compounds([numeric_section(
                    4,
                    &[
                        (at(0, 1), 26, 8),
                        (at(1, 1), 140, 0),
                        (at(2, 1), 144, 1),
                        (at(3, 1), 64, 1),
                        (at(3, 2), 64, 9),
                    ],
                )]),
            )
            .with(
                "TileEntities",
                compounds([
                    entity("minecraft:bed", 0).with("color", 4),
                    entity("minecraft:flower_pot", 1)
                        .with("Item", "minecraft:red_flower")
                        .with("Data", 2),
                    entity("minecraft:skull", 2)
                        .with("SkullType", 4i8)
                        .with("Rot", 5i8),
                ]),
            ),
    );
    let root = upgraded(&old);
    let blocks = section(&root, 4);
    for (x, y, parts) in [
        (0, 1, &["yellow_bed", "part:\"head\""][..]),
        (1, 1, &["potted_allium"]),
        (2, 1, &["creeper_head", "rotation:\"5\""]),
        (3, 1, &["oak_door", "half:\"lower\"", "hinge:\"right\""]),
        (3, 2, &["oak_door", "half:\"upper\"", "facing:\"south\""]),
        (4, 1, &["minecraft:air"]),
    ] {
        let state = block(blocks, x, y, 0);
        for part in parts {
            assert!(state.contains(part), "{part} in {state}");
        }
    }
    // The pot and the bed are blocks alone today.
    let entities = list(&root, "block_entities");
    assert_eq!(entities.len(), 1, "{entities:?}");
}

/// The same block in the palettes of 1.13 to 1.20.
#[test]
fn chunks_of_every_format_are_upgraded() {
    for (version, sections, states, data, name) in [
        (V1_13_2, "Sections", "Palette", "BlockStates", "grass_path"),
        (V1_16_5, "Sections", "Palette", "BlockStates", "grass_path"),
        (V1_20_1, "sections", "palette", "data", "grass"),
    ] {
        let new = if name == "grass" {
            "short_grass"
        } else {
            "dirt_path"
        };
        let old_palette =
            compounds(["stone", name].map(|n| c().with("Name", format!("minecraft:{n}"))));
        let mut longs = vec![0i64; 256];
        longs[0] = 1 << 4;
        let container = c().with(states, old_palette).with(data, longs);
        let section_ = if sections == "sections" {
            c().with("block_states", container)
        } else {
            container
        };
        let status = if version == V1_20_1 {
            "minecraft:full"
        } else {
            "full"
        };
        let old = chunk(
            version,
            c().with("Status", status)
                .with(sections, compounds([section_.with("Y", 4i8)])),
        );
        let root = upgraded(&old);
        let section = section(&root, 4);
        assert!(block(section, 0, 0, 0).contains("minecraft:stone"));
        let state = block(section, 1, 0, 0);
        assert!(
            state.contains(&format!("minecraft:{new}")),
            "{version}: {state}"
        );
    }
}

/// A chunk of an unfinished format, a mod's content and one of today.
#[test]
fn unknown_content_stays() {
    let old = chunk(
        V1_16_5,
        c().with("Status", "full")
            .with(
                "Sections",
                compounds([c()
                    .with("Y", 0i8)
                    .with("Palette", compounds([c().with("Name", "mod:ore")]))
                    .with("BlockStates", vec![0i64; 256])]),
            )
            .with("TileEntities", compounds([c().with("id", "mod:machine")]))
            .with("Entities", compounds([c().with("id", "mod:cow")]))
            .with("mod_data", 5),
    );
    let root = upgraded(&old);
    let text = snbt::to_sorted_string(&Tag::Compound(root));
    for part in ["mod:ore", "mod:machine", "mod:cow", "mod_data:5"] {
        assert!(text.contains(part), "{part} in {text}");
    }
}

/// `values` in `bits` bits each, from 1.16 on none across two longs.
fn packed(version: i32, bits: usize, values: &[usize]) -> Vec<i64> {
    let per_long = 64 / bits;
    let aligned = version >= V1_16_5;
    let longs = if aligned {
        values.len().div_ceil(per_long)
    } else {
        values.len() * bits / 64
    };
    let mut data = vec![0u64; longs];
    for (i, &value) in values.iter().enumerate() {
        let (long, bit) = if aligned {
            (i / per_long, i % per_long * bits)
        } else {
            (i * bits / 64, i * bits % 64)
        };
        data[long] |= (value as u64) << bit;
        if bit + bits > 64 {
            data[long + 1] |= (value as u64) >> (64 - bit);
        }
    }
    data.into_iter().map(u64::cast_signed).collect()
}

/// A section keeps all its blocks, whatever the size of its palette. 11 bits (1,025 to 2,048
/// states) are the case Vanilla's fixer scrambles. 4,097 states are 4,096 blocks and the air
/// that palettes start with.
#[test]
fn sections_of_every_palette_size_keep_their_blocks() {
    let mut wrong = Vec::new();
    for version in [V1_13_2, V1_17_1] {
        for n in [
            2usize, 16, 17, 32, 33, 64, 65, 128, 129, 256, 257, 512, 513, 1024, 1025, 2048, 2049,
            4096, 4097,
        ] {
            let states: Vec<_> = (0..n)
                .map(|i| c().with("Name", format!("mod:b{i}")))
                .collect();
            // 2731 is prime, so every state is used as far as there are blocks.
            let blocks: Vec<usize> = (0..4096).map(|i| (i * 2731 + 7) % n).collect();
            let bits = n.next_power_of_two().ilog2().max(4) as usize;
            let old = chunk(
                version,
                c().with("Status", "full").with(
                    "Sections",
                    compounds([c()
                        .with("Y", 0i8)
                        .with("Palette", compounds(states.iter().cloned()))
                        .with("BlockStates", packed(version, bits, &blocks))]),
                ),
            );
            let root = upgraded(&old);
            let section = section(&root, 0);
            let kept = (0..4096)
                .filter(|&i| {
                    block(section, i & 15, i >> 8, i >> 4 & 15)
                        .contains(&format!("\"mod:b{}\"", blocks[i]))
                })
                .count();
            if kept != 4096 {
                wrong.push(format!("{version}, {n} states: {kept} of 4096 blocks"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_current_chunk_comes_back_byte_for_byte() {
    let nbt = bytes(&chunk(
        DATA_VERSION,
        c().with("z", 1).with("status", "full"),
    ));
    let upgraded = upgrade_chunk_record("overworld", NOISE, &nbt).unwrap();
    assert_eq!(upgraded, &nbt[..]);
}

/// The dimension decides the height, the generator whether old terrain gets the new depth.
#[test]
fn dimension_and_generator_decide() {
    let bedrock = c()
        .with("Y", 0i8)
        .with(
            "Palette",
            compounds([c().with("Name", "minecraft:bedrock")]),
        )
        .with("BlockStates", vec![0i64; 256]);
    let old = bytes(&chunk(
        V1_16_5,
        c().with("Status", "full")
            .with("Sections", compounds([bedrock])),
    ));
    let upgrade = |dimension, generator: &str| {
        let generator = format!("minecraft:{generator}");
        read(&upgrade_chunk_record(dimension, &generator, &old).unwrap())
    };
    let deeper = |root: &Compound| {
        root.get("retrogen")
            .and_then(Tag::as_compound)
            .is_some_and(|r| r.get("missing_bedrock").is_some())
    };
    for (generator, deepens) in [("noise", true), ("flat", false), ("debug", false)] {
        // A name without its namespace is Vanilla's.
        for dimension in ["overworld", OVERWORLD] {
            let root = upgrade(dimension, generator);
            assert_eq!(list(&root, "sections").len(), 24, "{generator}");
            assert_eq!(deeper(&root), deepens, "{generator}");
        }
        for dimension in ["minecraft:the_nether", "a:world"] {
            let root = upgrade(dimension, generator);
            assert_eq!(list(&root, "sections").len(), 16, "{generator}");
            assert!(!deeper(&root), "{generator}");
        }
    }
}

#[test]
fn what_is_no_chunk_is_refused() {
    let refused = |nbt: &[u8]| upgrade_chunk_record(OVERWORLD, NOISE, nbt).unwrap_err();
    for version in [1138, 0, -1, DATA_VERSION + 1] {
        assert_eq!(
            refused(&bytes(&chunk(version, c()))),
            RecordError::Version {
                version,
                oldest: 1139
            }
        );
    }
    let mut no_version = chunk(DATA_VERSION, c());
    no_version.remove("DataVersion");
    assert_eq!(refused(&bytes(&no_version)), RecordError::NoVersion);
    let text = no_version.clone().with("DataVersion", "5");
    assert_eq!(refused(&bytes(&text)), RecordError::NoVersion);
    let huge = no_version.with("DataVersion", i64::MAX);
    assert_eq!(refused(&bytes(&huge)), RecordError::NoVersion);

    for version in [1139, V1_12_2, V1_13_2, V1_16_5, V1_20_1, DATA_VERSION] {
        let whole = bytes(&chunk(version, c()));
        let nowhere = if version < 2842 {
            c().with("Level", c().with("xPos", 3))
        } else {
            c().with("xPos", 3).with("Level", c().with("zPos", 3))
        };
        let nowhere = bytes(&nowhere.with("DataVersion", version));
        let trailing = [&whole[..], &[0]].concat();
        for nbt in [
            &b""[..],
            b"not NBT",
            &whole[..whole.len() - 1],
            &trailing,
            &nowhere,
        ] {
            let error = refused(nbt);
            assert!(
                matches!(error, RecordError::Invalid(_)),
                "{version}: {error:?}"
            );
        }
        for name in ["", "a b", "Overworld", "a:b:c"] {
            let error = upgrade_chunk_record(name, NOISE, &whole).unwrap_err();
            assert!(
                matches!(error, RecordError::Invalid(_)),
                "{name}: {error:?}"
            );
        }
        let mut deep = c();
        for _ in 0..MAX_DEPTH {
            deep = c().with("x", deep);
        }
        let wide = List(vec![Tag::Compound(c()); MAX_CHUNK_NBT / 2]);
        for nbt in [
            vec![0; MAX_CHUNK_NBT + 1],
            bytes(&chunk(version, deep)),
            // A byte each, far more in memory.
            bytes(&chunk(version, c().with("l", wide))),
        ] {
            let error = refused(&nbt);
            assert!(
                matches!(error, RecordError::Limit(_)),
                "{version}: {error:?}"
            );
        }
    }
}

/// The message says which chunk and what is wrong with it.
#[test]
fn a_refused_chunk_says_where_and_why() {
    let twice = [numeric_section(4, &[]), numeric_section(4, &[])];
    let error = upgrade(&chunk(V1_12_2, c().with("Sections", compounds(twice)))).unwrap_err();
    let text = error.to_string();
    assert!(
        text.starts_with("chunk 3, -2: ") && text.contains("two sections with Y 4"),
        "{text}"
    );
    let modded = numeric_section(4, &[(0, 254, 0)]);
    let error = upgrade(&chunk(V1_12_2, c().with("Sections", compounds([modded])))).unwrap_err();
    assert!(matches!(error, RecordError::Invalid(_)));
    assert!(error.to_string().contains("block id 254"), "{error}");
}

/// The fields of a chunk with as many entries as asked for.
type Fields<'a> = &'a dyn Fn(usize) -> Compound;

/// Fields that are far shorter than what a fix makes of them: a small chunk of each would take
/// gigabytes. The first number of each fits, the second does not.
#[test]
fn small_chunks_do_not_become_huge() {
    let ticks = |n: usize| {
        let positions = Tag::List(List(vec![Tag::Byte(5); n]));
        c().with("ToBeTicked", List(vec![positions]))
    };
    let long_name = "n".repeat(60_000);
    let ticks_of_a_long_name = |n: usize| {
        let section = c()
            .with("Y", 0i8)
            .with("Palette", compounds([c().with("Name", long_name.as_str())]))
            .with("BlockStates", vec![0i64; 256]);
        ticks(n).with("Sections", compounds([section]))
    };
    // 1984 longs would be 31 bits a block: a palette of a billion.
    let bits = |n: usize| {
        let states = ["a", "b"].map(|name| c().with("Name", name));
        let section = c()
            .with("Y", 0i8)
            .with("Palette", compounds(states))
            .with("BlockStates", vec![0i64; n * 64]);
        c().with("Sections", compounds([section]))
    };
    let sections = |n: usize| {
        let mut biomes = vec![0i32; 1024];
        for (i, biome) in biomes.iter_mut().enumerate() {
            *biome = i32::try_from(i % 50).unwrap();
        }
        c().with("Biomes", biomes)
            .with("Sections", compounds(vec![c(); n]))
    };
    let masks = |n: usize| {
        let mask = |i| (format!("m{i}"), Tag::ByteArray(Vec::new()));
        c().with(
            "CarvingMasks",
            Compound::from_unique((0..n).map(mask).collect()),
        )
    };
    let overreaching = |n: usize| {
        let tick = c().with("x", 64i8).with("z", -32i8);
        c().with("block_ticks", compounds(vec![tick; n]))
    };
    for (name, version, fields, fits, breaks) in [
        ("ticks", V1_16_5, &ticks as Fields, 4_096, 2_000_000),
        (
            "ticks of a long name",
            V1_16_5,
            &ticks_of_a_long_name,
            100,
            2_000,
        ),
        ("bits", V1_16_5, &bits, 12, 31),
        ("sections", V1_16_5, &sections, 256, 300_000),
        ("carving masks", V1_16_5, &masks, 2, 100_000),
        ("overreaching ticks", 2842, &overreaching, 256, 200_000),
    ] {
        let run = |n| {
            let nbt = bytes(&chunk(version, fields(n)));
            assert!(nbt.len() <= MAX_CHUNK_NBT, "{name}: {}", nbt.len());
            peak(|| upgrade_chunk_record(OVERWORLD, NOISE, &nbt).map(|nbt| nbt.len()))
        };
        let (result, _) = run(fits);
        assert!(result.is_ok(), "{name}: {result:?}");
        let (result, memory) = run(breaks);
        println!("{name}: {result:?}, {memory} at most");
        assert!(
            matches!(result, Err(RecordError::Limit(_))),
            "{name}: {result:?}"
        );
        assert!(memory < 340 << 20, "{name}: {memory}");
    }
}

/// Chunks with as many entries as the limits allow, for the steps of a chunk whose time once grew
/// with the square of their number.
#[test]
fn many_entries_take_linear_time() {
    let keyed = |n: usize, value: &dyn Fn(usize) -> Tag, prefix: &str| {
        Compound::from_unique((0..n).map(|i| (format!("{prefix}{i}"), value(i))).collect())
    };
    let start = |_| Tag::Compound(c());
    // "ruined_portal" and "buried_treasure" in every spelling.
    let spellings = Compound::from_unique(
        ["ruinedportal", "buriedtreasure"]
            .iter()
            .flat_map(|name| (0..1usize << name.len()).map(move |i| (name, i)))
            .map(|(name, i)| {
                let mut spelled: String = name
                    .char_indices()
                    .map(|(at, ch)| {
                        if i >> at & 1 == 1 {
                            ch.to_ascii_uppercase()
                        } else {
                            ch
                        }
                    })
                    .collect();
                spelled.insert(6, '_');
                (spelled, Tag::Compound(c().with("id", "a")))
            })
            .collect(),
    );
    let biomes = c().with(
        "biomes",
        c().with("palette", List(vec![Tag::String(String::new()); 800_000])),
    );
    for (name, version, fields) in [
        ("fields", V1_16_5, keyed(250_000, &|_| Tag::Byte(1), "f")),
        (
            "structure starts",
            1900,
            c().with(
                "Structures",
                c().with("Starts", keyed(180_000, &start, "s")),
            ),
        ),
        (
            "upgrade indices",
            V1_16_5,
            c().with(
                "UpgradeData",
                c().with("Indices", keyed(250_000, &|_| Tag::Byte(1), "")),
            ),
        ),
        (
            "spellings of structures",
            2900,
            c().with("sections", compounds([biomes]))
                .with("structures", c().with("starts", spellings)),
        ),
    ] {
        let nbt = bytes(&chunk(version, fields));
        let start = Instant::now();
        let result = upgrade_chunk_record(OVERWORLD, NOISE, &nbt).map(|nbt| nbt.len());
        let time = start.elapsed();
        println!("{name}: {} to {result:?} bytes, {time:?}", nbt.len());
        assert!(result.is_ok(), "{name}: {result:?}");
        assert!(time < Duration::from_secs(20), "{name}: {time:?}");
    }
}

/// The largest chunks of the smallest objects: what they take in memory while they are upgraded.
#[test]
fn the_largest_chunks_take_bounded_memory() {
    // Fewer in a debug build, which takes ten times as long.
    let share = if cfg!(debug_assertions) { 10 } else { 1 };
    let many = |entry: &str, n: usize| List(vec![snbt::parse(entry).unwrap(); n / share]);
    let air = || {
        List(
            (0..16)
                .map(|y| Tag::Compound(numeric_section(y, &[])))
                .collect(),
        )
    };
    let states = |properties: &str, n: usize| {
        let palette = many(&format!("{{Name:\"a\"{properties}}}"), n);
        compounds([c()
            .with("Y", 0i8)
            .with("Palette", palette)
            .with("BlockStates", vec![0i64; 256])])
    };
    let ticks = List(vec![Tag::List(List(vec![Tag::Byte(5); 50_000 / share]))]);
    let sign = r#"{id:"sign",Count:1b,tag:{BlockEntityTag:{}}}"#;
    for (name, version, fields) in [
        (
            "a chest of signs, and ticks",
            V1_12_2,
            c().with("Sections", air()).with("ToBeTicked", ticks).with(
                "TileEntities",
                compounds([c().with("id", "chest").with("Items", many(sign, 80_000))]),
            ),
        ),
        (
            "husks",
            V1_12_2,
            c().with("Sections", air())
                .with("Entities", many(r#"{id:"husk"}"#, 320_000)),
        ),
        (
            "villagers",
            V1_12_2,
            c().with("Sections", air())
                .with("Entities", many(r#"{id:"villager"}"#, 250_000)),
        ),
        (
            "a palette",
            V1_16_5,
            c().with("Sections", states("", 380_000)),
        ),
        (
            "short sections",
            V1_13_2,
            c().with(
                "Sections",
                many(
                    &format!(
                        "{{Y:100b,Palette:[{}],BlockStates:[L;0]}}",
                        ["{}"; 17].join(",")
                    ),
                    11_000,
                ),
            ),
        ),
        (
            "a palette with properties",
            V1_16_5,
            c().with("Sections", states(",Properties:{a:\"b\"}", 120_000)),
        ),
    ] {
        let nbt = bytes(&chunk(version, fields));
        let start = Instant::now();
        let (result, memory) =
            peak(|| upgrade_chunk_record(OVERWORLD, NOISE, &nbt).map(|nbt| nbt.len()));
        println!(
            "{name}: {} to {result:?} bytes, {memory} at most, {:?}",
            nbt.len(),
            start.elapsed()
        );
        assert!(result.is_ok(), "{name}: {result:?}");
        assert!(memory < (380 << 20) / share, "{name}: {memory}");
    }
}

/// Calls from several threads do not disturb each other.
#[test]
fn several_threads_upgrade_at_once() {
    let old = chunk(
        V1_12_2,
        c().with("Sections", compounds([numeric_section(4, &[(0, 2, 0)])]))
            .with(
                "Entities",
                compounds([c().with("id", "minecraft:zombie_pigman")]),
            ),
    );
    let expected = upgrade(&old).unwrap();
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                for _ in 0..20 {
                    assert_eq!(upgrade(&old).unwrap(), expected);
                }
            });
        }
    });
}
