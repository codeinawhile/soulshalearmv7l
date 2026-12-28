//! Entities plugins hold whose chunk is no longer loaded.

use std::sync::Arc;

use soulshale_base::{BlockPos, ChunkPos, Vec3};

use super::Level;
use super::tests::{flat_level, tick};
use crate::gameplay_actions::action;
use crate::hooks::{Event, EventKind, GameHooks, HookWorld};
use soulshale_world::chunks::Visibility;

/// What a plugin removes stays removed when the entity's chunk is no longer loaded: until the
/// chunk leaves memory it goes out of the stored entities, once, with its passengers and
/// contents left behind; nothing else in the chunk changes, and an entity loaded again is
/// the same one for the plugins while the chunk was in memory (#2608).
#[test]
fn a_plugin_removes_an_entity_whose_chunk_is_not_loaded() {
    struct Watch;
    impl GameHooks for Watch {
        fn watches_removal(&self, uuid: u128) -> bool {
            uuid != uuid_of(6)
        }
    }
    fn uuid_of(n: u128) -> u128 {
        n << 96 | n << 64 | n << 32 | n
    }
    fn uuids(level: &Level, chunk: ChunkPos) -> Vec<u128> {
        let read = |record: &std::sync::Arc<[u8]>| {
            let mut budget = soulshale_nbt::Budget::record(record.len());
            match soulshale_nbt::read::read_network(&mut &record[..], &mut budget) {
                Ok(Some(soulshale_nbt::Tag::Compound(nbt))) => nbt.get_uuid("UUID").expect("UUID"),
                other => panic!("not an entity: {other:?}"),
            }
        };
        let mut all: Vec<u128> = level
            .chunks
            .stored_entities(chunk)
            .iter()
            .map(read)
            .collect();
        all.sort_unstable();
        all
    }

    let mut level = flat_level();
    level.set_hooks(std::sync::Arc::new(Watch));
    let far = ChunkPos::new(40, 0);
    let stand = |n: u128, more: &str| {
        format!(
            "{{id:\"minecraft:armor_stand\",Pos:[640.5d,-60.0d,4.5d],UUID:[I;{n},{n},{n},{n}]{more}}}"
        )
    };
    let cart = "{id:\"minecraft:chest_minecart\",Pos:[641.5d,-60.0d,4.5d],UUID:[I;5,5,5,5],\
                Items:[{Slot:3b,id:\"minecraft:diamond\",count:7}]}";
    let rider = stand(4, "");
    let vehicle = stand(3, &format!(",Passengers:[{rider}]"));
    for nbt in [&stand(1, ""), &stand(2, ""), &vehicle, cart, &stand(6, "")] {
        assert!(level.load_entity(soulshale_nbt::snbt::parse_compound(nbt).expect("snbt")));
    }
    assert!(!level.remove_unloaded(uuid_of(1)), "it is loaded");
    level.unload_hidden();
    assert_eq!(level.entities.store.ids().count(), 0);
    assert_eq!(uuids(&level, far), [1, 2, 3, 5, 6].map(uuid_of));

    assert_eq!(level.unloaded_in(uuid_of(1)), Some(far));
    assert!(level.remove_unloaded(uuid_of(1)));
    assert!(!level.remove_unloaded(uuid_of(1)), "it goes once");
    assert!(!level.remove_unloaded(uuid_of(6)), "no plugin watched it");
    assert!(level.remove_unloaded(uuid_of(3)));
    assert_eq!(uuids(&level, far), [2, 4, 5, 6].map(uuid_of));

    // A save between the unload and the removal has the entity, the next one not.
    level.save(false);
    assert!(level.remove_unloaded(uuid_of(5)));
    level.save(false);
    let left = uuids(&level, far);
    assert_eq!(
        left.len(),
        4,
        "the stands and one stack of diamonds: {left:x?}"
    );
    assert!(!left.contains(&uuid_of(5)));

    // Loaded again, they are the same entities for the plugins that held them.
    let ticket = level.chunks.player_ticket_level();
    level.chunks.add_ticket(far, ticket);
    let simulation = level.chunks.player_simulation_level();
    level.chunks.add_simulation_ticket(far, simulation);
    for _ in 0..8 {
        tick(&mut level);
    }
    assert!(level.chunks.entities_loaded(far));
    assert!(level.entities.store.by_uuid(uuid_of(1)).is_none());
    assert!(level.entities.store.by_uuid(uuid_of(2)).is_some());
    assert_eq!(level.entities.store.ids().count(), 4);
    assert_eq!(level.unloaded_in(uuid_of(2)), None);
    assert!(!level.remove_unloaded(uuid_of(2)));
    assert!(level.is_back(uuid_of(2)));
    assert!(!level.is_back(uuid_of(1)));
    let old = level.entities.store.by_uuid(uuid_of(2)).expect("it");
    level.entities.despawn(old);
    let another = soulshale_nbt::snbt::parse_compound(&stand(2, "")).expect("snbt");
    assert!(level.load_entity(another));
    assert!(!level.is_back(uuid_of(2)), "another one with its UUID");
}

/// Hears every removal.
struct WatchAll;
impl GameHooks for WatchAll {
    fn watches_removal(&self, _: u128) -> bool {
        true
    }
}

fn uuid(n: u128) -> u128 {
    n << 96 | n << 64 | n << 32 | n
}

/// A chest minecart with diamonds at `x`, ridden by an armor stand.
fn cart(n: u32, x: i32) -> soulshale_nbt::Compound {
    let id = |n: u32| format!("UUID:[I;{n},{n},{n},{n}]");
    let snbt = format!(
        "{{id:\"minecraft:chest_minecart\",Pos:[{x}.5d,-60.0d,4.5d],{},\
         Items:[{{Slot:3b,id:\"minecraft:diamond\",count:7}}],\
         Passengers:[{{id:\"minecraft:armor_stand\",Pos:[{x}.5d,-60.0d,4.5d],{}}}]}}",
        id(n),
        id(n + 1),
    );
    soulshale_nbt::snbt::parse_compound(&snbt).expect("snbt")
}

/// How often `uuid` is in the level and in the stored entities of `chunks`.
fn copies(level: &Level, uuid: u128, chunks: &[ChunkPos]) -> (usize, usize) {
    let live = level.entities.store.ids();
    let live = live.filter(|&id| {
        level
            .entities
            .store
            .get(id)
            .is_some_and(|e| e.uuid() == uuid)
    });
    // an int array of four
    let bytes = [&[0, 0, 0, 4], &uuid.to_be_bytes()[..]].concat();
    let stored = chunks
        .iter()
        .flat_map(|&c| level.chunks.stored_entities(c).to_vec())
        .map(|r| r.windows(20).filter(|w| *w == bytes).count());
    (live.count(), stored.sum())
}

/// The stored data of the root entity `uuid` of `chunk`.
fn record(level: &Level, chunk: ChunkPos, uuid: u128) -> soulshale_nbt::Compound {
    let stored = level.chunks.stored_entities(chunk);
    let read = |r: &Arc<[u8]>| {
        let budget = &mut soulshale_nbt::Budget::record(r.len());
        match soulshale_nbt::read::read_network(&mut &r[..], budget) {
            Ok(Some(soulshale_nbt::Tag::Compound(nbt))) => nbt,
            other => panic!("not an entity: {other:?}"),
        }
    };
    let mut found = stored.iter().map(read);
    found
        .find(|nbt| nbt.get_uuid("UUID") == Some(uuid))
        .expect("stored")
}

/// A flat level whose carts 1 (ridden by 2) and 3 (ridden by 4) are stored with a hidden chunk.
fn hidden_carts() -> (Level, ChunkPos) {
    let mut level = flat_level();
    level.set_hooks(Arc::new(WatchAll));
    let far = ChunkPos::new(40, 0);
    let ticket = level.chunks.add_ticket(far, 32);
    for _ in 0..4 {
        tick(&mut level);
    }
    assert!(level.load_entity(cart(1, 640)) && level.load_entity(cart(3, 642)));
    level.chunks.remove_ticket(ticket);
    tick(&mut level);
    level.chunks.hold_unload(far, 1000);
    assert_eq!(copies(&level, uuid(1), &[far]), (0, 1));
    (level, far)
}

/// What a plugin changes in an entity whose chunk is not loaded is stored with it, also when a
/// save comes in the middle, the chunk loads meanwhile or nobody ends the change: the entity,
/// its passenger and its items are there exactly once all the time (#2621).
#[test]
fn a_change_of_an_unloaded_entity_is_stored_once() {
    let (mut level, far) = hidden_carts();
    let once = |level: &Level, expected: (usize, usize), what: &str| {
        for n in [1, 2] {
            assert_eq!(copies(level, uuid(n), &[far]), expected, "{n} {what}");
        }
        assert_eq!(copies(level, uuid(3), &[far]), (0, 1), "3 {what}");
    };
    assert!(!level.open_unloaded(uuid(9)), "there is no such entity");
    level.close_unloaded(uuid(9));

    assert!(level.open_unloaded(uuid(1)));
    assert!(!level.open_unloaded(uuid(2)), "it is open with its vehicle");
    once(&level, (1, 0), "during the change");
    let id = level.entities.store.by_uuid(uuid(1)).expect("open");
    let up = Vec3::new(640.5, -50.0, 4.5);
    level.entities.store.get_mut(id).expect("open").set_pos(up);
    level.close_unloaded(uuid(1));
    once(&level, (0, 1), "after the change");
    let nbt =
        soulshale_nbt::snbt::to_string(&soulshale_nbt::Tag::Compound(record(&level, far, uuid(1))));
    assert!(nbt.contains("-50.0d") && nbt.contains("diamond"), "{nbt}");
    assert_eq!(level.unloaded_in(uuid(2)), Some(far), "still the same one");

    // A save in the middle stores it; ending the change then stores nothing again.
    assert!(level.open_unloaded(uuid(2)));
    level.save(false);
    once(&level, (0, 1), "saved in the middle");
    level.close_unloaded(uuid(2));
    once(&level, (0, 1), "ended after the save");

    // A change nobody ends ends with the next tick.
    assert!(level.open_unloaded(uuid(1)));
    level.close_all_unloaded();
    once(&level, (0, 1), "ended by the tick");

    // The chunk loads in the middle: the entities stay in the level, as the same ones.
    assert!(level.open_unloaded(uuid(1)));
    let simulation = level.chunks.player_simulation_level();
    level.chunks.add_ticket(far, 31);
    level.chunks.add_simulation_ticket(far, simulation);
    for _ in 0..8 {
        tick(&mut level);
    }
    level.close_unloaded(uuid(1));
    for n in [1, 2, 3, 4] {
        assert_eq!(copies(&level, uuid(n), &[]).0, 1, "{n} loaded");
        assert!(level.is_back(uuid(n)), "{n} is the same one");
    }
}

/// An entity a plugin moves or removes while its chunk is not loaded is in one place or none.
#[test]
fn an_unloaded_entity_moves_and_goes_once() {
    let (mut level, far) = hidden_carts();
    let (near, other) = (ChunkPos::new(0, 0), ChunkPos::new(41, 0));
    let all = [near, far, other];
    let ticket = level.chunks.add_ticket(other, 33);
    tick(&mut level);
    level.chunks.remove_ticket(ticket);
    tick(&mut level);
    level.chunks.hold_unload(other, 1000);
    let to = |level: &mut Level, n: u128, x: f64| {
        assert!(level.open_unloaded(uuid(n)));
        for n in [n, n + 1] {
            let id = level.entities.store.by_uuid(uuid(n)).expect("open");
            let mut e = level.entities.store.get_mut(id).expect("open");
            e.set_pos(Vec3::new(x, -60.0, 4.5));
        }
        level.close_unloaded(uuid(n));
    };
    // into another chunk that is not loaded
    to(&mut level, 1, 660.5);
    assert_eq!(copies(&level, uuid(1), &all), (0, 1));
    assert_eq!(level.chunks.stored_entities(other).len(), 1);
    // into a loaded one: it is in the level from then on
    level.chunks.add_ticket(near, 31);
    for _ in 0..4 {
        tick(&mut level);
    }
    to(&mut level, 3, 4.5);
    for n in [3, 4] {
        assert_eq!(copies(&level, uuid(n), &all), (1, 0));
        assert!(level.is_back(uuid(n)));
    }

    // One such entity gets on another: both are stored once and stay the same ones.
    let (mut level, far) = hidden_carts();
    assert!(level.open_unloaded(uuid(4)) && level.open_unloaded(uuid(1)));
    let id = |level: &Level, n| level.entities.store.by_uuid(uuid(n)).expect("open");
    let (rider, cart) = (id(&level, 4), id(&level, 1));
    level.entities.remove_passenger(rider);
    level.entities.add_passenger(rider, cart, true);
    level.close_unloaded(uuid(1));
    level.close_unloaded(uuid(4));
    for n in [1, 2, 3, 4] {
        assert_eq!(copies(&level, uuid(n), &[far]), (0, 1), "{n}");
        assert!(level.unloaded_in(uuid(n)).is_some(), "{n}");
    }

    // Removed during the change; its passenger stays, once.
    let (mut level, far) = hidden_carts();
    assert!(level.open_unloaded(uuid(1)));
    let id = level.entities.store.by_uuid(uuid(1)).expect("open");
    level.entities.despawn(id);
    level.close_unloaded(uuid(1));
    assert_eq!(copies(&level, uuid(1), &[far]), (0, 0));
    assert_eq!(copies(&level, uuid(2), &[far]), (0, 1));
    assert!(!level.still_unloaded(uuid(1)) && level.still_unloaded(uuid(2)));
}

/// The chunk of an entity a plugin made and holds stays loaded for 10 seconds after the last
/// player left it and then in memory near a loaded one; its unload and load are told once
/// (#2608, #2621).
#[test]
fn a_held_chunk_lingers_and_tells_its_unload_and_load() {
    use crate::hooks::{Event, EventKind, GameHooks, LentLevel};
    use std::sync::Mutex;

    #[derive(Default)]
    struct Told(Mutex<Vec<EventKind>>);
    impl GameHooks for Told {
        fn wants(&self, kind: EventKind) -> bool {
            matches!(kind, EventKind::ChunkLoad | EventKind::ChunkUnload)
        }
        fn watches_removal(&self, _: u128) -> bool {
            true
        }
        fn event_level(&self, _: &mut LentLevel<'_>, event: &mut Event) {
            if event.pos == BlockPos::new(40, 0, 0) {
                self.0.lock().expect("told").push(event.kind);
            }
        }
    }

    let mut level = flat_level();
    let told = std::sync::Arc::new(Told::default());
    let far = ChunkPos::new(40, 0);
    level.set_hooks(told.clone());
    // Far enough that `far` is not loaded with it, near enough that it stays in memory.
    level.chunks.add_ticket(ChunkPos::new(48, 0), 33);
    let visit = |level: &mut Level| {
        let ticket = level.chunks.add_ticket(far, 31);
        for _ in 0..8 {
            tick(level);
        }
        level.chunks.remove_ticket(ticket);
    };
    let ticket = level.chunks.add_player_ticket(far);
    for _ in 0..8 {
        tick(&mut level);
    }
    let stand = "{id:\"minecraft:armor_stand\",Pos:[640.5d,-60.0d,4.5d],UUID:[I;1,1,1,1]}";
    assert!(level.load_entity(soulshale_nbt::snbt::parse_compound(stand).expect("snbt")));
    let uuid = 1 << 96 | 1 << 64 | 1 << 32 | 1;
    let id = level.entities.store.by_uuid(uuid).expect("stand");
    let reason = crate::hooks::codes::spawn_reason::PLUGIN;
    level.entities.record_spawn(id, reason);
    level.chunks.remove_ticket(ticket);
    let kinds = || std::mem::take(&mut *told.0.lock().expect("told"));
    for _ in 0..195 {
        tick(&mut level);
    }
    assert_eq!(kinds(), [EventKind::ChunkLoad], "it is still loaded");
    assert_eq!(level.entities.store.by_uuid(uuid), Some(id), "and valid");
    for _ in 0..10 {
        tick(&mut level);
    }
    assert_eq!(kinds(), [EventKind::ChunkUnload]);
    assert!(level.unloaded_in(uuid).is_some(), "still in memory");
    visit(&mut level);
    assert_eq!(kinds(), [EventKind::ChunkLoad]);
    assert!(level.is_back(uuid), "the same entity");
    tick(&mut level);
    let hidden = level.unloaded_in(uuid).is_some();
    assert!(hidden, "it lingers for players, not for plugins' tickets");
    for _ in 0..260 {
        tick(&mut level);
    }
    assert_eq!(kinds(), [EventKind::ChunkUnload]);
    assert!(level.unloaded_in(uuid).is_some(), "still in memory");
}

/// Hears which entities arrive.
#[derive(Default)]
struct Arrivals(std::sync::Mutex<Vec<u128>>);
impl GameHooks for Arrivals {
    fn wants(&self, kind: EventKind) -> bool {
        kind == EventKind::EntityWorldChange
    }

    fn watches_removal(&self, _: u128) -> bool {
        true
    }

    fn event(&self, _: HookWorld<'_>, event: &mut Event) {
        if event.flags >> 24 == action::ADD_TO_WORLD {
            self.0.lock().unwrap().push(event.entity);
        }
    }
}

/// A plugin changes an entity while a player arrives next to it: the chunk is visible, its
/// entities still come. The change stays, and the entity arrives once, with its event.
#[test]
fn an_entity_changed_before_its_chunk_brings_it_back_arrives_once() {
    let (mut level, far) = hidden_carts();
    let heard = Arc::new(Arrivals::default());
    level.set_hooks(Arc::<Arrivals>::clone(&heard));
    let simulation = level.chunks.player_simulation_level();
    level.chunks.add_ticket(far, 31);
    level.chunks.add_simulation_ticket(far, simulation);
    for _ in 0..8 {
        level.tick_chunk_runtime();
    }
    assert_ne!(level.chunks.visibility(far), Visibility::Hidden);
    assert_eq!(level.unloaded_in(uuid(1)), Some(far), "still to come");

    assert!(level.open_unloaded(uuid(1)));
    let id = level.entities.store.by_uuid(uuid(1)).expect("open");
    let up = Vec3::new(640.5, -50.0, 4.5);
    level.entities.store.get_mut(id).expect("open").set_pos(up);
    level.close_unloaded(uuid(1));
    assert_eq!(copies(&level, uuid(1), &[far]), (0, 1));
    assert!(heard.0.lock().unwrap().is_empty());

    level.tick_entity_manager();
    for n in [1, 2, 3, 4] {
        assert_eq!(copies(&level, uuid(n), &[]).0, 1, "{n} loaded");
        assert!(level.is_back(uuid(n)), "{n} is the same one");
    }
    let id = level.entities.store.by_uuid(uuid(1)).expect("loaded");
    assert_eq!(level.entities.store.get(id).expect("loaded").pos(), up);
    let mut arrived = std::mem::take(&mut *heard.0.lock().unwrap());
    arrived.sort_unstable();
    assert_eq!(arrived, [1, 2, 3, 4].map(uuid));
}
