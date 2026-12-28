use super::*;
use serde_json::json;
use soulshale_base::ChunkPos;
use soulshale_nbt::{Compound, List, Tag};
use soulshale_storage::Compression;
use soulshale_storage::region::RegionFile;
use std::fs;

const DIMENSION: &str = "minecraft:overworld";

/// A folder with a data pack that has only the types `minecraft:overworld` and `minecraft:low`.
fn packs(name: &str) -> (PathBuf, LoadedPacks) {
    let dir = std::env::temp_dir().join(format!("soulshale-inline-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let types = dir.join("pack/data/minecraft/dimension_type");
    fs::create_dir_all(&types).unwrap();
    for (name, own) in [
        ("overworld", dimension_type(-64, 384)),
        ("low", dimension_type(0, 128)),
    ] {
        fs::write(types.join(format!("{name}.json")), own.to_string()).unwrap();
    }
    let packs = soulshale_datapack::load(&[&dir.join("pack")]).unwrap();
    (dir, packs)
}

fn dimension_type(min_y: i32, height: i32) -> Value {
    json!({"min_y": min_y, "height": height, "logical_height": height, "coordinate_scale": 1.0,
        "has_skylight": true, "has_ceiling": false})
}

/// The settings of a world whose overworld has this type, as they are read back from
/// `world_gen_settings.dat`.
fn saved(dir: &Path, own: &Value) -> WorldGen {
    let stem = json!({"type": own, "generator": {"type": "minecraft:flat"}});
    let dimensions = Compound::new().with(DIMENSION, super::super::json_to_nbt(&stem));
    let data = Compound::new().with("dimensions", dimensions);
    soulshale_storage::write_saved_data(dir, super::super::WORLD_GEN_SETTINGS, data).unwrap();
    WorldGen::load(dir).unwrap().unwrap()
}

/// Stores a chunk with a stone block in each of the sections `ys`.
fn store_chunk(dir: &Path, x: i32, ys: &[i8]) {
    let section = |(y, block): (i8, &str)| {
        let block = Tag::Compound(Compound::new().with("id", block));
        let states = Compound::new().with("palette", Tag::List(List(vec![block])));
        Tag::Compound(Compound::new().with("Y", y).with("block_states", states))
    };
    // As in every chunk, sections without blocks are stored too.
    let air = (-10..40).filter(|y| !ys.contains(y));
    let air = air.map(|y| (y, "minecraft:air"));
    let stone = ys.iter().map(|&y| (y, "minecraft:stone"));
    let sections = stone.chain(air).map(section);
    let root = Compound::new().with("sections", Tag::List(List(sections.collect())));
    let mut nbt = Vec::new();
    soulshale_nbt::write::write_named("", &root, &mut nbt).unwrap();
    fs::create_dir_all(dir.join("region")).unwrap();
    let mut file = RegionFile::open(&dir.join("region/r.0.0.mca"), true)
        .unwrap()
        .unwrap();
    let data = Compression::Deflate.compress(&nbt).unwrap();
    file.write(ChunkPos::new(x, 0), Compression::Deflate, &data)
        .unwrap();
}

#[test]
fn a_type_in_the_saved_settings_is_used() {
    let (dir, mut packs) = packs("saved");
    let mut own = dimension_type(-128, 512);
    own["has_skylight"] = json!(false);
    own["has_ceiling"] = json!(true);
    let mut world = saved(&dir, &own);
    world
        .name_types(Some(&mut packs), |_| Ok(dir.clone()))
        .unwrap();
    let kind = world.kind_of(DIMENSION).unwrap();
    assert_eq!(kind, "soulshale:minecraft/overworld");
    let info = super::super::world_info(Some(&packs), dir.clone(), DIMENSION, kind, 0).unwrap();
    assert_eq!(
        (info.min_y, info.height, info.has_sky_light),
        (-128, 512, false)
    );
    let facts = crate::dimensions::facts_of(Some(&packs), kind);
    assert!(facts.has_ceiling && !facts.has_sky_light);
    // Clients get it as an entry behind the packs' ones, whole.
    let types = packs.registry(names::registry::DIMENSION_TYPE).unwrap();
    assert_eq!(types.id_of(kind), Some(2));
    assert!(!types.get(kind).unwrap().known);
    // The file keeps the type as it is.
    let again = WorldGen::load(&dir).unwrap().unwrap();
    assert_eq!(again.stems[0].inline_type, Some(own));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_type_in_a_data_pack_dimension_is_used() {
    let (dir, _) = packs("pack");
    let dimensions = dir.join("pack/data/t/dimension");
    fs::create_dir_all(&dimensions).unwrap();
    for (name, own) in [
        ("tall", dimension_type(0, 1024)),
        ("same", dimension_type(-64, 384)),
        ("named", json!("overworld")),
    ] {
        let stem = json!({"type": own, "generator": {"type": "minecraft:flat"}});
        fs::write(dimensions.join(format!("{name}.json")), stem.to_string()).unwrap();
    }
    let mut packs = soulshale_datapack::load(&[&dir.join("pack")]).unwrap();
    let mut world = WorldGen::empty().bake(Some(&packs));
    world
        .name_types(Some(&mut packs), |_| Ok(dir.clone()))
        .unwrap();
    assert_eq!(world.kind_of("t:tall"), Some("soulshale:t/tall"));
    assert_eq!(world.kind_of("t:same"), Some(DIMENSION));
    assert_eq!(world.kind_of("t:named"), Some(DIMENSION));

    let bad = json!({"type": dimension_type(0, 100), "generator": {"type": "minecraft:flat"}});
    fs::write(dimensions.join("tall.json"), bad.to_string()).unwrap();
    let mut packs = soulshale_datapack::load(&[&dir.join("pack")]).unwrap();
    let mut world = WorldGen::empty().bake(Some(&packs));
    let error = world.name_types(Some(&mut packs), |_| Ok(dir.clone()));
    let error = error.unwrap_err().to_string();
    assert!(
        error.contains("t:tall") && error.contains("height"),
        "{error}"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn stored_chunks_are_never_cut() {
    let kind_with = |name: &str, own: &Value, chunks: &[&[i8]]| {
        let (dir, mut packs) = packs(name);
        for (x, ys) in (0..).zip(chunks) {
            store_chunk(&dir, x, ys);
        }
        // First, as an extra world: naming the types adds the matching entry.
        let extra =
            WorldGen::empty().extra_world_type(DIMENSION, &saved(&dir, own), Some(&packs), &dir);
        let mut world = saved(&dir, own);
        let named = world.name_types(Some(&mut packs), |_| Ok(dir.clone()));
        fs::remove_dir_all(dir).unwrap();
        let kind = named.map(|()| world.kind_of(DIMENSION).unwrap().to_owned());
        (kind.map_err(|e| e.to_string()), extra.is_ok())
    };
    let own = Ok("soulshale:minecraft/overworld".to_owned());
    let old = Ok(DIMENSION.to_owned());
    let small = dimension_type(0, 256);
    // Generated by an older version with the wrong type: blocks from y -64.
    assert_eq!(
        kind_with("old", &small, &[&[-4, 0], &[1]]),
        (old.clone(), true)
    );
    // The right type has an entry in the packs.
    let low = dimension_type(0, 128);
    assert_eq!(kind_with("entry-old", &low, &[&[-4]]), (old, true));
    let entry = Ok("minecraft:low".to_owned());
    assert_eq!(kind_with("entry", &low, &[&[0, 7]]), (entry, true));
    // Chunks that fit the right type, as Vanilla made them.
    assert_eq!(kind_with("fits", &small, &[&[0, 15]]), (own.clone(), true));
    let tall = dimension_type(-128, 512);
    assert_eq!(kind_with("tall", &tall, &[&[-8, 23], &[-4]]), (own, false));
    // Neither type holds all of them.
    let high = dimension_type(0, 512);
    let (kind, extra) = kind_with("both", &high, &[&[-4], &[31]]);
    assert!(kind.unwrap_err().contains("Nothing was changed"));
    assert!(!extra);
}

/// A world that got another key no longer tells the type older versions took.
#[test]
fn the_chunks_of_a_renamed_world_are_never_cut() {
    let (dir, packs) = packs("renamed");
    let to = "minecraft:renamed";
    saved(&dir, &dimension_type(0, 128));
    WorldGen::rename_dimension(&dir, DIMENSION, to).unwrap();
    let world = WorldGen::load(&dir).unwrap().unwrap();
    let kind = || WorldGen::empty().extra_world_type(to, &world, Some(&packs), &dir);
    store_chunk(&dir, 0, &[0, 7]);
    assert_eq!(kind().unwrap(), "minecraft:low");
    store_chunk(&dir, 1, &[-4]);
    let error = kind().unwrap_err().to_string();
    assert!(error.contains("Nothing was changed"), "{error}");
    fs::remove_dir_all(dir).unwrap();
}

/// The type of the overworld of the world in `dir` at a start; its chunks are in `stored`.
fn start(dir: &Path, own: &Value, stored: &Path) -> (WorldGen, String) {
    let mut packs = soulshale_datapack::load(&[&dir.join("pack")]).unwrap();
    let mut world = saved(dir, own);
    let stored = |_: &str| Ok(stored.to_owned());
    world.name_types(Some(&mut packs), stored).unwrap();
    let kind = world.kind_of(DIMENSION).unwrap().to_owned();
    (world, kind)
}

fn note(dir: &Path) -> Vec<u8> {
    fs::read(dir.join("data/soulshale-checked-height.txt")).unwrap()
}

#[test]
fn chunks_of_an_older_version_are_checked_again() {
    let (dir, _) = packs("again");
    let small = dimension_type(0, 256);
    let own = "soulshale:minecraft/overworld";
    store_chunk(&dir, 0, &[0]);
    let (world, kind) = start(&dir, &small, &dir);
    assert_eq!(kind, own);
    // The server saves a chunk and stops cleanly.
    store_chunk(&dir, 1, &[1]);
    world.renew_checks(|_| dir.clone(), |_| false);
    assert_eq!(start(&dir, &small, &dir).1, own);
    // An older version runs in between: it took the type `minecraft:overworld`.
    store_chunk(&dir, 2, &[-4]);
    assert_eq!(start(&dir, &small, &dir).1, DIMENSION);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn chunks_are_not_read_while_the_note_fits() {
    let (dir, _) = packs("note");
    let small = dimension_type(0, 256);
    store_chunk(&dir, 0, &[0]);
    let (world, kind) = start(&dir, &small, &dir);
    let first = note(&dir);
    // Other blocks, but the note says that they were checked: only a start that reads the
    // chunks would see them and take the old type.
    store_chunk(&dir, 0, &[-4]);
    world.renew_checks(|_| dir.clone(), |_| false);
    let renewed = note(&dir);
    assert_ne!(first, renewed);
    assert_eq!(start(&dir, &small, &dir).1, kind);
    assert_eq!(note(&dir), renewed);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn chunks_in_the_other_layout_are_checked() {
    use soulshale_storage::layout::{WorldLayout, adopt_layout, stored_dir};
    let (dir, _) = packs("layouts");
    let end = names::dimension::THE_END;
    for (layout, other) in [
        (WorldLayout::Vanilla, WorldLayout::Spigot),
        (WorldLayout::Spigot, WorldLayout::Vanilla),
    ] {
        let from = other.dimension_dir(&dir, "world", end);
        store_chunk(&from, 0, &[-4]);
        let stored = stored_dir(&dir, "world", layout, end).unwrap();
        assert_eq!(stored, from);
        assert_eq!(start(&dir, &dimension_type(0, 256), &stored).1, DIMENSION);
        // The note moves along and still fits.
        let before = note(&from);
        adopt_layout(&dir, "world", layout, &[end]).unwrap();
        let to = layout.dimension_dir(&dir, "world", end);
        assert_eq!(stored_dir(&dir, "world", layout, end).unwrap(), to);
        assert_eq!(start(&dir, &dimension_type(0, 256), &to).1, DIMENSION);
        assert_eq!(note(&to), before);
        // In both, neither is taken.
        store_chunk(&from, 0, &[0]);
        let error = stored_dir(&dir, "world", layout, end).unwrap_err();
        assert!(error.to_string().contains("both world layouts"), "{error}");
        fs::remove_dir_all(dir.join("world")).unwrap();
        fs::remove_dir_all(dir.join("world_the_end")).unwrap();
    }
    fs::remove_dir_all(dir).unwrap();
}
