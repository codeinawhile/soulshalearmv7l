//! `/tp` and `/spreadplayers` of a ridden vehicle (`Entity.teleport`): what rides it comes along
//! and keeps its seat.

use std::fmt::Write as _;

use super::super::unload_transfers::killed;
use super::*;

const TO_NETHER: &str = "execute in minecraft:the_nether run tp";

impl Scene {
    fn tp_to_nether(&mut self) {
        let line = format!("{TO_NETHER} {THE_BOAT} 4000.5 100 8.5");
        self.server.run_console_command(&line);
    }

    fn arrive(&mut self) {
        let there = |s: &mut Server| on(s, NETHER, |w| w.entities().store.by_uuid(BOAT).is_some());
        assert!(step_until(&mut self.server, there), "the boat arrives");
        self.settle();
    }

    /// The X of the boat, the pig and the player in the overworld.
    fn xs(&mut self) -> [f64; 3] {
        on(&mut self.server, HOME, |w| {
            let store = &w.entities().store;
            [BOAT, PIG, RIDER].map(|uuid| {
                let id = store.by_uuid(uuid).unwrap();
                store.get(id).unwrap().pos().x
            })
        })
    }
}

#[test]
fn riders_come_along_when_a_command_teleports_their_vehicle() {
    for parallel in [false, true] {
        let toml = format!("[performance.tick]\nparallel-dimensions = {parallel}\n");
        let mut scene = scene_with(&format!("tp-{parallel}"), Answer::Go, &toml);
        for line in [
            "forceload add 88 88",
            "fill 84 64 84 92 64 92 minecraft:stone",
        ] {
            scene.server.run_console_command(line);
            scene.server.step_once();
        }
        // Test servers have no Vanilla tags; `/spreadplayers` looks for ground of this one.
        let game = &scene.server.global.systems.game;
        let mut tags = (*game.tags()).clone();
        let ground = soulshale_data::tags::block::ENTITIES_CAN_TELEPORT_TO.name();
        let blocks = tags
            .entry(soulshale_data::names::registry::BLOCK.to_owned())
            .or_default();
        blocks.insert(ground.to_owned(), vec!["minecraft:stone".to_owned()]);
        game.set_tags(Arc::new(tags));
        // Within the world all are there at once.
        for line in [
            format!("tp {THE_BOAT} 40.5 100 8.5"),
            format!("spreadplayers 88 88 0 1 false {THE_BOAT}"),
        ] {
            let before = scene.xs();
            scene.server.run_console_command(&line);
            let after = scene.xs();
            assert!((after[0] - before[0]).abs() > 5.0, "{line}: {after:?}");
            assert!(
                after.iter().all(|x| (x - after[0]).abs() < 2.0),
                "{line}: {after:?}"
            );
            scene.assert_home();
        }

        scene.tp_to_nether();
        scene.arrive();
        assert_eq!(scene.count(HOME), [0, 0, 0]);
        assert_eq!(scene.count(NETHER), [1, 1, 1]);
        assert!(scene.whole(NETHER));
        assert_eq!(scene.causes(), [teleport_cause::COMMAND]);
        scene.end();
    }
}

#[test]
fn a_ridden_vehicle_keeps_its_motion_along_relative_axes() {
    for parallel in [false, true] {
        let toml = format!("[performance.tick]\nparallel-dimensions = {parallel}\n");
        let mut scene = scene_with(&format!("tp-motion-{parallel}"), Answer::Go, &toml);
        // A boat has no motion on the server while a player steers it; the pig is not steered.
        for line in [
            format!("ride {THE_PIG} dismount"),
            "ride Rider dismount".to_owned(),
            format!("ride Rider mount {THE_PIG}"),
        ] {
            scene.server.run_console_command(&line);
        }
        scene.hold_far();
        let far = soulshale_base::ChunkPos::new(250, 0);
        let loaded = |s: &mut Server| on(s, NETHER, |w| w.level().entities_loaded(far));
        assert!(step_until(&mut scene.server, loaded));
        on(&mut scene.server, HOME, |w| {
            let store = &mut w.entities_mut().store;
            let id = store.by_uuid(PIG).unwrap();
            let motion = soulshale_base::Vec3::new(0.5, 0.0, 0.5);
            store.get_mut(id).unwrap().set_velocity(motion);
        });
        let to = "execute in minecraft:the_nether positioned 4000.5 100 8.5 run tp";
        let line = format!("{to} {THE_PIG} 4000.5 ~ ~");
        scene.server.run_console_command(&line);
        let there =
            |s: &mut Server| on(s, NETHER, |w| w.entities().player_by_uuid(RIDER).is_some());
        assert!(step_until(&mut scene.server, there), "the rider arrives");
        let motion = on(&mut scene.server, NETHER, |w| {
            let entities = w.entities();
            let pig = entities.store.by_uuid(PIG).unwrap();
            let player = entities.player_by_uuid(RIDER).unwrap();
            assert_eq!(entities.vehicle_of(player), Some(pig));
            entities.store.get(pig).unwrap().velocity()
        });
        assert!(motion.x.abs() < 0.01 && motion.z > 0.2, "{motion:?}");
        assert_eq!(scene.count(HOME), [1, 0, 0]);
        assert_eq!(scene.count(NETHER), [0, 1, 1]);
        scene.end();
    }
}

#[test]
fn who_may_not_go_or_is_teleported_too_leaves_the_vehicle() {
    // On Paper only the rider whose event is cancelled stays.
    let mut refused = scene("tp-refused", Answer::Cancel);
    refused.hold_far();
    refused.tp_to_nether();
    refused.arrive();
    assert_eq!(refused.count(HOME), [0, 0, 1]);
    assert_eq!(refused.count(NETHER), [1, 1, 0]);
    refused.end();

    // The rider alone gets off, also when its vehicle was teleported just before.
    for vehicle_first in [false, true] {
        let mut scene = scene(&format!("tp-both-{vehicle_first}"), Answer::Go);
        scene.hold_far();
        if vehicle_first {
            scene.tp_to_nether();
        }
        let line = format!("{TO_NETHER} Rider 4000.5 100 8.5");
        scene.server.run_console_command(&line);
        let gone = step_until(&mut scene.server, |s| {
            on(s, NETHER, |w| w.entities().player_by_uuid(RIDER).is_some())
        });
        assert!(gone, "the rider arrives");
        if vehicle_first {
            scene.arrive();
        }
        let boat = usize::from(vehicle_first);
        assert_eq!(scene.count(HOME), [1 - boat, 1 - boat, 0]);
        assert_eq!(scene.count(NETHER), [boat, boat, 1]);
        let rides = on(&mut scene.server, NETHER, |w| {
            let entities = w.entities();
            let player = entities.player_by_uuid(RIDER).unwrap();
            entities.vehicle_of(player).is_some()
        });
        assert!(!rides);
        scene.end();
    }
}

/// Boats, pigs, stacks of diamonds and the player's logs in the files of the stopped or killed
/// server in `dir`: in the chunks of both worlds and with the player's data.
fn stored(dir: &Path, toml: &str, home: soulshale_base::ChunkPos) -> [i32; 4] {
    let mut server = start_in(dir, toml);
    server.set_pause_when_empty(0);
    let far = soulshale_base::ChunkPos::new(250, 0);
    let mut found = String::new();
    for (world, name, at) in [(HOME, "overworld", home), (NETHER, "the_nether", far)] {
        server.run_console_command(&format!(
            "execute in minecraft:{name} run forceload add {} {}",
            at.x * 16,
            at.z * 16
        ));
        let loaded = |s: &mut Server| on(s, world, |w| w.level().entities_loaded(at));
        assert!(step_until(&mut server, loaded), "{name}");
        on(&mut server, world, |w| {
            for uuid in [BOAT, PIG] {
                let store = &w.entities().store;
                for id in store
                    .ids()
                    .filter(|&id| store.get(id).is_some_and(|e| e.uuid() == uuid))
                {
                    let mut nbt = w.level().save_entity(id).unwrap();
                    nbt.remove("Passengers");
                    let _ = write!(found, "{nbt:?}");
                }
            }
        });
    }
    let disk = PlayerDataStore::files(server.global.world.level.data.dir());
    let saved = disk.load(RIDER).unwrap().unwrap().other;
    let _ = write!(found, "{:?}", saved.get("RootVehicle"));
    let logs = soulshale_game::inventory::PlayerInventory::load(&saved);
    let logs = logs.items.iter().filter(|s| s.item == OAK_LOG.0);
    let logs = logs.map(|s| s.count).sum();
    server.shutdown();
    let count = |what: &str| i32::try_from(found.matches(what).count()).unwrap();
    [
        count("\"minecraft:oak_chest_boat\""),
        count("\"minecraft:pig\""),
        count("\"minecraft:diamond\""),
        logs,
    ]
}

/// The worlds tick at the same time and only one of them is saved, or the server stops: the
/// files have the boat, its pig, its diamonds and the player's logs once, wherever a kill comes.
#[test]
fn a_vehicle_teleported_during_a_save_or_stop_is_stored_once() {
    let toml = "[performance.tick]\nparallel-dimensions = true\n";
    for (ridden, saved) in [(true, HOME), (true, NETHER), (false, HOME), (false, NETHER)] {
        let name = format!("tp-saved-{ridden}-{}", saved.0);
        let mut scene = scene_with(&name, Answer::Go, toml);
        if !ridden {
            scene.server.run_console_command("ride Rider dismount");
        }
        let home = on(&mut scene.server, HOME, |w| {
            let store = &w.entities().store;
            let pos = store.get(store.by_uuid(BOAT).unwrap()).unwrap().pos();
            soulshale_base::BlockPos::containing(pos.x, pos.y, pos.z).chunk()
        });
        let save = |scene: &mut Scene, world| {
            let world = handle(&scene.server.services(), world);
            let mut worlds = lent::LentWorlds::new(&mut scene.server);
            worlds.lend();
            worlds.save_now(world, true).unwrap();
            drop(worlds);
            assert!(scene.server.global.world.level.writer().barrier());
        };
        let check = |scene: &Scene, when: &str| {
            let image = killed(&scene.dir, "image");
            assert_eq!(stored(&image, toml, home), [1, 1, 1, 5], "{name}, {when}");
            let _ = fs::remove_dir_all(&image);
        };
        save(&mut scene, HOME);
        scene.hold_far();
        scene.tp_to_nether();
        save(&mut scene, saved);
        check(&scene, "it waits");
        scene.arrive();
        check(&scene, "it arrived");
        save(&mut scene, saved);
        check(&scene, "one world is saved");
        // Back, and the server stops before or while it goes.
        let back = format!("execute in minecraft:overworld run tp {THE_BOAT} 8.5 100 8.5");
        let back = format!("execute in minecraft:the_nether run {back}");
        scene.server.run_console_command(&back);
        let Scene { dir, server, .. } = scene;
        server.shutdown();
        let near = soulshale_base::ChunkPos::new(0, 0);
        assert_eq!(stored(&dir, toml, near), [1, 1, 1, 5], "{name}, stopped");
        let _ = fs::remove_dir_all(&dir);
    }
}
