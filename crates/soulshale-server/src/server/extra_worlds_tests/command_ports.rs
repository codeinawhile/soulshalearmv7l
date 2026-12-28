//! The calls of a plugin's command that need what the server keeps beside the level: breaking a
//! block as the player, the dragon fight, and a stack returned from saved storage. Whatever the
//! command does around them, each item is there once.

use std::sync::Mutex;

use soulshale_abi::worlds::dragon_fight_action;
use soulshale_data::block::ids as blocks;
use soulshale_data::item::ids as items;
use soulshale_game::item::ItemStack as Item;
use soulshale_game::mob::{DragonFight, FightSlot};
use soulshale_plugin::prelude::*;
use soulshale_plugin::{
    BlockAction, BlockState, Concurrent, ConcurrentPlugin, ErrorCode, Owner, PropValue, World, abi,
    event, raw,
};
use soulshale_plugin_host::GlobalWorlds as _;
use soulshale_storage::player_data::PlayerDataStore;

use super::player_commands::{PLAYER, types, with_plugin};
use super::*;

const COUNT: i32 = 3;

/// What the last command's calls answered.
static ANSWERS: Mutex<Vec<Result<bool>>> = Mutex::new(Vec::new());
/// The events of breaking, in order.
static EVENTS: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

fn answer(answer: Result<bool>) {
    ANSWERS.lock().unwrap().push(answer);
}

fn answers() -> Vec<std::result::Result<bool, ErrorCode>> {
    let answers = std::mem::take(&mut *ANSWERS.lock().unwrap());
    answers
        .into_iter()
        .map(|a| a.map_err(|e| e.code()))
        .collect()
}

fn site(ctx: &Ctx<'_>, player: Uuid) -> Result<(abi::WorldHandle, BlockPos)> {
    let at = ctx.entity(player).location()?;
    let pos = soulshale_base::BlockPos::containing(at.pos.x, 200.0, at.pos.z);
    let (x, y, z) = (pos.x, pos.y, pos.z);
    Ok((at.world, BlockPos { x, y, z }))
}

/// Breaks a new barrel with one dirt above the player as the player (without the game's data only
/// contents drop).
fn break_barrel(ctx: &Ctx<'_>, player: Uuid) -> Result<bool> {
    let (world, pos) = site(ctx, player)?;
    let world = ctx.world(world);
    let barrel = blocks::BARREL.default_state().0;
    world.set_block_quietly(pos, BlockState(u32::from(barrel)))?;
    let dirt = r#"{Items:[{Slot:0b,id:"minecraft:dirt",count:1}]}"#;
    world.merge_block_entity(pos, dirt)?;
    let action = BlockAction::new(abi::blocks::block_action::BREAK_AS_PLAYER).target(player);
    let broken = world.block_entity_at(pos).act(&action)?;
    bool::from_value(broken)
}

fn explode(ctx: &Ctx<'_>, player: Uuid) -> Result<()> {
    let (world, pos) = site(ctx, player)?;
    let center = abi::Vec3 {
        x: f64::from(pos.x),
        y: f64::from(pos.y) + 40.0,
        z: f64::from(pos.z),
    };
    ctx.world(world).explode(center, 1.0, 0, Uuid::from_u128(0))
}

/// Returns [`COUNT`] oak logs from the plugin's storage.
fn restore(ctx: &Ctx<'_>, player: Uuid, receipt: u128) -> Result<bool> {
    let logs = ItemStack::of("minecraft:oak_log", COUNT.unsigned_abs())?;
    raw::menu_storage::restore_saved(ctx, player, logs.handle(), Uuid::from_u128(receipt))
}

struct Ports;

impl ConcurrentPlugin for Ports {
    fn load(load: &mut Load<Self, Concurrent>) -> Result<Self> {
        load.on::<event::BlockBreak>().nested().handle(|_, _, _| {
            EVENTS.lock().unwrap().push("break");
            Ok(())
        })?;
        load.on::<event::BlockDrop>().nested().handle(|_, _, _| {
            EVENTS.lock().unwrap().push("drop");
            Ok(())
        })?;
        load.command(Command::literal("breaks").executes(|_, ctx, inv| {
            answer(break_barrel(ctx, inv.player()?.uuid()));
            EVENTS.lock().unwrap().push("returned");
            Ok(1)
        }))?;
        load.command(Command::literal("later").executes(|_, ctx, inv| {
            let player = inv.player()?.uuid();
            let (world, pos) = site(ctx, player)?;
            soulshale_plugin::scheduler::run_on(Owner::of_block(world, pos), 0, move |ctx| {
                answer(break_barrel(ctx, player));
                EVENTS.lock().unwrap().push("returned");
                Ok(())
            })?;
            Ok(1)
        }))?;
        load.command(Command::literal("blast").executes(|_, ctx, inv| {
            let player = inv.player()?.uuid();
            explode(ctx, player)?;
            answer(break_barrel(ctx, player));
            answer(restore(ctx, player, 90));
            Ok(1)
        }))?;
        load.command(Command::literal("fight").executes(|_, ctx, inv| {
            let world = ctx.entity(inv.player()?.uuid()).location()?.world;
            let before = raw::worlds::dragon_fight(ctx, world)?;
            let act = |action, arg| raw::worlds::dragon_fight_act(ctx, world, action, arg);
            answer(act(dragon_fight_action::SET_PREVIOUSLY_KILLED, 1));
            answer(act(dragon_fight_action::GENERATE_PORTAL, 1));
            let after = raw::worlds::dragon_fight(ctx, world)?;
            answer(Ok(
                before.previously_killed == 0 && after.previously_killed != 0
            ));
            answer(Ok(after.has_portal != 0));
            Ok(1)
        }))?;
        for (name, receipt) in [("first", 1), ("second", 2), ("third", 3), ("fourth", 4)] {
            load.command(Command::literal(name).executes(move |_, ctx, inv| {
                answer(restore(ctx, inv.player()?.uuid(), receipt));
                Ok(1)
            }))?;
        }
        load.command(Command::literal("menu").executes(|_, ctx, inv| {
            let menu = Menu::chest(1, Text::plain("Menu"));
            answer(ctx.player(inv.player()?.uuid()).open(&menu).map(|_| true));
            Ok(1)
        }))?;
        load.command(Command::literal("moves").executes(|_, ctx, inv| {
            let player = inv.player()?.uuid();
            let dirt = ItemStack::of("minecraft:dirt", 7)?;
            ctx.entity(player).set_slot("container.5", &dirt)?;
            answer(restore(ctx, player, 5));
            Ok(1)
        }))?;
        load.command(Command::literal("travels").executes(|_, ctx, inv| {
            let player = inv.player()?.uuid();
            let entity = ctx.entity(player);
            let mut to = entity.location()?;
            to.world = World::find("world_nether")?.0;
            entity.teleport(&to)?;
            answer(restore(ctx, player, 6));
            Ok(1)
        }))?;
        Ok(Self)
    }
}

extern "C" fn ports() -> *const abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Ports>>()
}

/// The items of `kind` in `world`: on the player's cursor, in its slots, and lying there.
fn count(server: &mut Server, world: WorldId, kind: u16) -> [i32; 3] {
    travel::on(server, world, |w| {
        let entities = w.entities_mut();
        let id = entities.player_by_uuid(PLAYER).unwrap();
        let count = |s: &Item| if s.item == kind { s.count } else { 0 };
        let cursor = count(&soulshale_game::menu::cursor(entities, id).unwrap());
        let slots = &entities.player(id).unwrap().inventory.items;
        let slots = slots.iter().map(count).sum();
        let lying = entities.all_items().map(|(_, item)| count(&item.stack));
        [cursor, slots, lying.sum()]
    })
}

/// All worlds and players on disk as they are.
fn save(server: &mut Server) {
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    worlds.save_players_now().unwrap();
}

#[test]
fn a_command_breaks_a_block_as_its_player() {
    if !own_process::is_own(module_path!(), "a_command_breaks_a_block_as_its_player") {
        return;
    }
    let (dir, mut server, inbound) = with_plugin("command-breaks", "ports", ports);
    let events = || std::mem::take(&mut *EVENTS.lock().unwrap());
    let dirt = items::DIRT.0;
    types(&mut server, &inbound, "breaks");
    assert_eq!(answers(), [Ok(true)]);
    let first = events();
    assert_eq!(first, ["break", "drop", "returned"]);
    assert_eq!(count(&mut server, WorldId(0), dirt), [0, 0, 1]);

    // A task of the world does the same.
    types(&mut server, &inbound, "later");
    server.step_once();
    assert_eq!((answers(), events()), (vec![Ok(true)], first));
    assert_eq!(count(&mut server, WorldId(0), dirt), [0, 0, 2]);

    // The explosion waits for the whole world: nothing passes it.
    types(&mut server, &inbound, "blast");
    let refused = Err(ErrorCode::WrongOwner);
    assert_eq!(answers(), [refused, refused]);
    server.step_once();
    assert_eq!(count(&mut server, WorldId(0), dirt), [0, 0, 2]);
    assert_eq!(count(&mut server, WorldId(0), items::OAK_LOG.0), [0; 3]);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_command_changes_the_dragon_fight() {
    if !own_process::is_own(module_path!(), "a_command_changes_the_dragon_fight") {
        return;
    }
    let (dir, mut server, inbound) = with_plugin("command-fight", "ports", ports);
    // Without the game's data no dimension has a fight of its own.
    travel::on(&mut server, WorldId(0), |w| {
        let mut random = soulshale_base::random::LegacyRandom::new(1);
        let fight = DragonFight::new(None, 0, &mut random);
        w.level_mut().dragon_fight = FightSlot::Here(Box::new(fight));
    });
    types(&mut server, &inbound, "fight");
    assert_eq!(answers(), [Ok(true); 4]);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_command_returns_a_saved_stack_once() {
    if !own_process::is_own(module_path!(), "a_command_returns_a_saved_stack_once") {
        return;
    }
    let (dir, mut server, inbound) = with_plugin("command-restore", "ports", ports);
    let logs = |server: &mut Server| count(server, WorldId(0), items::OAK_LOG.0);
    let dirt = |server: &mut Server| count(server, WorldId(0), items::DIRT.0);
    let denied = Err(ErrorCode::Denied);

    // The slot write comes first; what the player has now is not on disk yet.
    types(&mut server, &inbound, "moves");
    assert_eq!(answers(), [denied]);
    assert_eq!((logs(&mut server), dirt(&mut server)), ([0; 3], [0, 7, 0]));
    save(&mut server);
    types(&mut server, &inbound, "first");
    types(&mut server, &inbound, "first");
    assert_eq!(answers(), [Ok(true); 2], "the receipt counts once");
    assert_eq!(
        (logs(&mut server), dirt(&mut server)),
        ([0, 3, 0], [0, 7, 0])
    );

    // With an open menu and an item on its cursor.
    types(&mut server, &inbound, "menu");
    assert_eq!(answers(), [Ok(true)]);
    travel::on(&mut server, WorldId(0), |w| {
        let (level, _) = w.level_and_frame();
        let id = level.entities.player_by_uuid(PLAYER).unwrap();
        soulshale_game::menu::set_cursor(level, id, Item::new(items::DIRT.0, 2)).unwrap();
    });
    types(&mut server, &inbound, "second");
    assert_eq!(answers(), [denied]);
    save(&mut server);
    types(&mut server, &inbound, "second");
    assert_eq!(answers(), [Ok(true)]);
    assert_eq!(
        (logs(&mut server), dirt(&mut server)),
        ([0, 6, 0], [2, 7, 0])
    );

    // A dead player would lose the stack: it stays in the plugin's storage.
    let health = |server: &mut Server, health| {
        travel::on(server, WorldId(0), |w| {
            let entities = w.entities_mut();
            let id = entities.player_by_uuid(PLAYER).unwrap();
            entities.player_mut(id).unwrap().survival.health = health;
        });
    };
    health(&mut server, 0.0);
    save(&mut server);
    types(&mut server, &inbound, "third");
    assert_eq!(answers(), [Ok(false)]);
    assert_eq!(logs(&mut server), [0, 6, 0]);
    health(&mut server, 20.0);
    save(&mut server);
    types(&mut server, &inbound, "third");
    assert_eq!(answers(), [Ok(true)]);
    assert_eq!(logs(&mut server), [0, 9, 0]);

    // On the way to another world, and out of the server right after the command.
    save(&mut server);
    types(&mut server, &inbound, "travels");
    assert_eq!(answers(), [Ok(true)]);
    server.step_until_held(WorldId(1), PLAYER);
    let there = |server: &mut Server| count(server, WorldId(1), items::OAK_LOG.0);
    assert_eq!(there(&mut server), [0, 12, 0]);
    save(&mut server);
    types(&mut server, &inbound, "fourth");
    assert_eq!(answers(), [Ok(true)]);
    drop(inbound);
    let global = Arc::clone(&server.global);
    server.shutdown();
    let disk = PlayerDataStore::files(global.world.level.data.dir());
    let saved = disk.load(PLAYER).unwrap().unwrap().other;
    let inventory = soulshale_game::inventory::PlayerInventory::load(&saved);
    let logs = inventory
        .items
        .iter()
        .filter(|s| s.item == items::OAK_LOG.0);
    assert_eq!(logs.map(|s| s.count).sum::<i32>(), 15);
    let _ = fs::remove_dir_all(&dir);
}
