//! The synched entity data of every summonable entity type against Vanilla's layout
//! (`entity_data.json` of the extracted data): every item the server sends must have an index the
//! type defines, with that index's serializer. The client drops the connection on any
//! mismatch (`SynchedEntityData.assignValue`), so a wrong index kicks every player that
//! comes near such an entity.

#![allow(
    clippy::unwrap_used,
    reason = "tests may unwrap, index and do unchecked arithmetic on the values they build"
)]

use std::collections::{BTreeMap, BTreeSet};

use soulshale_protocol::codec::Reader;
use soulshale_test::entity_data::{skip_value, vanilla_layouts};
use soulshale_test::game_world::GameWorld;
use soulshale_test::scenario::Scenario;
use soulshale_test::world::ScenarioWorld;

/// The problems of one entity's data against its type's layout.
fn check(
    kind: &str,
    data: &[u8],
    layout: &BTreeMap<u8, String>,
    serializers: &[String],
) -> Vec<String> {
    let mut problems = Vec::new();
    let mut seen = BTreeSet::new();
    let mut r = Reader::new(data);
    loop {
        let Ok(index) = r.u8() else {
            problems.push(format!("{kind}: no 0xFF terminator"));
            break;
        };
        if index == 0xFF {
            if !r.rest().is_empty() {
                problems.push(format!("{kind}: bytes after the terminator"));
            }
            break;
        }
        let Some(name) = r
            .varint()
            .ok()
            .and_then(|s| usize::try_from(s).ok())
            .and_then(|s| serializers.get(s))
        else {
            problems.push(format!("{kind}: item {index} has an unknown serializer"));
            break;
        };
        match layout.get(&index) {
            None => problems.push(format!(
                "{kind}: item {index} ({name}) is not defined (Vanilla: {layout:?})"
            )),
            Some(expected) if expected != name => problems.push(format!(
                "{kind}: item {index} is {name}, Vanilla {expected} (Vanilla: {layout:?})"
            )),
            Some(_) => {}
        }
        if !seen.insert(index) {
            problems.push(format!("{kind}: item {index} sent twice"));
        }
        if let Err(e) = skip_value(&mut r, name) {
            problems.push(format!("{kind}: item {index} ({name}): {e}"));
            break;
        }
    }
    problems
}

#[test]
fn every_entity_type_sends_vanilla_entity_data() {
    let (layouts, serializers) = vanilla_layouts();
    let scenario = Scenario::parse(
        "entity_data_layout",
        r#"{"region": [[0, -61, 0], [31, -40, 31]], "ticks": 1,
            "entities": [{"name": "p", "type": "minecraft:player", "pos": [8.5, -60.0, 8.5]}]}"#,
    )
    .unwrap();
    let mut world = GameWorld::new(&scenario.world).unwrap();
    // Players cannot be summoned.
    world.add_player(&scenario.entities[0], 0).unwrap();
    let mut problems = Vec::new();
    let mut checked = BTreeSet::new();
    let mut not_summoned = Vec::new();
    for info in &soulshale_data::entity::ENTITY_TYPES {
        if !info.summonable {
            continue;
        }
        let nbt = match info.name {
            "minecraft:item" => "{Item:{id:\"minecraft:stone\",count:1},NoGravity:1b}",
            "minecraft:falling_block" => "{BlockState:{Name:\"minecraft:sand\"},NoGravity:1b}",
            "minecraft:splash_potion" | "minecraft:lingering_potion" => {
                "{Item:{id:\"minecraft:splash_potion\",count:1},NoGravity:1b}"
            }
            _ => "{NoGravity:1b}",
        };
        let line = format!("summon {} 16 -50 16 {nbt}", info.name);
        if let Err(e) = world.command(&line) {
            not_summoned.push(format!("{}: {e}", info.name));
        }
    }
    let level = world.level();
    let ids: Vec<_> = level.entities.store.ids().collect();
    for id in ids {
        let kind = level.entities.store.get(id).unwrap().kind().name();
        let Some(layout) = layouts.get(kind) else {
            problems.push(format!("{kind}: no Vanilla layout"));
            continue;
        };
        checked.insert(kind);
        let Some(data) = soulshale_game::player::all_entity_data(&level.entities, id) else {
            problems.push(format!("{kind}: no entity data"));
            continue;
        };
        problems.extend(check(kind, &data, layout, &serializers));
    }
    problems.sort();
    problems.dedup();
    assert!(
        problems.is_empty(),
        "{} problems (checked {} types; not summoned: {not_summoned:?}):\n{}",
        problems.len(),
        checked.len(),
        problems.join("\n")
    );
    eprintln!(
        "checked {} entity types; not summoned: {not_summoned:?}",
        checked.len()
    );
}
