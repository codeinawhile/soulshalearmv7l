//! Stacks with a `dispense_behavior` component of their own.

use std::sync::{Arc, Mutex};

use serde_json::json;
use soulshale_block::{PosExt, StateExt};
use soulshale_data::block::ids;
use soulshale_data::item::ids as items;
use soulshale_gamedata::GameData;
use soulshale_gamedata::dispense::DispenseBehaviors;
use soulshale_protocol::components::ids::DISPENSE_BEHAVIOR;

use super::super::tests::{TARGET, contents, events, fire, items_on_ground, level_with, stack};
use crate::hooks::{Event, EventKind, GameHooks, HookWorld, LentLevel};
use crate::item::ItemStack;
use crate::level::Level;

fn with(mut stack: ItemStack, behavior: &serde_json::Value) -> ItemStack {
    let mut wire = Vec::new();
    let tag = soulshale_nbt::json::to_nbt(behavior);
    soulshale_nbt::write::write_network(&tag, &mut wire).unwrap();
    stack.set_component(DISPENSE_BEHAVIOR, wire.into());
    stack
}

/// Handles `BLOCK_DISPENSE` with the function and keeps the items it saw.
struct On(fn(&mut Event), Mutex<Vec<ItemStack>>);

impl GameHooks for On {
    fn wants(&self, kind: EventKind) -> bool {
        kind == EventKind::BlockDispense
    }

    fn event(&self, _: HookWorld<'_>, event: &mut Event) {
        self.1.lock().unwrap().extend_from_slice(&event.item);
        (self.0)(event);
    }

    fn event_level(&self, lent: &mut LentLevel<'_>, event: &mut Event) {
        self.event(HookWorld::of(lent.level), event);
    }
}

fn listen(level: &mut Level, handle: fn(&mut Event)) -> Arc<On> {
    let on = Arc::new(On(handle, Mutex::default()));
    level.set_hooks(on.clone());
    on
}

#[test]
fn a_removed_component_and_steps_that_fail_keep_the_item() {
    let mut removed = stack(items::ARROW, 2);
    removed.remove_component(DISPENSE_BEHAVIOR);
    let boat = json!([{"type": "minecraft:place_boat"}, {"type": "place_minecart"}]);
    for item in [
        removed,
        with(stack(items::STONE, 2), &boat),
        with(stack(items::STONE, 2), &json!("mypack:unknown")),
    ] {
        let mut level = level_with(std::slice::from_ref(&item));
        let on = listen(&mut level, |_| {});
        fire(&mut level);
        assert_eq!(contents(&level), [item]);
        assert_eq!(items_on_ground(&level), 0);
        assert_eq!(events(&mut level), [1001, 2000]);
        assert!(on.1.lock().unwrap().is_empty(), "nothing is dispensed");
    }
}

#[test]
fn the_steps_go_on_until_one_acts() {
    // An arrow that drops, a block that is placed and, where it cannot, dropped.
    let mut level = level_with(&[with(
        stack(items::ARROW, 2),
        &json!([{"type": "drop_item"}]),
    )]);
    fire(&mut level);
    assert_eq!((contents(&level)[0].count, items_on_ground(&level)), (1, 1));

    let place = json!([{"type": "place_block"}, {"type": "drop_item"}]);
    let mut level = level_with(&[with(stack(items::OAK_DOOR, 3), &place)]);
    fire(&mut level);
    assert!(level.block(TARGET).is(ids::OAK_DOOR) && level.block(TARGET.above()).is(ids::OAK_DOOR));
    assert_eq!((contents(&level)[0].count, items_on_ground(&level)), (2, 0));
    fire(&mut level);
    assert_eq!((contents(&level)[0].count, items_on_ground(&level)), (1, 1));
    assert_eq!(events(&mut level), [2000, 1000, 2000, 1000]);
}

#[test]
fn a_named_entry_comes_from_the_data_packs() {
    let entry = json!([{"type": "minecraft:spawn_tnt"}]);
    let dispense_behaviors = DispenseBehaviors::parse([("mypack:tnt", entry)]);
    let item = with(stack(items::STONE, 2), &json!("mypack:tnt"));
    let mut level = level_with(&[item]);
    level.set_game_data(Some(Arc::new(GameData {
        dispense_behaviors,
        ..GameData::default()
    })));
    fire(&mut level);
    assert_eq!(level.entities.all_tnts().count(), 1);
    assert_eq!(contents(&level)[0].count, 1);
}

/// The event carries the item with its component before anything happens; whatever a handler does,
/// the items are neither doubled nor lost.
#[test]
fn a_handler_sees_the_component_and_doubles_nothing() {
    let place = json!([{"type": "place_block"}, {"type": "drop_item"}]);
    let nothing: fn(&mut Event) = |_| {};
    let cancel: fn(&mut Event) = |e| e.cancelled = true;
    let replace: fn(&mut Event) = |e| {
        if e.item[0].item == items::STONE.0 {
            e.item_out = Some(vec![stack(items::DIRT, 1)]);
        }
    };
    for (handle, left, placed, dropped) in [
        (nothing, 2, true, 0),
        (cancel, 3, false, 0),
        (replace, 3, false, 1),
    ] {
        let mut level = level_with(&[with(stack(items::STONE, 3), &place)]);
        let on = listen(&mut level, handle);
        fire(&mut level);
        let seen = on.1.lock().unwrap().clone();
        assert!(seen[0].same_item_same_components(&with(stack(items::STONE, 1), &place)));
        assert_eq!(contents(&level)[0].count, left);
        assert_eq!(level.block(TARGET).is(ids::STONE), placed);
        assert_eq!(items_on_ground(&level), dropped);
    }
}
