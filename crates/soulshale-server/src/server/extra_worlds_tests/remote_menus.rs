//! What a plugin's handler of a click in a menu over another world's slots changes of the
//! viewer, whose world is not the one the click runs in.

use super::travel::on;
use super::*;
use soulshale_abi::menu_targets::{MenuTarget, menu_owner};
use soulshale_plugin_host::{GlobalWorlds as _, Text};
use soulshale_protocol::packets::play::serverbound::{ContainerClick, ContainerInput, HashedStack};
use soulshale_protocol::sets::ServerboundPlay;

/// Sets the viewer's own numbers in every click and reads each back. Its total experience tells
/// afterwards which were not kept in the event: 100, the bit of each value's row, and 1024 for the
/// read of several at once.
const PLUGIN: &str = r#"
#include <string.h>
#include "soulshale.h"

static SoulStr str(const char *s) {
    SoulStr out = { (const uint8_t *)s, strlen(s) };
    return out;
}

static const SoulEntities *entities;

static const struct { uint32_t prop; uint32_t tag; double value; } VALUES[] = {
    { SOUL_PROP_HEALTH, SOUL_VALUE_TAG_FLOAT, 6.5 },
    { SOUL_PROP_PLAYER_FOOD, SOUL_VALUE_TAG_INT, 7 },
    { SOUL_PROP_PLAYER_SATURATION, SOUL_VALUE_TAG_FLOAT, 2.5 },
    { SOUL_PROP_PLAYER_EXHAUSTION, SOUL_VALUE_TAG_FLOAT, 1.5 },
    { SOUL_PROP_PLAYER_XP_LEVEL, SOUL_VALUE_TAG_INT, 4 },
    { SOUL_PROP_PLAYER_XP_PROGRESS, SOUL_VALUE_TAG_FLOAT, 0.5 },
    { SOUL_PROP_AIR, SOUL_VALUE_TAG_INT, 120 },
    { SOUL_PROP_FIRE_TICKS, SOUL_VALUE_TAG_INT, 40 },
    { SOUL_PROP_PLAYER_GAME_MODE, SOUL_VALUE_TAG_INT, SOUL_GAME_MODE_ADVENTURE },
};

static SoulStatus on_event(void *user, SoulContext *ctx, SoulEventHeader *header) {
    SoulUuid player = ((SoulClickEvent *)header)->player;
    SoulValue total;
    memset(&total, 0, sizeof(total));
    total.tag = SOUL_VALUE_TAG_INT;
    total.i = 100;
    for (int i = 0; i < (int)(sizeof(VALUES) / sizeof(VALUES[0])); i++) {
        SoulValue value;
        memset(&value, 0, sizeof(value));
        value.tag = VALUES[i].tag;
        value.i = (int64_t)VALUES[i].value;
        value.f = VALUES[i].value;
        SoulStatus set = entities->set(ctx, player, VALUES[i].prop, &value);
        SoulValue read;
        memset(&read, 0, sizeof(read));
        SoulStatus got = entities->get(ctx, player, VALUES[i].prop, &read);
        double now = read.tag == SOUL_VALUE_TAG_FLOAT ? read.f : (double)read.i;
        if (set != SOUL_STATUS_OK || got != SOUL_STATUS_OK || now != VALUES[i].value) {
            total.i += 1 << i;
        }
    }
    uint32_t props[2] = { SOUL_PROP_HEALTH, SOUL_PROP_PLAYER_FOOD };
    SoulValue many[2];
    memset(many, 0, sizeof(many));
    SoulItems_u32 in = { props, 2 };
    SoulItemsMut_Value out = { many, 2 };
    if (entities->get_many(ctx, player, in, out) != SOUL_STATUS_OK || many[0].f != 6.5 || many[1].i != 7) {
        total.i += 1 << 10;
    }
    return entities->set(ctx, player, SOUL_PROP_PLAYER_XP_TOTAL, &total);
}

static SoulStatus load(const SoulHostRoot *host, SoulPluginId plugin) {
    uint16_t minor = 0;
    const SoulEvents *events =
        host->interface(plugin, str(SOUL_EVENTS_NAME), SOUL_EVENTS_MAJOR, SOUL_EVENTS_MINOR, &minor);
    entities =
        host->interface(plugin, str(SOUL_ENTITIES_NAME), SOUL_ENTITIES_MAJOR, SOUL_ENTITIES_MINOR, &minor);
    if (events == NULL || entities == NULL) {
        return SOUL_STATUS_UNSUPPORTED;
    }
    SoulSubscribeSpec spec = { sizeof(SoulSubscribeSpec), SOUL_EVENT_INVENTORY_CLICK, 0, 0, on_event, NULL, NULL };
    uint64_t handler = 0;
    return events->subscribe(plugin, &spec, &handler);
}

static SoulStatus lifecycle(SoulContext *ctx) {
    return SOUL_STATUS_OK;
}

const SoulPluginInfo *soulshale_plugin_abi(void) {
    static SoulPluginInfo info;
    info.size = sizeof(SoulPluginInfo);
    info.abi_major = 1;
    info.panic_strategy = SOUL_PANIC_STRATEGY_UNWIND;
    info.sdk_version = str("c");
    info.target = str(SOUL_TARGET);
    info.load = load;
    info.enable = lifecycle;
    info.disable = lifecycle;
    return &info;
}
"#;

/// The viewer's data is with its menu in the world of the slots, its entity is in its own: what
/// a click's handler sets of either is there at once and stays after the event.
#[test]
fn a_click_across_worlds_changes_its_viewer() {
    const VIEWER: u128 = 0xc11c;
    const OWNER: u128 = 0xc11d;
    let dir = std::env::temp_dir().join(format!("soulshale-remote-click-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    if !respawn::install(&dir, PLUGIN) {
        return;
    }
    let mut server = start_in(&dir, "");
    let _viewer = server.join_unread("Viewer", VIEWER, None, 2);
    let _owner = server.join_unread("Owner", OWNER, None, 2);
    server.step_until_held(WorldId(0), VIEWER);
    server.step_until_held(WorldId(0), OWNER);
    let mut destination = to(&server.services(), WorldId(1));
    destination.pos.y = 95.0;
    let pos = soulshale_abi::BlockPos { x: 0, y: 0, z: 0 };
    let spec = MenuTarget {
        size: soulshale_abi::size_of::<MenuTarget>(),
        kind: menu_owner::PLAYER,
        world: destination.world,
        entity: Uuid::from_u128(OWNER),
        pos,
        other: pos,
        first: 0,
        second: 0,
        reachable: 0,
        session: 1,
    };
    let mut worlds = lent::LentWorlds::new(&mut server);
    worlds.lend();
    worlds.move_player_now(OWNER, &destination).unwrap();
    let window = worlds
        .open_remote(VIEWER, &spec, "minecraft:generic_9x4", Text::Plain("Items"))
        .unwrap();
    let home = worlds.world(0).unwrap().entities_mut();
    let viewer = home.player_by_uuid(VIEWER).unwrap();
    let player = home.player_mut(viewer).unwrap();
    assert_eq!(player.survival.food.food_level, 20);
    let menu = player.inventory.container.as_mut().unwrap();
    menu.remote
        .as_mut()
        .unwrap()
        .push(ServerboundPlay::ContainerClick(Box::new(ContainerClick {
            container_id: i32::try_from(window).unwrap(),
            state_id: 0,
            slot: 0,
            button: 0,
            input: ContainerInput::Pickup,
            changed: Vec::new(),
            carried: HashedStack { item: None },
        })));
    worlds.tick_menus();
    let home = worlds.world(0).unwrap().entities_mut();
    let player = home.player(viewer).unwrap();
    let (s, mode) = (&player.survival, player.game_mode);
    assert_eq!((s.xp.total, s.xp.level, s.xp.progress), (100, 4, 0.5));
    assert_eq!((s.health, s.air, s.fire_ticks), (6.5, 120, 40));
    let food = &s.food;
    assert_eq!(
        (food.food_level, food.saturation, food.exhaustion),
        (7, 2.5, 1.5)
    );
    assert_eq!(mode, soulshale_config::GameMode::Adventure);
    drop(worlds);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// The handler of an event the opening menu fires at its chest: it reads the viewer (food,
/// inventory, place), moves its stack from slot 0 to slot 5 and leaves what it saw in the food:
/// 13 less one for each read that gave the viewer's own value.
const OPENED: &str = r#"
static SoulStatus on_event(void *user, SoulContext *ctx, SoulEventHeader *header) {
    SoulUuid player = { 0, 0xc11e };
    SoulValue value;
    memset(&value, 0, sizeof(value));
    SoulStatus read = entities->get(ctx, player, SOUL_PROP_PLAYER_FOOD, &value);
    if (read != SOUL_STATUS_OK || value.i != 13) {
        return SOUL_STATUS_ERROR;
    }
    value.i = 12;
    SoulLocation at;
    if (entities->location(ctx, player, &at) == SOUL_STATUS_OK && at.world.index == 0) {
        value.i--;
    }
    SoulItemStack stack = 0;
    SoulItemStack none = 0;
    if (inventories->slot(ctx, player, str("container.0"), &stack) == SOUL_STATUS_OK && stack != 0
        && inventories->set_slot(ctx, player, str("container.5"), stack) == SOUL_STATUS_OK
        && inventories->set_slot(ctx, player, str("container.0"), none) == SOUL_STATUS_OK) {
        value.i--;
    }
    return entities->set(ctx, player, SOUL_PROP_PLAYER_FOOD, &value);
}
"#;

/// A plugin opens a chest of the Nether for a player in the overworld: the handlers of the
/// events at the chest read the player as it is, though its data is with the menu, and what they
/// write is in its one inventory once.
#[test]
fn a_viewer_of_another_world_is_whole_for_the_events_there() {
    const VIEWER: u128 = 0xc11e;
    let dir = std::env::temp_dir().join(format!("soulshale-remote-open-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let start = PLUGIN.find("static SoulStatus on_event").unwrap();
    let end = PLUGIN.find("static SoulStatus load").unwrap();
    let plugin = format!("{}{OPENED}{}", &PLUGIN[..start], &PLUGIN[end..])
        .replace(
            "static const SoulEntities *entities;",
            "static const SoulEntities *entities;\nstatic const SoulInventories *inventories;",
        )
        .replace(
            "    if (events == NULL",
            "    inventories = host->interface(plugin, str(SOUL_INVENTORIES_NAME), \
             SOUL_INVENTORIES_MAJOR, SOUL_INVENTORIES_MINOR, &minor);\n    if (events == NULL",
        )
        .replace(
            "SOUL_EVENT_INVENTORY_CLICK",
            "SOUL_EVENT_GENERIC_GAME_EVENT",
        );
    if !respawn::install(&dir, &plugin) {
        return;
    }
    let mut server = start_in(&dir, "");
    let _viewer = server.join_unread("Viewer", VIEWER, None, 2);
    server.step_until_held(WorldId(0), VIEWER);
    let destination = to(&server.services(), WorldId(1));
    let mut worlds = lent::LentWorlds::new(&mut server);
    worlds.lend();
    let home = worlds.world(0).unwrap().entities_mut();
    let viewer = home.player_by_uuid(VIEWER).unwrap();
    let player = home.player_mut(viewer).unwrap();
    player.survival.food.food_level = 13;
    let diamonds = soulshale_game::item::ItemStack::new(soulshale_data::item::ids::DIAMOND.0, 3);
    player.inventory.items[0] = diamonds.clone();
    let at = soulshale_base::BlockPos::new(0, 90, 0);
    let level = worlds.world(1).unwrap().level_mut();
    level.load_chunk(at.chunk());
    let chest = soulshale_data::block::ids::CHEST.default_state();
    level.set_block(at, chest, soulshale_game::level::update::ALL);
    let identity = level.block_entity_identity(at).unwrap();
    let pos = soulshale_abi::BlockPos { x: 0, y: 90, z: 0 };
    let spec = MenuTarget {
        size: soulshale_abi::size_of::<MenuTarget>(),
        kind: menu_owner::BLOCK,
        world: destination.world,
        entity: Uuid::from_u128(0),
        pos,
        other: pos,
        first: identity,
        second: 0,
        reachable: 0,
        session: 1,
    };
    worlds
        .open_remote(VIEWER, &spec, "minecraft:generic_9x3", Text::Plain("Chest"))
        .unwrap();
    let home = worlds.world(0).unwrap().entities_mut();
    let player = home.player(viewer).unwrap();
    assert_eq!(player.survival.food.food_level, 10);
    assert!(player.inventory.items[0].is_empty());
    assert_eq!(player.inventory.items[5], diamonds);
    drop(worlds);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// Two players look into the inventory of a third that is dead in the Nether, one from there and
/// one from the overworld, and it respawns in the overworld: both menus stay open over the slots
/// of the respawned player, one across worlds now and one within. What a viewer clicks before
/// the server handed its menu over does nothing, a click after that takes the one stack there
/// is, and nothing is lost or doubled.
#[test]
fn menus_over_a_player_that_respawns_stay_open() {
    use soulshale_game::menu::Storage;
    const NEAR: u128 = 0xd1ed;
    const FAR: u128 = 0xd1ee;
    const OWNER: u128 = 0xd1ef;
    let (dir, mut server) = start("respawn-menus", "");
    let _players = [("Owner", OWNER), ("Near", NEAR), ("Far", FAR)].map(|(name, uuid)| {
        let sender = server.join_unread(name, uuid, None, 2);
        server.step_until_held(WorldId(0), uuid);
        sender
    });
    let mut nether = to(&server.services(), WorldId(1));
    nether.pos.y = 95.0;
    let pos = soulshale_abi::BlockPos { x: 0, y: 0, z: 0 };
    let spec = MenuTarget {
        size: soulshale_abi::size_of::<MenuTarget>(),
        kind: menu_owner::PLAYER,
        world: nether.world,
        entity: Uuid::from_u128(OWNER),
        pos,
        other: pos,
        first: 0,
        second: 0,
        reachable: 0,
        session: 1,
    };
    let gold = soulshale_data::item::ids::GOLD_INGOT.0;
    let mut worlds = lent::LentWorlds::new(&mut server);
    worlds.lend();
    worlds.move_player_now(OWNER, &nether).unwrap();
    worlds.move_player_now(NEAR, &nether).unwrap();
    worlds
        .open_remote(FAR, &spec, "minecraft:generic_9x4", Text::Plain("Items"))
        .unwrap();
    let level = worlds.world(1).unwrap().level_mut();
    let [near, owner] = [NEAR, OWNER].map(|p| level.entities.player_by_uuid(p).unwrap());
    let title = soulshale_protocol::text::Component::text("Items");
    soulshale_game::menu::open_player_storage(level, near, owner, false, title).unwrap();
    let menu = &mut level.entities.player_mut(near).unwrap().inventory.container;
    menu.as_mut().unwrap().session = 2;
    let dead = level.entities.player_mut(owner).unwrap();
    dead.survival.health = 0.0;
    dead.survival.keep_inventory_override = Some(true);
    dead.inventory.items[0] = soulshale_game::item::ItemStack::new(gold, 5);
    worlds
        .world(1)
        .unwrap()
        .players
        .request_respawn(owner, true);
    drop(worlds);

    // Its first slot, taken with a click.
    let click = |server: &mut Server, world: WorldId, viewer: u128| {
        on(server, world, |w| {
            let entities = w.entities_mut();
            let id = entities.player_by_uuid(viewer).unwrap();
            let menu = entities
                .player_mut(id)
                .unwrap()
                .inventory
                .container
                .as_mut();
            let menu = menu.expect("the menu stays open");
            let packet = ServerboundPlay::ContainerClick(Box::new(ContainerClick {
                container_id: menu.state.container_id,
                state_id: 0,
                slot: 0,
                button: 0,
                input: ContainerInput::Pickup,
                changed: Vec::new(),
                carried: HashedStack { item: None },
            }));
            menu.remote.as_mut().expect("parked").push(packet);
        });
    };
    let golds = |server: &mut Server| {
        [(WorldId(0), OWNER), (WorldId(0), FAR), (WorldId(1), NEAR)].map(|(world, player)| {
            on(server, world, |w| {
                let id = w.entities().player_by_uuid(player).unwrap();
                let inventory = &w.entities().player(id).unwrap().inventory;
                let slots = inventory.items.iter().chain([inventory.carried()]);
                slots
                    .filter(|s| s.item == gold)
                    .map(|s| s.count)
                    .sum::<i32>()
            })
        })
    };
    let deadline = Instant::now() + WAIT;
    while server.world_of(OWNER) != Some(WorldId(0)) {
        assert!(Instant::now() < deadline, "the player never respawned");
        server.step_once();
    }
    assert_eq!(golds(&mut server), [5, 0, 0]);
    let storage = |server: &mut Server, world: WorldId, viewer: u128| {
        on(server, world, |w| {
            let id = w.entities().player_by_uuid(viewer).unwrap();
            let menu = w
                .entities()
                .player(id)
                .unwrap()
                .inventory
                .container
                .as_ref();
            let menu = menu.expect("the menu stays open");
            (menu.remote.is_some(), menu.storage)
        })
    };
    if storage(&mut server, WorldId(1), NEAR).0 && storage(&mut server, WorldId(0), FAR).0 {
        // Not handed over yet.
        click(&mut server, WorldId(1), NEAR);
        click(&mut server, WorldId(0), FAR);
    }
    server.step_once();
    server.step_once();
    assert_eq!(golds(&mut server), [5, 0, 0]);
    let respawned = on(&mut server, WorldId(0), |w| {
        w.entities().player_by_uuid(OWNER)
    });
    let here = Storage::Player(respawned.unwrap(), false);
    assert_eq!(storage(&mut server, WorldId(0), FAR), (false, here));
    assert_eq!(
        storage(&mut server, WorldId(1), NEAR),
        (true, Storage::Local)
    );
    click(&mut server, WorldId(1), NEAR);
    server.step_once();
    server.step_once();
    assert_eq!(golds(&mut server), [0, 0, 5]);
    // The respawned player joined first and is the last of the list now.
    let players = server.global.roster.players.uuids();
    assert_eq!(
        players.iter().map(|p| p.0).collect::<Vec<_>>(),
        [NEAR, FAR, OWNER]
    );
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn idle_remote_menu_allows_saved_return_after_joint_save() {
    use soulshale_data::item::ids::OAK_LOG;
    use soulshale_game::item::ItemStack;

    let (dir, mut server) = start("remote-return", "");
    let (viewer, owner) = (1, 2);
    let _viewer = server.join_unread("Viewer", viewer, None, 2);
    let _owner = server.join_unread("Owner", owner, None, 2);
    server.step_until_held(WorldId(0), viewer);
    server.step_until_held(WorldId(0), owner);
    let global = Arc::clone(&server.global);
    let mut destination = to(&server.services(), WorldId(1));
    destination.pos.y = 95.0;
    let pos = soulshale_abi::BlockPos { x: 0, y: 0, z: 0 };
    let spec = MenuTarget {
        size: soulshale_abi::size_of::<MenuTarget>(),
        kind: menu_owner::PLAYER,
        world: destination.world,
        entity: Uuid::from_u128(owner),
        pos,
        other: pos,
        first: 0,
        second: 0,
        reachable: 0,
        session: 1,
    };
    let logs = |count| ItemStack::new(OAK_LOG.0, count);
    let restore = |world: &mut ServerWorld| world.restore_saved(&global, viewer, &logs(3), 42);
    let mut worlds = lent::LentWorlds::new(&mut server);
    worlds.lend();
    worlds.move_player_now(owner, &destination).unwrap();
    let target = worlds.world(1).unwrap().entities_mut();
    let other = target.player_by_uuid(owner).unwrap();
    target.player_mut(other).unwrap().inventory.items[0] = logs(7);
    let window = worlds
        .open_remote(viewer, &spec, "minecraft:generic_9x4", Text::Plain("Items"))
        .unwrap();
    let home = worlds.world(0).unwrap().entities_mut();
    let player = home.player_by_uuid(viewer).unwrap();
    let menu = home
        .player_mut(player)
        .unwrap()
        .inventory
        .container
        .as_mut()
        .unwrap();
    menu.remote
        .as_mut()
        .unwrap()
        .push(ServerboundPlay::ContainerClick(Box::new(ContainerClick {
            container_id: i32::try_from(window).unwrap(),
            state_id: 0,
            slot: 0,
            button: 0,
            input: ContainerInput::Pickup,
            changed: Vec::new(),
            carried: HashedStack { item: None },
        })));
    worlds.save_players_now().unwrap();
    worlds.tick_menus();
    let home = worlds.world(0).unwrap();
    assert_eq!(restore(home).unwrap_err().kind(), io::ErrorKind::WouldBlock);
    // Paper's saveData does not fail here: the live state joins the joint save it requests.
    assert!(
        global
            .world
            .level
            .writer()
            .journal()
            .unwrap()
            .independent(0)
            .is_err()
    );
    assert!(home.save_player_data(&global, viewer).unwrap());
    assert_eq!(
        soulshale_game::menu::cursor(&home.level().entities, player),
        Some(logs(7))
    );
    assert!(home.entities().player(player).unwrap().inventory.items[0].is_empty());
    let target = worlds.world(1).unwrap();
    assert!(target.entities().player(other).unwrap().inventory.items[0].is_empty());
    assert!(
        global
            .world
            .level
            .writer()
            .journal()
            .unwrap()
            .independent(1)
            .is_err()
    );
    worlds.save_players_now().unwrap();
    drop(worlds);
    server.global_pre_phase();
    let mut worlds = lent::LentWorlds::new(&mut server);
    worlds.lend();
    let home = worlds.world(0).unwrap();
    assert!(restore(home).unwrap());
    assert!(restore(home).unwrap());
    let inv = &home.entities().player(player).unwrap().inventory;
    assert_eq!(inv.items[0], logs(3));
    assert_eq!(inv.container.as_ref().unwrap().session, spec.session);
    assert_eq!(
        soulshale_game::menu::cursor(&home.level().entities, player),
        Some(logs(7))
    );
    drop(worlds);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
