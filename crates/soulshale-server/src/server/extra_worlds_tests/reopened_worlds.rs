//! Worlds opened again in the callback that unloads them, and copies under another folder name.

use soulshale_plugin_host::GlobalWorlds;

use super::*;

/// `unload` and `create` (or `open`) of the same world without a tick between them: it opens
/// again, also when the unload saves nothing.
#[test]
fn a_world_opens_again_in_the_tick_of_its_unload() {
    let (dir, mut server) = start("reopened", "");
    server.set_pause_when_empty(0);
    let services = server.services();
    let dims = server.global.world.dimensions.clone();
    let first = open(&services, "twice", 0).unwrap();
    let id = WorldId(u16::try_from(first.index).unwrap());
    server.step_until_loaded(id);
    for (save, at_once) in [(true, false), (false, false), (true, true), (false, true)] {
        let case = format!("save {save}, at once {at_once}");
        let before = handle(&services, id);
        services.unload(&Caller::server(), before, save).unwrap();
        if at_once {
            let mut worlds = lent::LentWorlds::new(&mut server);
            worlds.lend();
            let creator = unload_writes::creator("twice");
            assert_eq!(worlds.open_world(&creator, false), Ok(before.index));
        } else {
            open(&services, "twice", world_create_flag::EXISTING).unwrap();
        }
        let deadline = Instant::now() + WAIT;
        while dims.generation(id) == Some(before.generation) || !dims.is_loaded(id) {
            assert!(Instant::now() < deadline, "{case}: it opens again");
            server.step_once();
        }
        for _ in 0..5 {
            server.step_once();
        }
        assert!(dims.is_loaded(id) && dims.closing(id).is_none(), "{case}");
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// A world in a folder of its own whose settings name only itself, as older versions saved it,
/// opens under the name of its copy, with its chunks, seed and generator.
#[test]
fn a_copy_of_a_world_opens_under_another_name() {
    use crate::world_setup::WorldGen;
    use soulshale_storage::level_dat::{GeneratorRecord, LevelData, Spawn};

    let (dir, mut server) = start("renamed-copy", "");
    let copy = dir.join("older2");
    let older = "minecraft:older";
    WorldGen::create_single(
        &copy,
        (older, "minecraft:the_nether"),
        None,
        41,
        (false, false),
    )
    .unwrap();
    let mut level = LevelData::new("older");
    level.initialized = true;
    level.spawn = Some(Spawn {
        dimension: older.to_owned(),
        pos: [3, 70, 4],
        yaw: 0.0,
        pitch: 0.0,
    });
    let stored = GeneratorRecord {
        generator: String::new(),
        engine: "from later".to_owned(),
        replaced: String::new(),
    };
    level.set_generator(older, &stored);
    level.write(&copy).unwrap();
    let mut worlds = lent::LentWorlds::new(&mut server);
    worlds.lend();
    let creator = unload_writes::creator("older2");
    let refused = worlds.open_world(&creator, false).unwrap_err();
    assert!(refused.message().contains("from later"), "{refused:?}");

    let exact = GeneratorRecord {
        engine: "exact".to_owned(),
        ..stored
    };
    level.set_generator(older, &exact);
    level.write(&copy).unwrap();
    let index = worlds.open_world(&creator, false).unwrap();
    drop(worlds);
    let id = WorldId(u16::try_from(index).unwrap());
    let dims = &server.global.world.dimensions;
    assert_eq!(dims.seed(id), Some(41));
    assert_eq!(dims.extra_environment(id), Some(Environment::Nether));
    let chunks = soulshale_storage::dimension_dir(&copy, older);
    assert_eq!(dims.dir(id).as_deref(), Some(&chunks));
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn forced_chunk_has_live_block_entities_when_a_world_reopens() {
    use soulshale_abi::{BlockPos, blocks::set_mode, chunks::chunk_state};
    use soulshale_plugin_host::api::{BlocksRead, BlocksWrite, ChunksRead, ChunksWrite};

    let (dir, mut server) = start("forced-sign", "");
    let creator = arena_void_creator();
    let pos = BlockPos {
        x: 16,
        y: 80,
        z: 22,
    };
    let sign = u32::from(soulshale_data::block::ids::OAK_SIGN.default_state().0);
    let reopened;
    {
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        let arena = worlds.open_world(&creator, true).unwrap();
        let mut handle = None;
        let result = worlds.with_world(arena, &mut |w| {
            let world = w.handle();
            handle = Some(world);
            ChunksWrite::load(w, world, 1, 1).unwrap();
            assert!(BlocksWrite::set(w, world, pos, sign, set_mode::NO_PHYSICS).unwrap());
            BlocksWrite::merge_entity_nbt(w, world, pos, "{is_waxed:1b}").unwrap();
            ChunksWrite::set_force_loaded(w, world, 1, 1, true).unwrap();
            status::OK
        });
        assert_eq!(result, status::OK);
        worlds.unload_now(handle.unwrap(), true).unwrap();
        reopened = worlds.open_world(&creator, false).unwrap();
        let result = worlds.with_world(reopened, &mut |w| {
            let world = w.handle();
            assert!(ChunksRead::is_force_loaded(w, world, 1, 1).unwrap());
            assert_ne!(
                ChunksRead::state(w, world, 1, 1).unwrap(),
                chunk_state::UNLOADED
            );
            assert_eq!(BlocksRead::get(w, world, pos).unwrap(), sign);
            let bytes = BlocksRead::entity_nbt_bytes(w, world, pos).unwrap();
            let data = soulshale_nbt::read::read_named(
                &mut &bytes[..],
                &mut soulshale_nbt::Budget::network(),
            )
            .unwrap();
            assert!(data.get_bool_or("is_waxed", false));
            ChunksWrite::load(w, world, 1, 1).unwrap();
            BlocksWrite::merge_entity_nbt(w, world, pos, "{is_waxed:0b}").unwrap();
            status::OK
        });
        assert_eq!(result, status::OK);
    }
    server.step_once();
    {
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        let result = worlds.with_world(reopened, &mut |w| {
            let text = BlocksRead::entity_nbt(w, w.handle(), pos).unwrap();
            let data = soulshale_nbt::snbt::parse_compound(&text).unwrap();
            assert!(!data.get_bool_or("is_waxed", true));
            status::OK
        });
        assert_eq!(result, status::OK);
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
