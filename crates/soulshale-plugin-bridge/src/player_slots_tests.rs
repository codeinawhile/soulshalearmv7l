//! No item is copied or lost through a player's slots, whatever a plugin calls them and wherever an
//! event has them.

use std::sync::Arc;

use soulshale_abi::inventories::{Holder, holder};
use soulshale_abi::{BlockPos, ItemStack as Handle, Uuid, WorldHandle, item_stack, status};
use soulshale_base::Vec3;
use soulshale_data::item::ids::{COAL, DIAMOND, EMERALD};
use soulshale_game::hooks::{DamageWorld, HookWorld};
use soulshale_game::item::ItemStack;
use soulshale_game::level::Level;
use soulshale_game::menu::{self, MenuSlots};
use soulshale_game::player::PlayerData;
use soulshale_plugin_host::api::{InventoriesRead, InventoriesWrite, Owned};
use soulshale_protocol::text::Component;
use soulshale_world::entity::{EntityId, Rotation};

use super::SLOTS;
use crate::LevelView;
use crate::items::Stacks;

const VIEWER: Uuid = Uuid::from_u128(1);
const OWNER: Uuid = Uuid::from_u128(2);
/// The slots of the ender chest start here.
const ENDER: u32 = 46;

fn holder_of(kind: u32, entity: Uuid) -> Holder {
    Holder {
        size: soulshale_abi::size_of::<Holder>(),
        kind,
        entity,
        pos: BlockPos { x: 0, y: 0, z: 0 },
        world: WorldHandle {
            index: 0,
            generation: 0,
        },
        container: 0,
    }
}

fn level_with_players() -> (Level, [EntityId; 2]) {
    let mut level = crate::test_level::flat_level();
    let ids = Arc::clone(level.network_ids_arc());
    let players = [VIEWER, OWNER].map(|uuid| {
        let data = PlayerData::placeholder();
        (level.entities).spawn_player(&ids, uuid.to_u128(), Vec3::ZERO, Rotation::default(), data)
    });
    (level, players)
}

fn diamonds(count: i32) -> ItemStack {
    ItemStack::new(DIAMOND.0, count)
}

fn read(view: &LevelView<'_>, stacks: &Stacks, h: &Holder, slot: u32) -> ItemStack {
    let mut out = [item_stack::EMPTY];
    view.slots(h, slot, &mut out).expect("slots");
    stacks.get(out[0]).expect("stack")
}

/// The acting player, whose inventory its event lends: each slot is the one its names and stamps
/// tell, and a write to the crafting grid leaves no result of what lay there before.
#[test]
fn all_slots_of_a_lent_player() {
    let stacks = Stacks::default();
    let mut inventory = soulshale_game::inventory::PlayerInventory::default();
    inventory.craft_result = ItemStack::new(EMERALD.0, 1);
    let all = holder_of(holder::PLAYER, VIEWER);
    let mut view = LevelView::new(HookWorld::NONE, 0, 0, &stacks);
    view.lent = Some((VIEWER.to_u128(), &mut inventory));
    let handles: Vec<Handle> = (1..=73)
        .map(|n| stacks.insert(diamonds(n)).expect("handle"))
        .collect();
    assert_eq!(view.holder_size(&all), Ok(73));
    view.set_slots(&all, 0, &handles).expect("write all");
    assert!(view.set_slots(&all, 1, &handles).is_err());
    for (name, slot) in [
        ("container.9", 9),
        ("hotbar.8", 8),
        ("inventory.0", 9),
        ("armor.feet", 36),
        ("armor.head", 39),
        ("weapon.offhand", 40),
        ("player.cursor", 41),
        ("player.crafting.3", 45),
        ("enderchest.0", 46),
        ("enderchest.26", 72),
    ] {
        let named = InventoriesRead::slot(&view, VIEWER, name).expect("slot");
        let numbered = read(&view, &stacks, &all, slot);
        assert_eq!(stacks.get(named).expect("stack"), numbered, "{name}");
        assert_eq!(numbered.count, i32::try_from(slot).expect("small") + 1);
    }
    let mut stamps = [0; SLOTS];
    view.player_stamps(VIEWER, &mut stamps).expect("stamps");
    let distinct: std::collections::HashSet<u64> = stamps.into_iter().collect();
    assert_eq!(distinct.len(), SLOTS);
    assert_eq!(view.open_menu_type(VIEWER), Ok(String::new()));
    assert!(inventory.craft_result.is_empty());
}

/// A player whose inventory no event lends: its cursor and grid wait for its owner, and a write
/// that has one of them changes nothing at all before.
#[test]
fn a_write_the_view_cannot_make_changes_nothing() {
    let (mut level, _) = level_with_players();
    let stacks = Stacks::default();
    let handles = vec![stacks.insert(diamonds(1)).expect("handle"); SLOTS];
    let all = holder_of(holder::PLAYER, OWNER);
    let mut view = LevelView::new(HookWorld::NONE, 0, 0, &stacks);
    view.damage = Some(DamageWorld::Level(&mut level));
    let refused = view.set_slots(&all, 0, &handles).map_err(|e| e.code);
    assert_eq!(refused, Err(status::WRONG_OWNER));
    let mut out = [item_stack::EMPTY; SLOTS];
    view.slots(&all, 0, &mut out).expect("slots");
    assert_eq!(out, [item_stack::EMPTY; SLOTS]);
    view.set_slots(&all, ENDER, &handles[..27])
        .expect("ender chest");
    assert_eq!(read(&view, &stacks, &all, 72), diamonds(1));
    let gone = holder_of(holder::PLAYER, Uuid::from_u128(9));
    assert_eq!(
        view.holder_size(&gone).map_err(|e| e.code),
        Err(status::NOT_FOUND)
    );
    assert_eq!(
        view.open_menu_type(gone.entity).map_err(|e| e.code),
        Err(status::NOT_FOUND)
    );
}

/// The handler of a click in a menu over another player's slots takes the clicked item away: the
/// click finds the slot empty, by whatever holder the handler wrote.
#[test]
fn a_write_to_slots_another_players_menu_shows_applies_at_once() {
    for (ender, kind, first) in [
        (true, holder::PLAYER, ENDER),
        (false, holder::PLAYER, 0),
        (false, holder::ENTITY, 0),
    ] {
        let (mut level, [viewer, owner]) = level_with_players();
        let stacks = Stacks::default();
        let data = level.entities.player_mut(owner).expect("owner");
        let own = &mut data.inventory;
        (own.items[3], own.ender_chest[3]) = (diamonds(5), diamonds(5));
        let title = Component::text("other");
        menu::open_player_storage(&mut level, viewer, owner, ender, title).expect("open");
        let mut taken = level.entities.take_player(viewer).expect("viewer");
        let inventory = &mut taken.data.inventory;
        menu::with_view(inventory, &mut level, Vec3::ZERO, None, None, |menu| {
            menu.state().carried = ItemStack::new(COAL.0, 1);
            {
                let mut view = LevelView::new(HookWorld::NONE, 0, 0, &stacks);
                view.lent = Some((VIEWER.to_u128(), &mut *menu));
                let theirs = holder_of(kind, OWNER);
                assert_eq!(read(&view, &stacks, &theirs, first + 3), diamonds(5));
                view.set_slots(&theirs, first + 3, &[item_stack::EMPTY])
                    .expect("clear");
                let mine = holder_of(holder::PLAYER, VIEWER);
                assert_eq!(read(&view, &stacks, &mine, 41).item, COAL.0);
                let moved = stacks.insert(diamonds(5)).expect("handle");
                view.set_slots(&mine, 41, &[moved]).expect("cursor");
                // The owner's cursor is its own action's.
                let theirs = holder_of(holder::PLAYER, OWNER);
                let refused = view.set_slots(&theirs, 40, &[moved, moved]);
                assert_eq!(refused.map_err(|e| e.code), Err(status::WRONG_OWNER));
                assert!(read(&view, &stacks, &theirs, 40).is_empty());
                let shown = if ender { "9x3" } else { "9x4" };
                let shown = format!("minecraft:generic_{shown}");
                assert_eq!(view.open_menu_type(VIEWER), Ok(shown));
                assert_eq!(view.open_menu_type(OWNER), Ok(String::new()));
                // The menu's slots and the owner's are one.
                let place = first + 3 + if ender { 200 - ENDER } else { 0 };
                assert_eq!(view.menu_place(VIEWER, 3), Some((OWNER.to_u128(), place)));
            }
            assert!(menu.item(3).is_empty());
            assert_eq!(menu.state().carried, diamonds(5));
        });
        level.entities.return_player(taken);
    }
}

/// Its own open ender chest shows the slots the holder writes.
#[test]
fn an_own_open_ender_chest_shows_the_write() {
    let (mut level, [viewer, _]) = level_with_players();
    let stacks = Stacks::default();
    let title = Component::text("own");
    menu::open_player_storage(&mut level, viewer, viewer, true, title).expect("open");
    let all = holder_of(holder::PLAYER, VIEWER);
    let mut view = LevelView::new(HookWorld::NONE, 0, 0, &stacks);
    view.damage = Some(DamageWorld::Level(&mut level));
    let new = stacks.insert(diamonds(5)).expect("handle");
    view.set_slots(&all, ENDER + 3, &[new]).expect("write");
    let shown = view.menu_slot(VIEWER, 3).expect("menu slot");
    assert_eq!(stacks.get(shown).expect("stack"), diamonds(5));
    assert_eq!(view.menu_place(VIEWER, 3), Some((VIEWER.to_u128(), 203)));
}

/// Another menu open: the cursor is that menu's.
#[test]
fn the_cursor_is_the_open_menus() {
    let (mut level, [viewer, _]) = level_with_players();
    let stacks = Stacks::default();
    let title = Component::text("other");
    menu::open_plugin(&mut level, viewer, menu::MenuKind::Hopper, title, vec![]).expect("open");
    menu::set_cursor(&mut level, viewer, diamonds(5)).expect("cursor");
    let view = LevelView::new(HookWorld::of(&level), 0, 0, &stacks);
    let all = holder_of(holder::PLAYER, VIEWER);
    assert_eq!(read(&view, &stacks, &all, 41), diamonds(5));
    let hopper = view.open_menu_type(VIEWER);
    assert_eq!(hopper.as_deref(), Ok("minecraft:hopper"));
    assert_eq!(view.menu_place(VIEWER, 0), None);
    assert_eq!(view.menu_place(VIEWER, 5), Some((VIEWER.to_u128(), 9)));
}

/// A player between two worlds: its landing lends the inventory, which the entities here lack.
#[test]
fn a_player_between_worlds_is_read_and_not_written() {
    let (level, _) = level_with_players();
    let stacks = Stacks::default();
    let away = Uuid::from_u128(9);
    let mut inventory = soulshale_game::inventory::PlayerInventory::default();
    inventory.ender_chest[3] = diamonds(5);
    *inventory.carried_mut() = diamonds(6);
    let mut world = HookWorld::of(&level);
    world.player = Some((away.to_u128(), &inventory));
    let mut view = LevelView::new(world, 0, 0, &stacks);
    let all = holder_of(holder::PLAYER, away);
    assert_eq!(read(&view, &stacks, &all, 41), diamonds(6));
    assert_eq!(read(&view, &stacks, &all, ENDER + 3), diamonds(5));
    let refused = view.set_slots(&all, ENDER + 3, &[item_stack::EMPTY]);
    assert_eq!(refused.map_err(|e| e.code), Err(status::WRONG_OWNER));
}
