//! The generator settings a plugin gives a new world: a flat world's layers, a single biome.

use soulshale_abi::BlockPos;
use soulshale_plugin_host::api::{BlocksRead, ChunksWrite};

use super::*;

const LAYERS: &str = r#"{"layers":[{"block":"bedrock","height":1},{"block":"sand","height":3}]}"#;

const FLAT: WorldCreator<'static> = WorldCreator {
    generator: "flat",
    generator_settings: LAYERS,
    ..CREATOR
};

fn folder(dir: &Path) -> PathBuf {
    dir.join("world/dimensions/minecraft/arena")
}

/// The generator the world's files keep.
fn stored(dir: &Path) -> serde_json::Value {
    crate::world_setup::WorldGen::load(&folder(dir))
        .unwrap()
        .and_then(|saved| saved.generator_json("minecraft:overworld"))
        .expect("a saved generator")
}

/// Opens the world, reads the blocks from `min_y` up and the biome in the chunk `x`, 0, and
/// unloads it with its changes. Without data packs there are no biomes to name (empty).
fn column(server: &mut Server, creator: &WorldCreator<'_>, x: i32) -> (Vec<String>, &'static str) {
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    let index = worlds.open_world(creator, true).unwrap();
    let mut found = None;
    let mut handle = None;
    worlds.with_world(index, &mut |w| {
        let world = w.handle();
        handle = Some(world);
        ChunksWrite::load(w, world, x, 0).unwrap();
        let at = |y| BlockPos { x: x * 16, y, z: 0 };
        let blocks = (-64..-59).map(|y| {
            let state = BlocksRead::get(w, world, at(y)).unwrap();
            let state = soulshale_data::block::BlockState(u16::try_from(state).unwrap());
            state.block().name().to_owned()
        });
        let blocks = blocks.collect();
        let biome = BlocksRead::biome(w, world, at(-64)).ok();
        let biome = biome.and_then(soulshale_plugin_host::api::keys::name);
        found = Some((blocks, biome.unwrap_or_default()));
        status::OK
    });
    worlds.unload_now(handle.unwrap(), true).unwrap();
    found.expect("the world is there")
}

#[test]
fn a_flat_world_keeps_the_layers_it_was_created_with() {
    let (dir, mut server) = start("own-layers", "");
    let sand = "minecraft:sand";
    let expected = ["minecraft:bedrock", sand, sand, sand, "minecraft:air"];
    assert_eq!(column(&mut server, &FLAT, 0).0, expected);
    let settings = &stored(&dir)["settings"];
    assert_eq!(settings["layers"][1]["block"], "minecraft:sand");
    assert_eq!(settings["layers"][1]["height"], 3);

    // Opened again, the world has its own settings, whatever the call says: also wrong ones.
    for (x, again) in [(20, ""), (40, "[]"), (60, r#"{"layers":[]}"#)] {
        let again = WorldCreator {
            generator_settings: again,
            ..FLAT
        };
        assert_eq!(column(&mut server, &again, x).0, expected, "chunk {x}");
    }
    server.shutdown();
    let mut server = start_in(&dir, "");
    let plain = WorldCreator {
        generator: "",
        generator_settings: "",
        ..FLAT
    };
    assert_eq!(column(&mut server, &plain, 80).0, expected);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn wrong_settings_create_nothing() {
    let (dir, mut server) = start("wrong-settings", "");
    for (generator, settings) in [
        ("flat", "[]"),
        (
            "flat",
            r#"{"layers":[{"block":"no_such_block","height":1}]}"#,
        ),
        ("void", LAYERS),
        ("", LAYERS),
    ] {
        let creator = WorldCreator {
            generator,
            generator_settings: settings,
            ..FLAT
        };
        let refused = {
            let mut worlds = lent::LentWorlds::new(&mut server);
            worlds.lend();
            worlds.open_world(&creator, true).unwrap_err()
        };
        assert_eq!(refused.code, status::INVALID_ARGUMENT, "{settings}");
        let why = format!("{refused:?}");
        assert!(why.contains("generator-settings"), "{why}");
        let spec = record(generator, settings);
        let refused = server.services().create(&Caller::server(), &spec);
        assert_eq!(
            refused.map_err(|e| e.code),
            Err(status::INVALID_ARGUMENT),
            "{settings}"
        );
        assert!(!folder(&dir).exists(), "{generator} {settings}");
    }
    assert_eq!(
        server.global.world.dimensions.world("minecraft:arena"),
        None
    );
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

fn record(generator: &str, settings: &str) -> WorldCreate {
    WorldCreate {
        size: soulshale_abi::size_of::<WorldCreate>(),
        name: Str::new("Arena"),
        environment: environment::NORMAL,
        generator: Str::new(generator),
        seed: 7,
        flags: world_create_flag::SEED | world_create_flag::SPAWN,
        dimension_type: Str::new(""),
        spawn: Vec3 {
            x: 3.5,
            y: 80.0,
            z: 4.5,
        },
        spawn_yaw: 0.0,
        generator_settings: Str::new(settings),
        replaces: Str::new(""),
        spawn_pitch: 0.0,
    }
}

/// The record of a plugin built before 1.28 ends before the settings; its spawn still counts.
#[test]
fn the_shorter_record_of_an_older_plugin_works_as_before() {
    let (dir, mut server) = start("older-record", "");
    let mut spec = record("flat", "not read");
    spec.size = u32::try_from(std::mem::offset_of!(WorldCreate, generator_settings)).unwrap();
    let world = server.services().create(&Caller::server(), &spec).unwrap();
    let world = WorldId(u16::try_from(world.index).unwrap());
    server.step_until_loaded(world);
    let level = soulshale_storage::level_dat::LevelData::read(&folder(&dir)).unwrap();
    let spawn = level
        .and_then(|l| l.spawn)
        .expect("the spawn of the record");
    assert_eq!(spawn.pos, [3, 80, 4]);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// The generators of worlds with the same data packs are made on threads and share their parsed
/// features: neither world gets the layers of the other. The top layer is one that a feature
/// places.
#[cfg(unix)]
#[test]
fn worlds_made_at_the_same_time_keep_their_own_settings() {
    let dir = new_dir("settings-at-once");
    let mut server = plugin_data_packs_tests::start_vanilla(&dir);
    let layers = |block: &str, top: &str| {
        format!(
            r#"{{"layers":[{{"block":"{block}","height":2}},{{"block":"{top}","height":1}}],"biome":"desert"}}"#
        )
    };
    let worlds = [
        ("one", "sand", "torch"),
        ("two", "stone", "redstone_torch"),
        ("three", "dirt", "torch"),
    ];
    let mut opened = Vec::new();
    for (name, block, top) in worlds {
        let settings = layers(block, top);
        let mut spec = record("flat", &settings);
        spec.name = Str::new(name);
        let world = server.services().create(&Caller::server(), &spec).unwrap();
        opened.push(WorldId(u16::try_from(world.index).unwrap()));
    }
    for world in opened {
        server.step_until_loaded(world);
    }
    for x in [0, 20] {
        for (name, block, top) in worlds {
            // From its files the second time.
            let creator = WorldCreator {
                name,
                generator_settings: "",
                ..FLAT
            };
            let (blocks, biome) = column(&mut server, &creator, x);
            let expected = [block, block, top, "air", "air"]
                .map(|b| soulshale_data::ident::qualify(b).into_owned());
            assert_eq!(
                (&blocks[..], biome),
                (&expected[..], "minecraft:desert"),
                "{name} {x}"
            );
        }
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// With the Vanilla data pack: the biomes are known and the noise generator builds the terrain.
#[cfg(unix)]
#[test]
fn a_world_of_a_single_biome_stays_one() {
    let dir = new_dir("single-biome");
    let mut server = plugin_data_packs_tests::start_vanilla(&dir);
    let desert = WorldCreator {
        generator: "single_biome_surface",
        generator_settings: r#"{"biome":"desert"}"#,
        ..CREATOR
    };
    let unknown = WorldCreator {
        generator_settings: r#"{"biome":"nowhere"}"#,
        ..desert
    };
    {
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        let refused = worlds.open_world(&unknown, true).unwrap_err();
        assert_eq!(refused.code, status::INVALID_ARGUMENT);
        let why = format!("{refused:?}");
        assert!(why.contains("nowhere"), "{why}");
    }
    assert!(!folder(&dir).exists());

    let (_, biome) = column(&mut server, &desert, 0);
    assert_eq!(biome, "minecraft:desert");
    let generator = stored(&dir);
    assert_eq!(generator["type"], "minecraft:noise");
    assert_eq!(generator["settings"], "minecraft:overworld");
    assert_eq!(
        generator["biome_source"],
        serde_json::json!({"type": "minecraft:fixed", "biome": "minecraft:desert"})
    );
    let plain = WorldCreator {
        generator: "",
        generator_settings: "",
        ..desert
    };
    let (_, biome) = column(&mut server, &plain, 40);
    assert_eq!(biome, "minecraft:desert");
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
