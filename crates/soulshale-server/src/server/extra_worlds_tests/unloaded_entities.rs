//! Entities a plugin changes though their chunk is not loaded (`entities.open_unloaded`), when they
//! change world or their world unloads before the change ends: each exists once, with its items.

use soulshale_base::ChunkPos;
use soulshale_game::level::Level;
use soulshale_plugin_host::GlobalWorlds;

use super::super::unload_writes::creator;
use super::super::*;

/// Hears every removal, as a plugin that holds every entity.
struct WatchAll;
impl soulshale_game::hooks::GameHooks for WatchAll {
    fn watches_removal(&self, _: u128) -> bool {
        true
    }
}

const FAR: ChunkPos = ChunkPos::new(40, 0);
/// A zombie with a diamond sword, a minecart with diamonds and the armor stand riding it.
const ZOMBIE: u128 = 0x11aa_22bb_33cc_44dd_55ee_66ff_7788_9901;
const CART: u128 = ZOMBIE + 1;
const STAND: u128 = ZOMBIE + 2;

fn far_level<'a>(worlds: &'a mut lent::LentWorlds<'_>, world: WorldHandle) -> &'a mut Level {
    worlds.world(world.index as usize).unwrap().level_mut()
}

fn handle_of(worlds: &mut lent::LentWorlds<'_>, index: u32) -> WorldHandle {
    let mut handle = None;
    worlds.with_world(index, &mut |w| {
        handle = Some(w.handle());
        status::OK
    });
    handle.unwrap()
}

/// Steps the server with `FAR` of the world loaded for entities, and lets it go again.
fn visit(server: &mut Server, world: WorldHandle, then: impl FnOnce(&mut Level)) {
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    let ticket = far_level(&mut worlds, world).chunks.add_ticket(FAR, 32);
    drop(worlds);
    let until = Instant::now() + WAIT;
    loop {
        server.step_once();
        let mut worlds = lent::LentWorlds::new(server);
        worlds.lend();
        let level = far_level(&mut worlds, world);
        if level.entities_loaded(FAR) {
            then(level);
            level.chunks.remove_ticket(ticket);
            break;
        }
        assert!(Instant::now() < until, "the chunk loads");
    }
    server.step_once();
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    let level = far_level(&mut worlds, world);
    level.chunks.hold_unload(FAR, 100_000);
    assert!(level.chunks.is_loaded_full(FAR) && !level.entities_loaded(FAR));
}

/// Opens the world `name`, whose chunk `FAR` stores the entities and is not loaded any more.
fn hidden(server: &mut Server, name: &str) -> WorldHandle {
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    let index = worlds.open_world(&creator(name), true).unwrap();
    let world = handle_of(&mut worlds, index);
    far_level(&mut worlds, world).set_hooks(Arc::new(WatchAll));
    drop(worlds);
    visit(server, world, |level| {
        let stand = "{id:\"minecraft:armor_stand\",Pos:[648.5d,80.0d,4.5d],NoGravity:1b}";
        let stand = soulshale_nbt::snbt::parse_compound(stand)
            .unwrap()
            .with("UUID", soulshale_nbt::Tag::uuid(STAND));
        for (uuid, data) in [
            (
                ZOMBIE,
                "{id:\"minecraft:zombie\",Pos:[644.5d,80.0d,4.5d],PersistenceRequired:1b,\
                 NoGravity:1b,equipment:{mainhand:{id:\"minecraft:diamond_sword\",count:1}}}",
            ),
            (
                CART,
                "{id:\"minecraft:chest_minecart\",Pos:[648.5d,80.0d,4.5d],NoGravity:1b,\
                 Items:[{Slot:3b,id:\"minecraft:diamond\",count:7}]}",
            ),
        ] {
            let mut nbt = soulshale_nbt::snbt::parse_compound(data)
                .unwrap()
                .with("UUID", soulshale_nbt::Tag::uuid(uuid));
            if uuid == CART {
                let mut list = soulshale_nbt::List::default();
                list.0.push(soulshale_nbt::Tag::Compound(stand.clone()));
                nbt.insert("Passengers", soulshale_nbt::Tag::List(list));
            }
            assert!(level.load_entity(nbt));
        }
    });
    world
}

/// The live copies of each entity in the world, and those its chunk `FAR` stores.
fn copies(worlds: &mut lent::LentWorlds<'_>, world: WorldHandle) -> [(usize, usize); 3] {
    let level = far_level(worlds, world);
    let store = &level.entities.store;
    [ZOMBIE, CART, STAND].map(|uuid| {
        let live = store
            .ids()
            .filter(|&id| store.get(id).is_some_and(|e| e.uuid() == uuid));
        let bytes = uuid.to_be_bytes();
        let stored = level.chunks.stored_entities(FAR).iter();
        let stored = stored.map(|r| r.windows(16).filter(|w| *w == bytes).count());
        (live.count(), stored.sum())
    })
}

/// How often the stored entities of `FAR` name `text`.
fn named(level: &Level, text: &str) -> usize {
    let records = level.chunks.stored_entities(FAR).iter();
    let count = records.map(|r| {
        r.windows(text.len())
            .filter(|w| *w == text.as_bytes())
            .count()
    });
    count.sum()
}

/// The change: the entity is open, and gets a tag.
fn open_and_tag(worlds: &mut lent::LentWorlds<'_>, world: WorldHandle, uuid: u128) {
    let level = far_level(worlds, world);
    assert!(level.open_unloaded(uuid));
    let id = level.entities.store.by_uuid(uuid).unwrap();
    assert!(level.entities.add_tag(id, "changed"));
}

/// A plugin moves such an entity to another world: it is there with what rides it and its items,
/// changed, and in the old world neither live, nor stored, nor after a save.
#[test]
fn an_unloaded_entity_changes_world_once() {
    for parallel in [false, true] {
        let (dir, mut server) = start(
            &format!("unloaded-moves-{parallel}"),
            &format!("[performance.tick]\nparallel-dimensions = {parallel}\n"),
        );
        server.set_pause_when_empty(0);
        let old = hidden(&mut server, "Old");
        let mut there = to(&server.services(), WorldId(0));
        there.pos.y = 95.0;

        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        assert_eq!(copies(&mut worlds, old), [(0, 1); 3]);
        // The mob, and the rider alone: its cart stays with its diamonds.
        for uuid in [ZOMBIE, STAND] {
            open_and_tag(&mut worlds, old, uuid);
            worlds.move_entity_now(uuid, &there, 0).unwrap();
            let level = far_level(&mut worlds, old);
            level.close_unloaded(uuid);
            assert!(!level.still_unloaded(uuid) && !level.open_unloaded(uuid));
        }
        assert_eq!(copies(&mut worlds, old), [(0, 0), (0, 1), (0, 0)]);
        assert_eq!(
            named(far_level(&mut worlds, old), "minecraft:diamond_sword"),
            0
        );
        // A refused move leaves the cart; then it goes too.
        open_and_tag(&mut worlds, old, CART);
        let mut outside = there;
        outside.pos.x = 4.0e7;
        assert!(worlds.move_entity_now(CART, &outside, 0).is_err());
        far_level(&mut worlds, old).close_unloaded(CART);
        assert_eq!(copies(&mut worlds, old), [(0, 0), (0, 1), (0, 0)]);
        assert_eq!(named(far_level(&mut worlds, old), "minecraft:diamond"), 1);
        assert!(far_level(&mut worlds, old).open_unloaded(CART));
        worlds.move_entity_now(CART, &there, 0).unwrap();
        // A save before the change ends has it in the new world only.
        worlds.save_now(old, false).unwrap();
        far_level(&mut worlds, old).close_unloaded(CART);
        assert_eq!(copies(&mut worlds, old), [(0, 0); 3]);
        let level = worlds.world(0).unwrap().level_mut();
        let store = &level.entities.store;
        for uuid in [ZOMBIE, CART, STAND] {
            let ids = store.ids();
            let count = ids.filter(|&id| store.get(id).is_some_and(|e| e.uuid() == uuid));
            assert_eq!(count.count(), 1, "{uuid:x}");
            let id = store.by_uuid(uuid).unwrap();
            assert!(level.entities.tags_of(id).iter().any(|t| t == "changed"));
        }

        // The old world opened again does not have them. The arrival's chunk takes a tick to load
        // its own entities: no joint save before.
        drop(worlds);
        for _ in 0..3 {
            server.step_once();
        }
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        worlds.unload_now(old, true).unwrap();
        let index = worlds.open_world(&creator("Old"), false).unwrap();
        let again = handle_of(&mut worlds, index);
        drop(worlds);
        visit(&mut server, again, |level| {
            assert_eq!(level.entities.store.ids().count(), 0);
        });
        server.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}

/// The world unloads while such an entity is changed: opened again it has the entities once, with
/// the change after a save and without it otherwise, and nothing writes into a deleted folder.
#[test]
fn a_world_unloads_with_an_unloaded_entity_open() {
    for (format, parallel) in [("anvil", false), ("soulshale", false), ("soulshale", true)] {
        let (dir, mut server) = start(
            &format!("unloaded-goes-{format}-{parallel}"),
            &format!(
                "[storage]\nworld-format = \"{format}\"\n\n\
                 [performance.tick]\nparallel-dimensions = {parallel}\n"
            ),
        );
        server.set_pause_when_empty(0);
        for how in ["save", "no save", "later"] {
            let case = format!("{format}, parallel {parallel}: {how}");
            let gone = hidden(&mut server, "Gone");
            let mut worlds = lent::LentWorlds::new(&mut server);
            worlds.lend();
            worlds.save_now(gone, true).unwrap();
            open_and_tag(&mut worlds, gone, ZOMBIE);
            // Through its rider.
            open_and_tag(&mut worlds, gone, STAND);
            if how == "later" {
                drop(worlds);
                let id = WorldId(u16::try_from(gone.index).unwrap());
                server.unload_later(id, true);
                server.step_until_unloaded(id);
                worlds = lent::LentWorlds::new(&mut server);
                worlds.lend();
            } else {
                assert_eq!(worlds.unload_now(gone, how == "save"), Ok(()), "{case}");
            }
            let index = worlds.open_world(&creator("Gone"), false).unwrap();
            let again = handle_of(&mut worlds, index);
            drop(worlds);
            visit(&mut server, again, |level| {
                let store = &level.entities.store;
                for uuid in [ZOMBIE, CART, STAND] {
                    let ids = store.ids();
                    let count = ids.filter(|&id| store.get(id).is_some_and(|e| e.uuid() == uuid));
                    assert_eq!(count.count(), 1, "{case}: {uuid:x}");
                }
                for uuid in [ZOMBIE, STAND] {
                    let tags = level.entities.tags_of(store.by_uuid(uuid).unwrap());
                    let changed = tags.iter().any(|t| t == "changed");
                    assert_eq!(changed, how != "no save", "{case}: {uuid:x}");
                }
            });
            let mut worlds = lent::LentWorlds::new(&mut server);
            worlds.lend();
            assert_eq!(copies(&mut worlds, again), [(0, 1); 3], "{case}");
            let level = far_level(&mut worlds, again);
            assert_eq!(named(level, "minecraft:diamond_sword"), 1, "{case}");
            assert_eq!(
                named(level, "minecraft:diamond"),
                2,
                "{case}: sword and stack"
            );

            // Its folder goes while an entity is open: nothing brings it back.
            level.set_hooks(Arc::new(WatchAll));
            assert_eq!(worlds.unload_now(again, false), Ok(()), "{case}");
            fs::remove_dir_all(dir.join("world/dimensions/minecraft/gone")).unwrap();
            drop(worlds);
            server.save_everything(false, true, None);
            for _ in 0..3 {
                server.step_once();
            }
            assert!(
                !dir.join("world/dimensions/minecraft/gone").exists(),
                "{case}"
            );
        }
        server.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}
