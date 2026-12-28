//! Plugin reads in an event that lends the entities apart from their level (an item wears, an
//! entity is hurt): they answer as on the whole level, where the entities are in it.

use std::fmt::Debug;

use soulshale_abi::blocks::block_prop;
use soulshale_abi::inventories::{Holder, SlotContent, holder};
use soulshale_abi::worlds::{RaySpec, poi_occupancy, raytrace_flag};
use soulshale_abi::{BlockPos, Uuid, Vec3, WorldHandle, item_stack};
use soulshale_data::block::ids;
use soulshale_data::item::ids::{DIAMOND, IRON_CHESTPLATE};
use soulshale_data::names;
use soulshale_game::hooks::HookWorld;
use soulshale_game::item::ItemStack;
use soulshale_game::level::Level;
use soulshale_game::menu;
use soulshale_game::player::PlayerData;
use soulshale_nbt::Tag;
use soulshale_plugin_host::api::write_behind::Take;
use soulshale_plugin_host::api::{BlocksRead, InventoriesRead, Owned, Result, WorldsRead};
use soulshale_protocol::text::Component;

use crate::LevelView;
use crate::items::Stacks;

const WORLD: WorldHandle = WorldHandle {
    index: 0,
    generation: 0,
};
/// A player without an open menu, one with a chest minecart's open and one with a plugin
/// merchant's.
const PLAIN: u128 = 1;
const IN_CART: u128 = 2;
const AT_OFFERS: u128 = 3;
const PLAYERS: [u128; 3] = [PLAIN, IN_CART, AT_OFFERS];
const CART: u128 = 8;
const VILLAGER: u128 = 9;
const CAT: u128 = 10;
const CHEST: BlockPos = BlockPos { x: 4, y: -60, z: 4 };
const BELL: BlockPos = BlockPos { x: 8, y: -60, z: 8 };

fn at(pos: BlockPos) -> soulshale_base::BlockPos {
    soulshale_base::BlockPos::new(pos.x, pos.y, pos.z)
}

fn holder_of(kind: u32, entity: u128) -> Holder {
    Holder {
        size: soulshale_abi::size_of::<Holder>(),
        kind,
        entity: Uuid::from_u128(entity),
        pos: BlockPos { x: 0, y: 0, z: 0 },
        world: WORLD,
        container: 0,
    }
}

fn level() -> Level {
    let mut level = crate::test_level::flat_level();
    let ids = std::sync::Arc::clone(level.network_ids_arc());
    let players = PLAYERS.map(|uuid| {
        level.entities.spawn_player(
            &ids,
            uuid,
            soulshale_base::Vec3::new(0.5, -60.0, 0.5),
            soulshale_world::entity::Rotation::default(),
            PlayerData::placeholder(),
        )
    });
    for id in players {
        let inventory = &mut level.entities.player_mut(id).expect("player").inventory;
        *inventory.get_mut(0).expect("slot") = ItemStack::new(DIAMOND.0, 3);
        *inventory.get_mut(38).expect("chest") = ItemStack::new(IRON_CHESTPLATE.0, 1);
        *inventory.carried_mut() = ItemStack::new(DIAMOND.0, 2);
    }
    for (uuid, kind, pos, more) in [
        (
            CART,
            names::entity_type::CHEST_MINECART,
            "1.5d,-60.0d,0.5d",
            r#",Items:[{Slot:4b,id:"minecraft:diamond",count:5}]"#,
        ),
        (
            VILLAGER,
            names::entity_type::VILLAGER,
            "2.5d,-60.0d,0.5d",
            "",
        ),
        (
            CAT,
            names::entity_type::CAT,
            "4.5d,-59.0d,4.5d",
            ",Sitting:1b",
        ),
    ] {
        let data = crate::entities::parse_snbt(&format!(r#"{{id:"{kind}",Pos:[{pos}]{more}}}"#))
            .expect("entity")
            .with("UUID", Tag::uuid(uuid));
        assert!(level.load_entity(data), "{kind}");
    }
    for (pos, block) in [(CHEST, ids::CHEST), (BELL, ids::BELL)] {
        level.set_block(at(pos), block.default_state(), 3);
    }
    level.flush_poi_changes();
    let cart = level.entities.store.by_uuid(CART).expect("cart");
    let title = || Component::text("Test");
    menu::open_entity(&mut level, players[1], cart, false, title()).expect("cart menu");
    menu::open_merchant(
        &mut level,
        players[2],
        title(),
        soulshale_gamedata::trading::MerchantOffers::default(),
    )
    .expect("merchant menu");
    level
}

/// What the reads of `view` answer, by name.
fn reads(view: &LevelView<'_>, stacks: &Stacks) -> Vec<(String, String)> {
    let mut all = Vec::new();
    let mut note = |name: String, answer: &dyn Debug| all.push((name, format!("{answer:?}")));
    let stack = |handle| {
        let stack = stacks.get(handle).expect("stack");
        (stack.item, stack.count)
    };
    let slots = |of: &Holder| -> Result<Vec<(u16, i32)>> {
        let size = usize::try_from(view.holder_size(of)?).expect("size");
        let mut out = vec![item_stack::EMPTY; size];
        view.slots(of, 0, &mut out)?;
        Ok(out.into_iter().map(stack).collect())
    };
    let contents = |of: &Holder| -> Result<Vec<(u32, i32)>> {
        let empty = SlotContent {
            item: 0,
            count: 0,
            stack: item_stack::EMPTY,
        };
        let mut out = vec![empty; usize::try_from(view.holder_size(of)?).expect("size")];
        view.rolled_slot_contents(of, 0, &mut out)?;
        Ok(out.iter().map(|c| (c.item, c.count)).collect())
    };
    let offers = |of: &Holder| {
        let mut n = 0;
        view.offers(of, &mut |_| n += 1).map(|()| n)
    };
    for uuid in [PLAIN, IN_CART, AT_OFFERS, CART, VILLAGER] {
        for kind in [holder::ENTITY, holder::MENU, holder::OWN_MENU] {
            let of = holder_of(kind, uuid);
            note(format!("slots {kind} {uuid}"), &slots(&of));
            note(format!("contents {kind} {uuid}"), &contents(&of));
            note(format!("offers {kind} {uuid}"), &offers(&of));
            let take = Take::Slots(of, 0, 5);
            note(format!("stamp {kind} {uuid}"), &view.stamp(&take));
        }
    }
    for uuid in PLAYERS {
        let player = Uuid::from_u128(uuid);
        for slot in [4, 6] {
            let read = view.menu_slot(player, slot).map(stack);
            note(format!("menu slot {slot} {uuid}"), &read);
        }
        note(
            format!("cursor {uuid}"),
            &view.menu_cursor(player).map(stack),
        );
        note(format!("menu data {uuid}"), &view.menu_data(player, 0));
        note(format!("anvil text {uuid}"), &view.anvil_text(player));
        note(
            format!("anvil {uuid}"),
            &view.anvil(player).map(|a| a.maximum_repair_cost),
        );
        note(
            format!("merchant {uuid}"),
            &view
                .merchant(player)
                .map(|m| (m.entity.to_u128(), m.selected)),
        );
        note(format!("menu offers {uuid}"), &view.menu_offers(player));
        note(
            format!("menu recipe {uuid}"),
            &view.menu_recipe(player).map(drop),
        );
        let progress = view.destroy_progress(WORLD, CHEST, player);
        note(format!("destroy progress {uuid}"), &progress);
    }
    let blocked = BlocksRead::prop(view, WORLD, CHEST, block_prop::CHEST_BLOCKED);
    note("chest blocked".to_owned(), &blocked.map(|v| v.i));
    let ray = RaySpec {
        size: soulshale_abi::size_of::<RaySpec>(),
        from: Vec3 {
            x: 1.5,
            y: -50.0,
            z: 0.5,
        },
        to: Vec3 {
            x: 1.5,
            y: -60.0,
            z: 0.5,
        },
        flags: raytrace_flag::ENTITIES,
        ignore: Uuid::NIL,
    };
    let hit = view.raytrace(WORLD, &ray).map(|h| h.entity.to_u128());
    note("raytrace".to_owned(), &hit);
    let mut points = Vec::new();
    let poi = view
        .poi(WORLD, BELL, 4, poi_occupancy::ANY, &mut |p| {
            points.push(p.pos.x);
        })
        .map(|()| points);
    note("poi".to_owned(), &poi);
    all
}

/// Every read that needs entities answers in a split event as on the whole level: a player's
/// inventory, menu and cursor, a container entity, a merchant, what a queued write takes, a cat
/// on a chest, a ray, points of interest.
#[test]
fn split_events_read_as_the_whole_level() {
    let mut level = level();
    let stacks = Stacks::default();
    let whole = reads(
        &LevelView::new(HookWorld::of(&level), 0, 0, &stacks),
        &stacks,
    );
    let entities = level.lend_entities();
    let world = HookWorld::split(&level, &entities);
    let split = reads(&LevelView::new(world, 0, 0, &stacks), &stacks);
    level.return_entities(entities);
    for (whole, split) in whole.iter().zip(&split) {
        assert_eq!(whole, split);
    }
    // The reads found what is there, not the same error twice.
    let answer = |name: &str| {
        let found = split.iter().find(|(n, _)| n == name);
        found.map(|(_, answer)| answer.as_str()).expect(name)
    };
    let diamond = |n: i32| format!("({}, {n})", DIAMOND.0);
    let entity = holder::ENTITY;
    for (name, part) in [
        (format!("slots {entity} {PLAIN}"), diamond(3)),
        (format!("contents {entity} {PLAIN}"), diamond(3)),
        (format!("slots {} {PLAIN}", holder::MENU), diamond(3)),
        (format!("slots {} {IN_CART}", holder::MENU), diamond(5)),
        (
            format!("slots {} {IN_CART}", holder::OWN_MENU),
            format!("({}, 1)", IRON_CHESTPLATE.0),
        ),
        (format!("slots {entity} {CART}"), diamond(5)),
        (format!("stamp {entity} {PLAIN}"), "Some(".to_owned()),
        (format!("offers {entity} {VILLAGER}"), "Ok(".to_owned()),
        (format!("menu slot 4 {IN_CART}"), diamond(5)),
        (
            format!("menu slot 6 {PLAIN}"),
            format!("({}, 1)", IRON_CHESTPLATE.0),
        ),
        (format!("cursor {PLAIN}"), diamond(2)),
        (format!("merchant {AT_OFFERS}"), "Ok(".to_owned()),
        (format!("menu offers {AT_OFFERS}"), "Ok(".to_owned()),
        ("raytrace".to_owned(), format!("Ok({CART})")),
        ("poi".to_owned(), format!("Ok([{}])", BELL.x)),
        ("chest blocked".to_owned(), "Ok(1)".to_owned()),
    ] {
        let answer = answer(&name);
        assert!(answer.contains(&part), "{name}: {answer}");
    }
}

/// What the reads of the player `PLAIN` in `view` answer that only its data has.
fn player_reads(view: &LevelView<'_>, stacks: &Stacks) -> Vec<(String, String)> {
    use soulshale_abi::entities::prop;
    use soulshale_plugin_host::api::{AdvancementsRead, EntitiesRead, PlayersRead};

    let player = Uuid::from_u128(PLAIN);
    let ends = PLAIN.to_string();
    let mut all = reads(view, stacks);
    // A stamp that is not known is `None`, for which the host refuses what needs one.
    all.retain(|(name, _)| name.ends_with(&format!(" {ends}")) && !name.starts_with("stamp "));
    let mut note =
        |name: &str, answer: &dyn Debug| all.push((name.to_owned(), format!("{answer:?}")));
    for p in [
        prop::HEALTH,
        prop::MAX_HEALTH,
        prop::ABSORPTION,
        prop::PLAYER_FOOD,
        prop::PLAYER_XP_LEVEL,
        prop::PLAYER_GAME_MODE,
        prop::PLAYER_FLYING,
    ] {
        note(
            &format!("prop {p}"),
            &EntitiesRead::get(view, player, p).map(|v| v.f),
        );
    }
    let mut effects = 0;
    let read = view.effects(player, &mut |_| effects += 1);
    note("effects", &read.map(|()| effects));
    let mut criteria = 0;
    let read = view.progress(player, "minecraft:a", &mut |_| criteria += 1);
    note("progress", &read.map(|()| criteria));
    note("statistic", &view.statistic(player, "minecraft:jump"));
    note("records", &view.records(player).map(|r| r.len()));
    all
}

/// While its own action has a player's data, no read of it answers something else than the data: the
/// host makes another thread's read again when the action is over only when it fails.
#[test]
fn a_player_whose_action_runs_is_not_read_as_empty() {
    let mut level = level();
    let stacks = Stacks::default();
    let id = level.entities.player_by_uuid(PLAIN).expect("player");
    let player = level.entities.player_mut(id).expect("player");
    player.survival.health = 7.0;
    player.survival.xp.level = 9;
    player.survival.food.food_level = 3;
    let whole = player_reads(
        &LevelView::new(HookWorld::of(&level), 0, 0, &stacks),
        &stacks,
    );
    let taken = level.entities.take_player(id).expect("data");
    let acting = player_reads(
        &LevelView::new(HookWorld::of(&level), 0, 0, &stacks),
        &stacks,
    );
    level.entities.return_player(taken);
    let wrong: Vec<_> = whole
        .iter()
        .zip(&acting)
        .filter(|(whole, acting)| whole != acting && !acting.1.starts_with("Err"))
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(
        whole.iter().any(|(_, answer)| answer == "Ok(9.0)"),
        "{whole:?}"
    );
}

/// The entities alone, without a level: a player's inventory, its own menu and its cursor are
/// readable, as they need no block.
#[test]
fn an_inventory_reads_without_the_level() {
    let level = level();
    let stacks = Stacks::default();
    let view = LevelView::new(HookWorld::split(None, &level.entities), 0, 0, &stacks);
    let player = Uuid::from_u128(PLAIN);
    for kind in [holder::ENTITY, holder::MENU, holder::OWN_MENU] {
        let of = holder_of(kind, PLAIN);
        view.slots(&of, 0, &mut [item_stack::EMPTY; 41])
            .expect("slots");
    }
    view.menu_slot(player, 6).expect("menu slot");
    view.menu_cursor(player).expect("cursor");
}

/// `give_outcome` tells what does not fit and whether an advancement's criterion is met, and
/// changes nothing.
#[test]
fn a_give_is_foretold_without_giving() {
    use soulshale_abi::inventories::give_effect;

    let mut level = level();
    let stacks = Stacks::default();
    let diamonds = stacks.insert(ItemStack::new(DIAMOND.0, 64)).expect("stack");
    let outcome = |level: &Level| {
        let view = LevelView::new(HookWorld::of(level), 0, 0, &stacks);
        view.give_outcome(Uuid::from_u128(PLAIN), &[diamonds])
    };
    assert_eq!(outcome(&level).expect("outcome"), 0);
    let id = level.entities.player_by_uuid(PLAIN).expect("player");
    let file = r#"{"criteria":{"x":{"trigger":"minecraft:inventory_changed","conditions":{"items":[{"items":"minecraft:diamond"}]}}}}"#;
    let files = [("minecraft:a".to_owned(), file.to_owned())].into();
    let set = std::sync::Arc::new(soulshale_game::advancements::Advancements::load(&files));
    let index = set.index("minecraft:a").expect("advancement");
    let player = level.entities.player_mut(id).expect("player");
    player.advancements = soulshale_game::advancements::PlayerAdvancements::load(set, None);
    assert_eq!(outcome(&level).expect("outcome"), give_effect::ADVANCES);
    let player = level.entities.player_mut(id).expect("player");
    assert!(player.advancements.award(index, 0));
    assert_eq!(outcome(&level).expect("outcome"), 0);
    for slot in 1..36 {
        let inventory = &mut level.entities.player_mut(id).expect("player").inventory;
        *inventory.get_mut(slot).expect("slot") = ItemStack::new(DIAMOND.0, 64);
    }
    assert_eq!(outcome(&level).expect("outcome"), give_effect::LEFT_OVER);
    let inventory = &level.entities.player(id).expect("player").inventory;
    assert_eq!(inventory.get(0).count, 3);
}

/// An event's view reads and changes the world's natural spawning and TNT limit at once.
#[test]
fn an_event_reaches_the_spawning_of_its_world() {
    use soulshale_abi::worlds::{spawn_flag, world_prop};
    use soulshale_plugin_host::api::{WorldsRead, WorldsWrite};

    let level = level();
    level
        .spawning()
        .configure([70; 7], [1, 400, 1, 1, 1, 1, 1], None);
    let stacks = Stacks::default();
    let mut view = LevelView::new(HookWorld::of(&level), 0, 0, &stacks);
    let world = WORLD;
    assert_eq!(view.spawn_limit(world, 1).expect("limit"), 70);
    assert_eq!(view.ticks_per_spawn(world, 1).expect("ticks"), 400);
    assert!(view.ticks_per_spawn(world, 7).is_err());
    let all = spawn_flag::MONSTERS | spawn_flag::ANIMALS;
    assert_eq!(view.spawn_flags(world).expect("flags"), all);
    assert!(!view.bonus_chest(world).expect("bonus chest"));
    view.set_spawn_limit(world, 1, 5).expect("limit");
    view.set_ticks_per_spawn(world, 1, 0).expect("ticks");
    view.set_spawn_flags(world, spawn_flag::ANIMALS)
        .expect("flags");
    let tnt = world_prop::MAX_TNT_PER_TICK;
    assert_eq!(WorldsRead::prop(&view, world, tnt).expect("TNT").i, 0);
    view.set_prop(world, tnt, &super::entity_gaps::int(100))
        .expect("TNT");
    assert_eq!(WorldsRead::prop(&view, world, tnt).expect("TNT").i, 100);
    assert_eq!(view.spawn_limit(world, 1).expect("limit"), 5);
    assert_eq!(view.ticks_per_spawn(world, 1).expect("ticks"), 0);
    let flags = view.spawn_flags(world).expect("flags");
    assert_eq!(flags, spawn_flag::ANIMALS);
    view.set_spawn_limit(world, 1, -1).expect("limit");
    assert_eq!(view.spawn_limit(world, 1).expect("limit"), 70);
}
