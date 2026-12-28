//! The files of a world a plugin creates: there at once, on the disk later, and a power failure
//! between the two leaves a world that loads or none.

use soulshale_plugin_host::GlobalWorlds;

use super::*;

mod generator_settings;

pub(super) const CREATOR: WorldCreator<'static> = WorldCreator {
    name: "Arena",
    environment: environment::NORMAL,
    generator: "void",
    generator_settings: "",
    seed: Some(7),
    structures: false,
    bonus_chest: false,
    dimension_type: "",
    spawn: Some(([0.0, 80.0, 0.0], [0.0; 2])),
    base: "",
    replaces: None,
    only_new: false,
};

#[test]
fn a_new_world_never_waits_for_the_disk() {
    let (dir, mut server) = start("new-world-files", "");
    let folder = dir.join("world/dimensions/minecraft/arena");
    let settings = folder.join("data/minecraft/world_gen_settings.dat");
    let marker = folder.join("soulshale-unfinished-world");
    let writer = server.global.world.level.writer().clone();
    let (release, disk) = std::sync::mpsc::channel::<()>();
    writer.submit(move || {
        let _ = disk.iter().next();
    });
    let started = Instant::now();
    let index = {
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        worlds.open_world(&CREATOR, true).unwrap()
    };
    println!("created in {:?}", started.elapsed());
    // All of it with the disk still busy.
    let id = WorldId(u16::try_from(index).unwrap());
    assert!(server.global.world.dimensions.is_loaded(id));
    assert!(folder.join("level.dat").is_file() && settings.is_file());
    assert!(marker.is_file());
    release.send(()).unwrap();
    assert!(writer.barrier());
    assert!(!marker.exists(), "finished once it is on the disk");
    server.shutdown();

    // A power failure before that: the settings never got their contents.
    fs::write(&marker, "").unwrap();
    fs::write(&settings, "").unwrap();
    let mut server = start_in(&dir, "");
    {
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        let missing = worlds.open_world(&CREATOR, false).map_err(|e| e.code);
        assert_eq!(missing, Err(status::NOT_FOUND));
        worlds.open_world(&CREATOR, true).unwrap();
    }
    server.shutdown();
    assert!(!marker.exists());
    assert!(fs::metadata(&settings).unwrap().len() > 0);
    let _ = fs::remove_dir_all(&dir);
}

/// A new world gets its id table beside the ticks, the same as every other world's, and complete
/// before its first chunk; a server killed while it wrote these files goes on with them.
#[test]
fn a_new_world_gets_its_id_table_off_the_server_thread() {
    let version = soulshale_data::version::DATA_VERSION;
    let table =
        |level: &Path| fs::read(soulshale_storage::upgrade::id_table_path(level, version)).unwrap();
    let (dir, mut server) = start("new-world-ids", "");
    let expected = table(&dir.join("world"));
    let mut spec = crate::worlds::WorldSpec::from_creator(&CREATOR).unwrap();
    let folder = |name: &str| dir.join("world/dimensions/minecraft").join(name);
    let chunks = |folder: &Path| {
        fs::read_dir(folder.join("region")).is_ok_and(|mut files| files.next().is_some())
    };
    for name in ["first", "second"] {
        name.clone_into(&mut spec.name);
        let id = server.open_world_in_background(&spec, true).unwrap();
        let folder = folder(name);
        // Its level.dat follows the table, and comes from this thread.
        assert!(!folder.join("level.dat").exists() && !chunks(&folder));
        let key = crate::worlds::dimension_key(name).unwrap();
        let deadline = Instant::now() + WAIT;
        while !folder.join("level.dat").exists() {
            assert!(server.converting.contains_key(&key) && Instant::now() < deadline);
            assert!(!chunks(&folder), "no chunk before the table");
            server.step_once();
        }
        assert!(table(&folder) == expected && !chunks(&folder));
        server.step_until_loaded(id);
    }
    server.shutdown();

    // What a kill leaves: the files up to one of these.
    let folder = folder("second");
    let files = [
        soulshale_storage::upgrade::id_table_path(&folder, version),
        soulshale_storage::format::marker_path(&folder),
        folder.join("level.dat"),
    ];
    for written in 0..files.len() {
        for stream in ["region", "entities", "poi"] {
            let _ = fs::remove_dir_all(folder.join(stream));
        }
        for file in &files[written..] {
            fs::remove_file(file).unwrap();
        }
        fs::write(folder.join("soulshale-unfinished-world"), "").unwrap();
        let mut server = start_in(&dir, "");
        let id = server.open_world_in_background(&spec, true).unwrap();
        server.step_until_loaded(id);
        assert!(table(&folder) == expected, "{written} files written");
        server.shutdown();
        assert!(files.iter().all(|f| f.is_file()), "{written} files written");
    }
    let _ = fs::remove_dir_all(&dir);
}

/// A server killed before its first full save: the new world has its `level.dat` at once, and what
/// is set afterwards is saved with the chunks.
#[test]
fn a_kill_before_the_first_save_keeps_the_spawn_and_settings() {
    use soulshale_game::survival::Rule;
    use soulshale_storage::level_dat::LevelData;

    let toml = "[storage]\ncommit-interval = 5\n";
    let (dir, mut server) = start("new-world-killed", toml);
    let level = |server: &Server| {
        let level = &server.global.world.level;
        (
            level.spawn(),
            level.values().rules.bool(Rule::KEEP_INVENTORY),
        )
    };
    assert!(server.global.world.level.writer().barrier());
    let created = level(&server);
    let image = super::unload_transfers::killed(&dir, "created");
    let saved = LevelData::read(&image.join("world")).unwrap().unwrap();
    assert!(saved.initialized && saved.spawn.is_some() && saved.spawn == created.0);
    assert!(saved.generator("minecraft:overworld").is_some());
    let again = start_in(&image, toml);
    assert_eq!(level(&again), created);
    again.shutdown();
    fs::remove_dir_all(&image).unwrap();

    let arena = {
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        worlds.open_world(&CREATOR, true).unwrap()
    };
    // Past the first cut, which takes level.dat with it anyway.
    for _ in 0..101 {
        server.step_once();
    }
    {
        // As a plugin sets it: the command moves the server's one spawn.
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        let spawn = soulshale_game::hooks::Place {
            pos: [9.0, 90.0, 9.0],
            ..Default::default()
        };
        let arena = usize::try_from(arena).unwrap();
        let arena = worlds.world(arena).unwrap().level();
        arena.own_spawn.set(Some(spawn));
    }
    for line in [
        "setworldspawn 50 100 50",
        "gamerule keep_inventory true",
        "worldborder set 300",
        "execute in minecraft:arena run worldborder set 200",
        "forceload add 0 0",
    ] {
        server.run_console_command(line);
    }
    // Only a cut can bring them, and that needs a changed chunk.
    server.ticks_until_autosave = i64::MAX;
    let on_disk = || LevelData::read(&dir.join("world")).unwrap().unwrap().spawn;
    let deadline = Instant::now() + WAIT;
    while on_disk().unwrap().pos != [50, 100, 50] {
        assert!(Instant::now() < deadline, "level.dat comes with the chunks");
        server.run_console_command("setblock 0 80 0 stone");
        server.step_once();
        // Ticks here take far less time than the writes: without it many pass after the cut.
        assert!(server.global.world.level.writer().barrier());
    }
    let time = server.global.world.level.game_time();
    let image = super::unload_transfers::killed(&dir, "changed");
    let mut again = start_in(&image, toml);
    let (spawn, keeps) = level(&again);
    assert_eq!((spawn.unwrap().pos, keeps), ([50, 100, 50], true));
    assert!(again.global.world.level.game_time() + 100 >= time);
    let arena = {
        let mut worlds = lent::LentWorlds::new(&mut again);
        worlds.lend();
        let arena = usize::try_from(worlds.open_world(&CREATOR, false).unwrap()).unwrap();
        let size = |w: Option<&mut ServerWorld>| w.unwrap().level().border.size();
        assert_eq!([0, arena].map(|i| size(worlds.world(i))), [300.0, 200.0]);
        let spawn = worlds.world(arena).unwrap().level().own_spawn.get();
        spawn.unwrap().pos.map(soulshale_base::math::floor)
    };
    assert_eq!(arena, [9, 90, 9]);
    again.shutdown();
    server.shutdown();
    let _ = fs::remove_dir_all(&image);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn invalid_density_rejects_world_before_saving_generator() {
    use crate::world_setup::{BuiltInGenerators, GeneratorSlot, WorldGen};
    use soulshale_storage::level_dat::{LevelData, Spawn};
    use soulshale_worldgen::parts::SharedParts;
    use soulshale_worldgen::template::StructureTemplateManager;

    let (dir, mut server) = start("invalid-density", "");
    let folder = dir.join("Broken");
    let key = "minecraft:broken";
    let generator = serde_json::json!({
        "type": "minecraft:noise",
        "biome_source": {},
        "settings": {
            "noise": {},
            "noise_router": {"temperature": {"type": "minecraft:interpolated"}}
        }
    });
    WorldGen::create_single(
        &folder,
        (key, "minecraft:overworld"),
        Some(&generator),
        37,
        (true, false),
    )
    .unwrap();
    let mut level = LevelData::new("Broken");
    level.spawn = Some(Spawn {
        dimension: key.to_owned(),
        pos: [0, 64, 0],
        yaw: 0.0,
        pitch: 0.0,
    });
    level.write(&folder).unwrap();
    let file = folder.join("level.dat");
    let before = fs::read(&file).unwrap();

    let packs = soulshale_datapack::load(&[]).unwrap();
    server.factory.generator = GeneratorSlot::BuiltIn(Arc::new(BuiltInGenerators {
        parts: Arc::new(SharedParts::new(Arc::new(StructureTemplateManager::new(
            &packs,
        )))),
        packs: Some(Arc::new(packs)),
        world_gen: WorldGen::empty(),
        created: Arc::clone(&server.factory.terrains),
        extra: Arc::clone(&server.factory.extra_gens),
        config: Arc::new(server.config.clone()),
        dense_chunks: 0,
        worldgen_cache_shift: 0,
        java_math: None,
    }));
    let spec = crate::worlds::WorldSpec::from_config(&soulshale_config::ExtraWorld::new("Broken"))
        .unwrap();
    let error = server.open_world(&spec, false).unwrap_err().to_string();
    assert!(error.contains(key), "{error}");
    assert!(
        error.contains("density function: unknown type interpolated"),
        "{error}"
    );
    assert_eq!(fs::read(file).unwrap(), before);
    assert!(!server.factory.terrains.lock().unwrap().contains_key(key));
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
