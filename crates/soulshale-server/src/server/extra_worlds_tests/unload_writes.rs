use super::*;
use soulshale_plugin_host::GlobalWorlds;

pub(super) fn creator(name: &str) -> WorldCreator<'_> {
    WorldCreator {
        name,
        environment: environment::NORMAL,
        generator: "flat",
        generator_settings: "",
        seed: Some(7),
        structures: false,
        bonus_chest: false,
        dimension_type: "",
        spawn: Some(([0.0, 80.0, 0.0], [0.0; 2])),
        base: "",
        replaces: None,
        only_new: false,
    }
}

pub(super) const POS: soulshale_abi::BlockPos = soulshale_abi::BlockPos { x: 8, y: 80, z: 8 };

/// Opens the world `Gone` and sets a block in it.
pub(super) fn open_with_block(worlds: &mut lent::LentWorlds<'_>, block: u32) -> WorldHandle {
    open_named(worlds, "Gone", block)
}

fn open_named(worlds: &mut lent::LentWorlds<'_>, name: &str, block: u32) -> WorldHandle {
    use soulshale_plugin_host::api::{BlocksWrite, ChunksWrite};
    let index = worlds.open_world(&creator(name), true).unwrap();
    let mut handle = None;
    let result = worlds.with_world(index, &mut |w| {
        let world = w.handle();
        handle = Some(world);
        ChunksWrite::load(w, world, 0, 0).unwrap();
        BlocksWrite::set(
            w,
            world,
            POS,
            block,
            soulshale_abi::blocks::set_mode::NO_PHYSICS,
        )
        .unwrap();
        status::OK
    });
    assert_eq!(result, status::OK);
    handle.unwrap()
}

fn block(worlds: &mut lent::LentWorlds<'_>, world: WorldHandle) -> u32 {
    use soulshale_plugin_host::api::{BlocksRead, ChunksWrite};
    let mut found = 0;
    worlds.with_world(world.index, &mut |w| {
        ChunksWrite::load(w, world, 0, 0).unwrap();
        found = BlocksRead::get(w, world, POS).unwrap();
        status::OK
    });
    found
}

/// Bukkit's `unloadWorld(world, false)` while the world's chunks are still being written: it
/// succeeds at once, also after a player went to another world, and nothing writes into the
/// folder afterwards, which the plugin deletes (Multiverse's `/mv delete`).
#[test]
fn a_world_unloads_and_its_folder_goes_while_its_chunks_are_written() {
    let stone = u32::from(soulshale_data::block::ids::STONE.default_state().0);
    let glass = u32::from(soulshale_data::block::ids::GLASS.default_state().0);
    for (format, parallel) in [("anvil", false), ("soulshale", false), ("anvil", true)] {
        let (dir, mut server) = start(
            &format!("unload-writes-{format}-{parallel}"),
            &format!(
                "[storage]\nworld-format = \"{format}\"\n\n\
                 [performance.tick]\nparallel-dimensions = {parallel}\n"
            ),
        );
        server.set_pause_when_empty(0);
        let folder = dir.join("world/dimensions/minecraft/gone");
        let global = server.global.clone();
        let writer = global.world.level.writer();
        for (saved, linked, save) in [
            (false, false, false),
            (false, true, false),
            (true, false, false),
            (true, true, false),
            (false, false, true),
            (false, true, true),
        ] {
            let case = format!("{format}, parallel {parallel}: {saved} {linked} {save}");
            let mut worlds = lent::LentWorlds::new(&mut server);
            worlds.lend();
            let gone = open_with_block(&mut worlds, stone);
            // Its records wait in the journal for the next joint save.
            worlds.save_now(gone, false).unwrap();
            drop(worlds);
            server.start_pre_rounds();
            for _ in 0..3 {
                server.step_once();
            }
            server.save_everything(false, true, None);
            if linked {
                let journal = writer.journal().unwrap();
                journal.link(0);
                journal.link(u16::try_from(gone.index).unwrap());
            }
            let mut worlds = lent::LentWorlds::new(&mut server);
            worlds.lend();
            assert_eq!(block(&mut worlds, gone), stone, "{case}");
            worlds.with_world(gone.index, &mut |w| {
                soulshale_plugin_host::api::BlocksWrite::set(
                    w,
                    gone,
                    POS,
                    glass,
                    soulshale_abi::blocks::set_mode::NO_PHYSICS,
                )
                .unwrap();
                status::OK
            });
            if saved {
                worlds.save_now(gone, false).unwrap();
            }
            assert_eq!(worlds.unload_now(gone, save), Ok(()), "{case}");

            // Loaded again it has every accepted save and no change after it.
            let index = worlds.open_world(&creator("Gone"), false).unwrap();
            let mut again = gone;
            worlds.with_world(index, &mut |w| {
                again = w.handle();
                status::OK
            });
            let want = if saved || save { glass } else { stone };
            assert_eq!(block(&mut worlds, again), want, "{case}");
            assert_eq!(worlds.unload_now(again, false), Ok(()), "{case}");
            fs::remove_dir_all(&folder).unwrap();
            drop(worlds);
            server.save_everything(false, true, None);
            for _ in 0..5 {
                server.step_once();
            }
            assert!(writer.publish_now(), "{case}");
            assert!(!folder.exists(), "{case}: the folder came back");
        }
        server.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}

/// A plugin's `unload` with a save takes the world out in a later global phase: a change until
/// then is saved too, and the world can be opened again at any moment.
#[test]
fn an_unload_with_a_save_keeps_later_changes() {
    use soulshale_plugin_host::api::BlocksWrite;
    let stone = u32::from(soulshale_data::block::ids::STONE.default_state().0);
    let glass = u32::from(soulshale_data::block::ids::GLASS.default_state().0);
    for (format, parallel) in [("anvil", false), ("soulshale", true)] {
        let (dir, mut server) = start(
            &format!("unload-ahead-{format}-{parallel}"),
            &format!(
                "[storage]\nworld-format = \"{format}\"\n\n\
                 [performance.tick]\nparallel-dimensions = {parallel}\n"
            ),
        );
        server.set_pause_when_empty(0);
        for (reopen, block_set) in [("later", glass), ("background", stone), ("now", glass)] {
            let case = format!("{format}, parallel {parallel}: {reopen}");
            let mut worlds = lent::LentWorlds::new(&mut server);
            worlds.lend();
            let other = if block_set == glass { stone } else { glass };
            let gone = open_with_block(&mut worlds, other);
            drop(worlds);
            let id = WorldId(u16::try_from(gone.index).unwrap());
            let dims = server.global.world.dimensions.clone();
            server.unload_later(id, true);
            // The second request changes nothing about the first one's save.
            server.unload_later(id, false);
            assert!(dims.is_loaded(id) && dims.closing(id).is_some(), "{case}");

            let mut worlds = lent::LentWorlds::new(&mut server);
            worlds.lend();
            worlds.with_world(gone.index, &mut |w| {
                let quiet = soulshale_abi::blocks::set_mode::NO_PHYSICS;
                BlocksWrite::set(w, gone, POS, block_set, quiet).unwrap();
                status::OK
            });
            if reopen == "now" {
                worlds.open_world(&creator("Gone"), false).unwrap();
            }
            drop(worlds);
            if reopen == "background" {
                let spec = crate::worlds::WorldSpec::from_creator(&creator("Gone")).unwrap();
                server.open_world_in_background(&spec, false).unwrap();
                while dims.generation(id) == Some(gone.generation) {
                    server.step_once();
                }
                server.step_until_loaded(id);
            }
            if reopen == "later" {
                server.step_until_unloaded(id);
            }
            assert_ne!(dims.generation(id), Some(gone.generation), "{case}");
            for _ in 0..3 {
                server.step_once();
            }
            let mut worlds = lent::LentWorlds::new(&mut server);
            worlds.lend();
            let index = worlds.open_world(&creator("Gone"), false).unwrap();
            let mut again = gone;
            worlds.with_world(index, &mut |w| {
                again = w.handle();
                status::OK
            });
            assert!(dims.closing(id).is_none(), "{case}");
            assert_eq!(block(&mut worlds, again), block_set, "{case}");
            assert_eq!(worlds.unload_now(again, false), Ok(()), "{case}");
        }
        server.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}

/// Worlds a plugin unloads together with a save go together; one that is opened again while it
/// waits is saved, and stays loaded.
#[test]
fn worlds_unloaded_together_with_a_save_are_all_saved() {
    let stone = u32::from(soulshale_data::block::ids::STONE.default_state().0);
    let (dir, mut server) = start("unload-together", "");
    let names = ["GoneA", "GoneB", "GoneC"];
    let mut worlds = lent::LentWorlds::new(&mut server);
    worlds.lend();
    let ids = names.map(|name| {
        let handle = open_named(&mut worlds, name, stone);
        WorldId(u16::try_from(handle.index).unwrap())
    });
    drop(worlds);
    let dims = server.global.world.dimensions.clone();
    for id in ids {
        server.unload_later(id, true);
        assert!(dims.is_loaded(id) && dims.closing(id).is_some());
    }
    let mut worlds = lent::LentWorlds::new(&mut server);
    worlds.lend();
    worlds.open_world(&creator("GoneB"), false).unwrap();
    drop(worlds);
    server.step_until_unloaded(ids[0]);
    server.step_until_unloaded(ids[2]);
    assert!(dims.is_loaded(ids[1]) && dims.closing(ids[1]).is_none());
    let mut worlds = lent::LentWorlds::new(&mut server);
    worlds.lend();
    for name in names {
        let index = worlds.open_world(&creator(name), false).unwrap();
        let mut again = None;
        worlds.with_world(index, &mut |w| {
            again = Some(w.handle());
            status::OK
        });
        assert_eq!(block(&mut worlds, again.unwrap()), stone, "{name}");
    }
    drop(worlds);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// Items a plugin takes from a chest of a world without players are gone after an unload
/// without saving once the chunk was unloaded, as on Paper: its record is written, not dropped.
#[test]
fn an_emptied_chest_of_an_unloaded_chunk_stays_empty_without_a_save() {
    use soulshale_plugin_host::api::{BlocksRead, BlocksWrite, ChunksWrite};

    let chest = u32::from(soulshale_data::block::ids::CHEST.default_state().0);
    for format in ["anvil", "soulshale"] {
        let (dir, mut server) = start(
            &format!("unload-chest-{format}"),
            &format!("[storage]\nworld-format = \"{format}\"\n"),
        );
        server.set_pause_when_empty(0);
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        let gone = open_with_block(&mut worlds, chest);
        let fill = |worlds: &mut lent::LentWorlds<'_>, items: &str| {
            let result = worlds.with_world(gone.index, &mut |w| {
                ChunksWrite::load(w, gone, 0, 0).unwrap();
                BlocksWrite::merge_entity_nbt(w, gone, POS, items).unwrap();
                status::OK
            });
            assert_eq!(result, status::OK);
        };
        fill(
            &mut worlds,
            "{Items:[{Slot:0b,id:\"minecraft:diamond\",count:3}]}",
        );
        worlds.save_now(gone, true).unwrap();
        fill(&mut worlds, "{Items:[]}");
        drop(worlds);
        let deadline = Instant::now() + WAIT;
        loop {
            server.step_once();
            let mut worlds = lent::LentWorlds::new(&mut server);
            worlds.lend();
            let world = worlds.world(gone.index as usize).unwrap();
            // Hidden is not enough: it stays in memory for the unload delay, as on Paper.
            let pos = soulshale_base::ChunkPos::new(0, 0);
            if world.level().chunks.checkpoint(pos).is_none() {
                break;
            }
            assert!(Instant::now() < deadline, "the chunk unloads");
        }
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        assert_eq!(worlds.unload_now(gone, false), Ok(()), "{format}");
        let index = worlds.open_world(&creator("Gone"), false).unwrap();
        let mut found = String::new();
        worlds.with_world(index, &mut |w| {
            let world = w.handle();
            ChunksWrite::load(w, world, 0, 0).unwrap();
            assert_eq!(BlocksRead::get(w, world, POS).unwrap(), chest);
            found = BlocksRead::entity_nbt(w, world, POS).unwrap();
            status::OK
        });
        assert!(!found.contains("diamond"), "{format}: {found}");
        drop(worlds);
        server.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}

/// A child process that is just starting has a copy of every open file until it runs its program:
/// it must not keep the folder of an unloaded world locked.
#[test]
fn a_world_lock_ends_although_a_starting_child_has_a_copy_of_the_file() {
    let dir = std::env::temp_dir().join(format!("soulshale-world-lock-{}", std::process::id()));
    let lock = lock_world(&dir).unwrap();
    let copy = lock.0.try_clone().unwrap();
    assert!(lock_world(&dir).is_err(), "a held world is locked");
    drop(lock);
    drop(lock_world(&dir).expect("the folder is free at once"));
    drop(copy);
    let _ = fs::remove_dir_all(&dir);
}
