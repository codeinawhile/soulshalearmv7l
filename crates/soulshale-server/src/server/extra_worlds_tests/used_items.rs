//! A native plugin copies the item a player uses and clears or refills its slot in the events of
//! the use: the game uses the item up in the same step, and no item is lost or there twice.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use soulshale_game::item::ItemStack as Item;
use soulshale_plugin::{
    Action, BlockAction, Ctx, Event as _, EventKind, ItemStack, Load, Owner, Plugin, Value, event,
};
use soulshale_protocol::packets::play::serverbound::{
    AcceptTeleportation, Hand, PlayerLoaded, UseItem, UseItemOn,
};
use soulshale_protocol::sets::ServerboundPlay;
use soulshale_protocol::{Inbound, InboundSender};

use super::player_commands::{PLAYER, with_plugin};
use super::travel::on;
use super::*;

const CHEST: soulshale_abi::BlockPos = soulshale_abi::BlockPos { x: 8, y: 180, z: 8 };

/// What the plugin does with the item in the player's hand.
#[derive(Clone, Copy, Debug, PartialEq)]
enum How {
    /// It remembers the stack and clears the slot.
    Take,
    /// It puts three dirt there instead.
    Swap,
    /// It moves the stack into the chest.
    Store,
    /// It runs a command.
    Run(&'static str),
    /// It drops the stack.
    Drop,
    /// The player attacks the pig.
    Attack,
    /// The player breaks a dirt block.
    Break,
    /// It removes the arrow of the shot.
    NoArrow,
    /// It changes the count of the stack in the slot.
    Amount(u32),
    /// It stops the use.
    Stop,
    /// It kicks the player.
    Kick,
    /// It cancels the event.
    Cancel,
}

/// The event the plugin acts in, once, and how.
static ACT: Mutex<Option<(&'static str, How)>> = Mutex::new(None);
/// What a command, a drop, an attack or a break of the plugin left when its call returned: the
/// stack in the hand and whether it worked.
static AT_ONCE: Mutex<Option<(u32, bool)>> = Mutex::new(None);
/// The arrow of the shot.
static ARROW: Mutex<Option<Uuid>> = Mutex::new(None);
/// The pig and the block of the attack and the break.
const FOE: u128 = 0x5410;
const DIRT_BLOCK: soulshale_abi::BlockPos = soulshale_abi::BlockPos { x: 9, y: 180, z: 8 };
/// Whether the plugin listens to statistics.
static STATISTICS: AtomicBool = AtomicBool::new(false);
/// How many items the plugin remembers.
static TOOK: AtomicU32 = AtomicU32::new(0);

fn act(name: &'static str, ctx: &Ctx<'_>) -> soulshale_plugin::Result<()> {
    let mut plan = ACT.lock().unwrap();
    let Some((_, how)) = plan.take_if(|(event, _)| *event == name) else {
        return Ok(());
    };
    drop(plan);
    let player = ctx.entity(Uuid::from_u128(PLAYER));
    let stack = player.slot("weapon.mainhand")?;
    let count = if stack.is_empty() { 0 } else { stack.count()? };
    let empty = ItemStack::from_handle(soulshale_abi::item_stack::EMPTY);
    match how {
        How::Store => {
            let Owner::World(world) = ctx.owner()? else {
                panic!("the event has a world");
            };
            let chest = ctx.world(world).block_entity_at(CHEST);
            chest.set_contents(0, &[stack])?;
            player.set_slot("weapon.mainhand", &empty)
        }
        How::Take => {
            TOOK.store(count, Ordering::Relaxed);
            player.set_slot("weapon.mainhand", &empty)
        }
        How::Swap => {
            TOOK.store(count, Ordering::Relaxed);
            player.set_slot("weapon.mainhand", &ItemStack::of("minecraft:dirt", 3)?)
        }
        _ => at_once(how, ctx, &stack, count),
    }
}

/// Does what needs the whole level and notes what is there right after.
fn at_once(how: How, ctx: &Ctx<'_>, stack: &ItemStack, count: u32) -> soulshale_plugin::Result<()> {
    use soulshale_plugin::Sender;
    let Owner::World(world) = ctx.owner()? else {
        panic!("the event has a world");
    };
    let world = ctx.world(world);
    let uuid = Uuid::from_u128(PLAYER);
    let player = ctx.entity(uuid);
    let worked = match how {
        How::Run(line) => world.run_command(Sender::Console, line)?.successes > 0,
        How::Drop => {
            let nbt = "{Item:{id:\"minecraft:bread\",count:8}}";
            let at = soulshale_abi::Vec3 {
                x: 8.5,
                y: 182.0,
                z: 8.5,
            };
            let dropped = ctx.player(uuid).drop_slot(0, stack, count, at, nbt);
            dropped.is_ok()
        }
        How::Attack => {
            player.act(&Action::player_attack().target(Uuid::from_u128(FOE)))?;
            let unhurt = "execute if entity @e[type=pig,nbt={Health:10f}]";
            world.run_command(Sender::Console, unhurt)?.successes == 0
        }
        How::NoArrow => {
            let arrow = ARROW.lock().unwrap().take().expect("a shot has an arrow");
            ctx.entity(arrow).remove().is_ok()
        }
        How::Amount(n) => {
            let item = if count == 1 {
                "minecraft:bow"
            } else {
                "minecraft:bread"
            };
            let changed = match n {
                0 => ItemStack::from_handle(soulshale_abi::item_stack::EMPTY),
                n => ItemStack::of(item, n)?,
            };
            player.change_slot("weapon.mainhand", &changed).is_ok()
        }
        How::Kick => soulshale_plugin::Player::new(uuid).kick("out").is_ok(),
        How::Stop => {
            let stop = soulshale_abi::entities::item_use_end::STOP;
            player.set_item_use_end(i64::from(stop)).is_ok()
        }
        _ => {
            let block = world.block_entity_at(DIRT_BLOCK);
            let done = block.act(&BlockAction::break_as_player().target(uuid))?;
            matches!(done, Value::Bool(true))
        }
    };
    // It answered already: what a command or a drop left is there.
    let held = player.slot("weapon.mainhand")?;
    let held = if held.is_empty() { 0 } else { held.count()? };
    *AT_ONCE.lock().unwrap() = Some((held, worked));
    Ok(())
}

struct Taker;

fn listen<E: EventKind>(
    load: &mut Load<Taker>,
    name: &'static str,
) -> soulshale_plugin::Result<()> {
    load.on::<E>().handle(move |_, ctx, _| act(name, ctx))?;
    Ok(())
}

impl Plugin for Taker {
    fn load(load: &mut Load<Self>) -> soulshale_plugin::Result<Self> {
        listen::<event::PlayerItemConsume>(load, "consume")?;
        load.on::<event::EntityShootBow>().handle(|_, ctx, e| {
            *ARROW.lock().unwrap() = Some(e.projectile());
            act("shot", ctx)
        })?;
        listen::<event::PlayerFoodLevelChange>(load, "food")?;
        listen::<event::PlayerLaunchProjectile>(load, "launch")?;
        load.on::<event::ProjectileLaunch>().handle(|_, ctx, e| {
            if *ACT.lock().unwrap() == Some(("launched", How::Cancel)) {
                *ACT.lock().unwrap() = None;
                e.cancel();
            }
            act("launched", ctx)
        })?;
        if STATISTICS.load(Ordering::Relaxed) {
            listen::<event::PlayerStatistic>(load, "statistic")?;
        }
        listen::<event::PlayerBucket>(load, "bucket")?;
        listen::<event::BlockFertilize>(load, "fertilize")?;
        Ok(Self)
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Taker>>()
}

/// How the player uses the item.
#[derive(Clone, Copy)]
pub(super) enum Use {
    /// A click into the air.
    Air,
    /// A click into the air with water below the feet, which a bucket looks for itself.
    Water,
    /// The last tick of an item used over time.
    Finish,
    /// The release of a charged item.
    Release,
    /// A click on the block below.
    Block(soulshale_data::block::BlockState),
}

/// The slot, the chest and what the plugin remembers, as counts, and the thrown tridents that a
/// player can pick up.
type Left = ([(&'static str, i32); 1], i32, u32, usize);

const NONE: (&str, i32) = ("minecraft:air", 0);
const DIRT: (&str, i32) = ("minecraft:dirt", 3);

pub(super) fn use_item(server: &mut Server, inbound: &InboundSender, how: Use) {
    let floor = on(server, WorldId(0), |w| {
        let id = w.entities().player_by_uuid(PLAYER).unwrap();
        w.entities().store.get(id).unwrap().pos()
    });
    let floor = soulshale_base::BlockPos::containing(floor.x, floor.y - 1.0, floor.z);
    let packet = match how {
        Use::Air | Use::Water => {
            let down = matches!(how, Use::Water);
            if down {
                on(server, WorldId(0), |w| {
                    let water = soulshale_data::block::ids::WATER.default_state();
                    w.level_mut().set_block_and_update(floor, water);
                });
            }
            ServerboundPlay::UseItem(UseItem {
                hand: Hand::MainHand,
                sequence: 1,
                y_rot: 0.0,
                x_rot: if down { 90.0 } else { 0.0 },
            })
        }
        Use::Block(state) => {
            on(server, WorldId(0), |w| {
                w.level_mut().set_block_and_update(floor, state);
            });
            ServerboundPlay::UseItemOn(UseItemOn {
                hand: Hand::MainHand,
                pos: floor,
                face: 1,
                cursor_x: 0.5,
                cursor_y: 1.0,
                cursor_z: 0.5,
                inside: false,
                world_border_hit: false,
                sequence: 1,
            })
        }
        Use::Finish | Use::Release => {
            on(server, WorldId(0), |w| {
                let entities = w.entities_mut();
                let id = entities.player_by_uuid(PLAYER).unwrap();
                let (pos, on_ground) = (entities.store.get(id).unwrap().pos(), true);
                let p = entities.player_mut(id).unwrap();
                let finish = matches!(how, Use::Finish);
                p.survival.using_item = Some(soulshale_game::player::using::UsingItem {
                    hand: Hand::MainHand,
                    item: p.inventory.selected_item().item,
                    ticks: 31,
                    duration: if finish { 32 } else { 72000 },
                    crossbow: soulshale_game::crossbow::UseFlags::default(),
                    emptied: false,
                });
                if !finish {
                    let held = soulshale_game::player::HeldAt::new(p.inventory.selected);
                    let action = soulshale_game::player::EntityAction::ReleaseUseItem {
                        held,
                        known_movement: soulshale_base::Vec3::ZERO,
                        pos,
                        rot: (0.0, 0.0),
                        on_ground,
                    };
                    p.connection.entity_actions.push(action);
                }
            });
            server.step_once();
            return;
        }
    };
    assert!(inbound.try_send(Inbound { seq: 0, packet }));
    server.step_once();
}

/// A server with the plugin and its player, which has arrived.
fn joined(test: &str) -> (std::path::PathBuf, Server, InboundSender) {
    let (dir, mut server, inbound) = with_plugin(test, "taker", entry);
    arrives(&mut server, &inbound);
    (dir, server, inbound)
}

/// The player who joined stands where the server put it.
pub(super) fn arrives(server: &mut Server, inbound: &InboundSender) {
    let (id, to) = on(server, WorldId(0), |w| {
        let id = w.entities().player_by_uuid(PLAYER).unwrap();
        let player = w.entities().player(id).unwrap();
        player.connection.movement.pending_teleport().unwrap()
    });
    let arrived = AcceptTeleportation {
        id,
        x: to.x,
        y: to.y,
        z: to.z,
        y_rot: 0.0,
        x_rot: 0.0,
    };
    let arrived = ServerboundPlay::AcceptTeleportation(arrived);
    for packet in [arrived, ServerboundPlay::PlayerLoaded(PlayerLoaded)] {
        assert!(inbound.try_send(Inbound { seq: 0, packet }));
    }
    server.step_once();
}

/// A connection nobody reads, which a kick closes.
#[derive(Default)]
struct Line(AtomicBool);

impl soulshale_game::player::PacketSink for Line {
    fn send_body(&self, _: Vec<u8>) -> bool {
        !self.is_closed()
    }
    fn send_shared(&self, _: &Arc<soulshale_protocol::SharedPacket>) -> bool {
        !self.is_closed()
    }
    fn close(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
    fn is_closed(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
    fn latency_ms(&self) -> u32 {
        0
    }
}

/// The player, whose connection has ended, leaves and joins again with what was saved.
fn joins_again(server: &mut Server) -> InboundSender {
    let deadline = Instant::now() + WAIT;
    while server.holds_player(WorldId(0), PLAYER) {
        assert!(Instant::now() < deadline, "the player leaves");
        server.step_once();
    }
    let saved = server.player_store.load(PLAYER).unwrap();
    assert!(saved.is_some(), "the player is saved");
    let line = Some(Arc::new(Line::default()) as Arc<dyn soulshale_game::player::PacketSink>);
    let inbound = server.join_saved("Customer", PLAYER, line, 2, saved, None);
    server.step_until_held(WorldId(0), PLAYER);
    arrives(server, &inbound);
    inbound
}

/// Takes everything but the player out of the world.
fn alone(level: &mut soulshale_game::level::Level) {
    let gone: Vec<_> = level.entities.store.ids().collect();
    for id in gone {
        let e = level.entities.store.get(id);
        if e.is_some_and(|e| e.kind() != soulshale_data::entity::ids::PLAYER) {
            level.entities.despawn(id);
        }
    }
}

/// How many of `item` there are: in the player's slots, lying around, and the arrows.
fn counts(server: &mut Server, item: soulshale_data::item::ItemId) -> Counts {
    use soulshale_data::entity::ids as entities_of;
    on(server, WorldId(0), |w| {
        let entities = w.entities();
        let p = entities.player_by_uuid(PLAYER).unwrap();
        let p = entities.player(p).unwrap();
        let of = |s: &Item| if s.item == item.0 { s.count } else { 0 };
        let held = (0..=40).map(|i| of(p.inventory.get(i))).sum();
        let lying = entities.store.ids().filter_map(|id| entities.item(id));
        let lying = lying.map(|i| of(&i.stack)).sum();
        let arrow = |&id: &_| {
            let e = entities.store.get(id);
            e.is_some_and(|e| e.kind() == entities_of::ARROW)
        };
        (held, lying, entities.store.ids().filter(arrow).count())
    })
}

/// What [`counts`] finds.
type Counts = (i32, i32, usize);
type Case = (
    soulshale_data::item::ItemId,
    i32,
    &'static str,
    How,
    u32,
    Counts,
    bool,
);

#[test]
fn commands_attacks_breaks_and_drops_in_the_events_of_a_use_act_at_once() {
    use How::{Amount, Attack, Break, Drop, NoArrow, Run, Stop};
    use soulshale_data::block::ids as blocks;
    use soulshale_data::item::ids;
    if !own_process::is_own(
        module_path!(),
        "commands_attacks_breaks_and_drops_in_the_events_of_a_use_act_at_once",
    ) {
        return;
    }
    STATISTICS.store(true, Ordering::Relaxed);
    let (dir, mut server, inbound) = joined("used-items-at-once");
    server.run_console_command("gamerule keep_inventory false");
    let (eaten, shot) = ("consume", "shot");
    let clear = Run("clear Customer");
    let kill = Run("kill Customer");
    let give = Run("give Customer bread 3");
    let replace = Run("item replace entity Customer weapon.mainhand with dirt 2");
    // The item and its count, the event, what the plugin does there; then the stack in the hand as
    // its call returns, and at the end how many the player has, how many lie around, the arrows,
    // and the food (10 before).
    #[rustfmt::skip]
    let cases: Vec<Case> = vec![
        (ids::BREAD, 8, eaten, give, 11, (10, 0, 0), true),
        (ids::BREAD, 8, eaten, clear, 0, (0, 0, 0), false),
        (ids::BREAD, 1, eaten, clear, 0, (0, 0, 0), false),
        (ids::BREAD, 8, eaten, replace, 2, (0, 0, 0), true),
        (ids::BREAD, 8, eaten, Drop, 0, (0, 8, 0), false),
        (ids::BREAD, 8, eaten, Attack, 8, (7, 0, 0), true),
        (ids::BREAD, 8, eaten, Break, 8, (7, 0, 0), true),
        (ids::BOW, 1, shot, clear, 0, (0, 0, 1), false),
        (ids::BOW, 1, shot, replace, 2, (0, 0, 1), false),
        (ids::BOW, 1, shot, Attack, 1, (1, 0, 1), false),
        (ids::BOW, 1, shot, Break, 1, (1, 0, 1), false),
        (ids::BOW, 1, shot, NoArrow, 1, (1, 0, 0), false),
        // A stack changed in its slot is still the one in use.
        (ids::BREAD, 8, eaten, Amount(3), 3, (2, 0, 0), true),
        (ids::BREAD, 8, eaten, Amount(0), 0, (0, 0, 0), false),
        (ids::BOW, 1, shot, Amount(3), 3, (3, 0, 1), false),
        (ids::BREAD, 8, "statistic", Amount(0), 0, (0, 0, 0), false),
        (ids::BREAD, 8, "statistic", Amount(3), 3, (2, 0, 0), true),
        (ids::BREAD, 8, eaten, Stop, 8, (8, 0, 0), false),
        (ids::BREAD, 8, eaten, kill, 0, (0, 8, 0), false),
    ];
    let (mut seen, mut want) = (Vec::new(), Vec::new());
    for (item, count, event, how, held, left, eats) in cases {
        on(&mut server, WorldId(0), |w| alone(w.level_mut()));
        let foe = format!("summon pig 11 180 8 {{NoAI:1b,NoGravity:1b,UUID:[I;0,0,0,{FOE}]}}");
        server.run_console_command(&foe);
        on(&mut server, WorldId(0), |w| {
            let level = w.level_mut();
            let at = soulshale_base::BlockPos::new(DIRT_BLOCK.x, DIRT_BLOCK.y, DIRT_BLOCK.z);
            level.set_block(at, blocks::DIRT.default_state(), 0);
            let p = level.entities.player_by_uuid(PLAYER).unwrap();
            let p = level.entities.player_mut(p).unwrap();
            p.game_mode = soulshale_config::GameMode::Survival;
            p.survival.food.food_level = 10;
            p.inventory.items = [const { Item::EMPTY }; 36];
            p.inventory.set(0, Item::new(item.0, count));
            p.inventory.set(9, Item::new(ids::ARROW.0, 1));
        });
        *AT_ONCE.lock().unwrap() = None;
        *ACT.lock().unwrap() = Some((event, how));
        let shoots = event == shot;
        let used = if shoots { Use::Release } else { Use::Finish };
        use_item(&mut server, &inbound, used);
        let case = (item.name(), count, event, how);
        // The item that `/give` shows for a tick goes.
        server.step_once();
        let food = on(&mut server, WorldId(0), |w| {
            let entities = w.entities();
            let p = entities.player_by_uuid(PLAYER).unwrap();
            entities.player(p).unwrap().survival.food.food_level
        });
        if matches!(how, NoArrow | Amount(_)) && shoots {
            let bow = on(&mut server, WorldId(0), |w| {
                let p = w.entities().player_by_uuid(PLAYER).unwrap();
                w.entities().player(p).unwrap().inventory.get(0).clone()
            });
            let wear = soulshale_game::item::damage(&bow);
            assert_eq!(wear, i32::from(how != NoArrow), "no arrow, no wear");
        }
        let at_once = AT_ONCE.lock().unwrap().take();
        seen.push((case, at_once, counts(&mut server, item), food > 10));
        want.push((case, Some((held, true)), left, eats));
    }
    assert_eq!(seen, want);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_player_kicked_in_the_event_of_a_use_comes_back_with_what_the_use_left() {
    use soulshale_data::item::ids;
    if !own_process::is_own(
        module_path!(),
        "a_player_kicked_in_the_event_of_a_use_comes_back_with_what_the_use_left",
    ) {
        return;
    }
    let (dir, mut server, inbound) = joined("used-items-kick");
    drop(inbound);
    let mut inbound = joins_again(&mut server);
    // The item, its count and the event; then how many of it and of what else are there, in the
    // player's slots, lying around and as arrows, and the food (10 before).
    let cases = [
        (ids::BREAD, 8, "consume", 7, ids::BREAD, (7, 0, 0), true),
        (
            ids::HONEY_BOTTLE,
            1,
            "consume",
            0,
            ids::GLASS_BOTTLE,
            (1, 0, 0),
            true,
        ),
        (ids::BREAD, 8, "food", 7, ids::BREAD, (7, 0, 0), true),
        (ids::BOW, 1, "shot", 1, ids::ARROW, (0, 0, 1), false),
        (ids::BOW, 1, "launched", 1, ids::ARROW, (0, 0, 1), false),
    ];
    for (item, count, event, left, other, others, eats) in cases {
        on(&mut server, WorldId(0), |w| {
            let level = w.level_mut();
            alone(level);
            let p = level.entities.player_by_uuid(PLAYER).unwrap();
            let p = level.entities.player_mut(p).unwrap();
            p.game_mode = soulshale_config::GameMode::Survival;
            p.survival.food.food_level = 10;
            p.inventory.items = [const { Item::EMPTY }; 36];
            p.inventory.set(0, Item::new(item.0, count));
            if item == ids::BOW {
                p.inventory.set(9, Item::new(ids::ARROW.0, 1));
            }
        });
        *ACT.lock().unwrap() = Some((event, How::Kick));
        let shoots = item == ids::BOW;
        let used = if shoots { Use::Release } else { Use::Finish };
        use_item(&mut server, &inbound, used);
        let case = (item.name(), event);
        assert_eq!(*ACT.lock().unwrap(), None, "{case:?}: the event came");
        inbound = joins_again(&mut server);
        let food = on(&mut server, WorldId(0), |w| {
            let entities = w.entities();
            let p = entities.player_by_uuid(PLAYER).unwrap();
            entities.player(p).unwrap().survival.food.food_level
        });
        assert_eq!(counts(&mut server, item).0, left, "{case:?}");
        assert_eq!(
            counts(&mut server, other),
            others,
            "{case:?}: {}",
            other.name()
        );
        assert_eq!(food > 10, eats, "{case:?}: food {food}");
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn an_item_a_plugin_takes_while_it_is_used_exists_once() {
    use How::{Cancel, Store, Swap, Take};
    use soulshale_data::block::ids as blocks;
    use soulshale_data::entity::ids as entities_of;
    use soulshale_data::item::{ItemId, ids};
    if !own_process::is_own(
        module_path!(),
        "an_item_a_plugin_takes_while_it_is_used_exists_once",
    ) {
        return;
    }
    let (dir, mut server, inbound) = joined("used-items");
    let grass = Use::Block(blocks::GRASS_BLOCK.default_state());
    // The item and its count, its use, the event, what the plugin does there, and what is left.
    #[rustfmt::skip]
    let cases: Vec<(ItemId, i32, Use, &'static str, How, Left)> = vec![
        (ids::BREAD, 8, Use::Finish, "consume", Take, ([NONE], 0, 8, 0)),
        (ids::BREAD, 8, Use::Finish, "consume", Swap, ([DIRT], 0, 8, 0)),
        (ids::BREAD, 8, Use::Finish, "consume", Store, ([NONE], 8, 0, 0)),
        (ids::BREAD, 1, Use::Finish, "consume", Swap, ([DIRT], 0, 1, 0)),
        (ids::BREAD, 8, Use::Finish, "food", Take, ([NONE], 0, 8, 0)),
        (ids::SNOWBALL, 8, Use::Air, "launch", Take, ([NONE], 0, 8, 0)),
        (ids::SNOWBALL, 8, Use::Air, "launched", Swap, ([DIRT], 0, 8, 0)),
        (ids::SNOWBALL, 8, Use::Air, "launched", Store, ([NONE], 8, 0, 0)),
        (ids::ENDER_PEARL, 8, Use::Air, "launch", Swap, ([DIRT], 0, 8, 0)),
        (ids::BONE_MEAL, 8, grass, "fertilize", Take, ([NONE], 0, 8, 0)),
        (ids::BONE_MEAL, 8, grass, "fertilize", Swap, ([DIRT], 0, 8, 0)),
        (ids::BUCKET, 8, Use::Water, "bucket", Take, ([NONE], 0, 8, 0)),
        // The thrown trident is an item that stays: it is not in the chest as well.
        (ids::TRIDENT, 1, Use::Release, "launch", Store, ([NONE], 0, 0, 1)),
        (ids::BOW, 1, Use::Release, "launched", Take, ([NONE], 0, 1, 0)),
        // It is still in its slot as it is launched: the chest has it then, not who picks it up.
        (ids::TRIDENT, 1, Use::Release, "launched", Store, ([NONE], 1, 0, 0)),
        (ids::TRIDENT, 1, Use::Release, "launched", Take, ([NONE], 0, 1, 0)),
        (ids::TRIDENT, 1, Use::Release, "launched", Cancel, ([("minecraft:trident", 1)], 0, 0, 0)),
    ];
    let (mut seen, mut want) = (Vec::new(), Vec::new());
    for (item, count, used, event, how, left) in cases {
        // The throttle of item uses is not what this is about.
        on(&mut server, WorldId(0), |w| {
            let level = w.level_mut();
            let at = soulshale_base::BlockPos::new(CHEST.x, CHEST.y, CHEST.z);
            level.set_block(at, blocks::STONE.default_state(), 0);
            level.set_block(at, blocks::CHEST.default_state(), 0);
            let p = level.entities.player_by_uuid(PLAYER).unwrap();
            let p = level.entities.player_mut(p).unwrap();
            p.game_mode = soulshale_config::GameMode::Survival;
            p.survival.food.food_level = 10;
            p.connection.guard.throttle = false;
            p.inventory.items = [const { Item::EMPTY }; 36];
            p.inventory
                .set(p.inventory.selected, Item::new(item.0, count));
            p.inventory.set(9, Item::new(ids::ARROW.0, 1));
            alone(level);
        });
        TOOK.store(0, Ordering::Relaxed);
        *ACT.lock().unwrap() = Some((event, how));
        use_item(&mut server, &inbound, used);
        server.step_once();
        let case = (item.name(), count, event, how);
        assert_eq!(*ACT.lock().unwrap(), None, "{case:?}: the event came");
        let now: Left = on(&mut server, WorldId(0), |w| {
            let entities = w.entities();
            let p = entities
                .player(entities.player_by_uuid(PLAYER).unwrap())
                .unwrap();
            let held = p.inventory.selected_item();
            let name = soulshale_game::item::item_id(held).name();
            let slot = if held.is_empty() {
                NONE
            } else {
                (name, held.count)
            };
            let at = soulshale_base::BlockPos::new(CHEST.x, CHEST.y, CHEST.z);
            let stored = soulshale_game::block::container_items(w.level(), at)
                .map_or(0, |items| items[0].count);
            let tridents = |&id: &_| {
                let e = entities.store.get(id);
                e.is_some_and(|e| e.kind() == entities_of::TRIDENT)
                    && entities.missile(id).is_some_and(|d| d.pickup == 1)
            };
            let shot = entities.store.ids().filter(tridents).count();
            ([slot], stored, TOOK.load(Ordering::Relaxed), shot)
        });
        seen.push((case, now));
        want.push((case, left));
    }
    assert_eq!(seen, want);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// Riptide works in rain on land, and not in dry weather, while a plugin listens to the events
/// of a use.
#[test]
fn riptide_launches_in_rain_while_a_plugin_listens() {
    use soulshale_gamedata::GameData;
    use soulshale_gamedata::enchant::{Enchantment, Enchantments};
    if !own_process::is_own(
        module_path!(),
        "riptide_launches_in_rain_while_a_plugin_listens",
    ) {
        return;
    }
    let (dir, mut server, inbound) = joined("used-items-riptide");
    // The test server has no data packs, so no enchantments: Riptide III (id 0) as Vanilla has it.
    let effects = serde_json::json!({"slots": ["hand"], "effects": {
        "minecraft:trident_spin_attack_strength": {"type": "minecraft:add",
            "value": {"type": "minecraft:linear", "base": 1.5, "per_level_above_first": 0.75}}}});
    let riptide = Enchantment::parse("minecraft:riptide", &effects, &|_| None);
    let data = GameData {
        enchants: Enchantments::new(vec![riptide]),
        ..GameData::default()
    };
    on(&mut server, WorldId(0), |w| {
        w.level_mut().set_game_data(Some(Arc::new(data)));
        let entities = w.entities_mut();
        let p = entities.player_by_uuid(PLAYER).unwrap();
        let p = entities.player_mut(p).unwrap();
        p.game_mode = soulshale_config::GameMode::Survival;
        let mut trident = Item::new(soulshale_data::item::ids::TRIDENT.0, 1);
        soulshale_gamedata::enchant::set_crafting_enchantments(&mut trident, &[(0, 3)]);
        p.inventory.set(p.inventory.selected, trident);
    });
    let mut seen = Vec::new();
    for weather in ["weather clear", "weather rain"] {
        server.run_console_command(weather);
        // The rain level rises by 0.01 a tick; it rains above 0.2.
        for _ in 0..30 {
            server.step_once();
        }
        use_item(&mut server, &inbound, Use::Release);
        seen.push(on(&mut server, WorldId(0), |w| {
            let entities = w.entities();
            let p = entities.player_by_uuid(PLAYER).unwrap();
            let p = entities.player(p).unwrap();
            let wear = soulshale_game::item::damage(p.inventory.selected_item());
            (wear, p.survival.spin_attack.is_some())
        }));
    }
    assert_eq!(seen, [(0, false), (1, true)]);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
