//! A plugin or a command takes items out of a player's slots, whatever else shows or uses them:
//! each item is there once afterwards, with the plugin or in the world.

use std::sync::Mutex;

use soulshale_abi::inventories::{Holder, holder};
use soulshale_abi::{BlockPos, item_stack};
use soulshale_data::item::ids;
use soulshale_game::item::ItemStack as Item;
use soulshale_plugin::prelude::*;
use soulshale_plugin::{Ctx, MenuTarget, Recipe, abi, event, raw};
use soulshale_protocol::packets::play::serverbound::{
    ContainerClick, ContainerClose, ContainerInput, HashedStack,
};
use soulshale_protocol::sets::ServerboundPlay;
use soulshale_protocol::{Inbound, InboundSender};

use super::player_commands::{PLAYER, types, with_plugin};
use super::travel::on;
use super::used_items::{Use, arrives, use_item};
use super::*;

/// Another player, who looks into the slots of the first.
pub(super) const OTHER: u128 = 0x540a;

/// How the plugin takes the diamond of a slot.
#[derive(Clone, Copy, Debug, PartialEq)]
enum How {
    /// By the name of the slot, once for each.
    Names(&'static [&'static str]),
    /// By the slot's number in the player's inventory.
    Number(u32),
    /// The cursor, as many times as it finds something there.
    Cursor(usize),
}

/// What the plugin does in the next event of a name, once.
static ACT: Mutex<Option<(&'static str, How)>> = Mutex::new(None);
/// The diamonds the plugin took.
static TOOK: Mutex<u32> = Mutex::new(0);

fn empty() -> ItemStack {
    ItemStack::from_handle(item_stack::EMPTY)
}

/// The diamonds of `stack`, which stay with the plugin.
fn keep(stack: &ItemStack) -> Result<()> {
    if !stack.is_empty() && stack.kind()? == Key::of("minecraft:diamond")? {
        *TOOK.lock().unwrap() += stack.count()?;
    }
    Ok(())
}

fn act(name: &'static str, ctx: &Ctx<'_>) -> Result<()> {
    let planned = ACT.lock().unwrap().take_if(|(event, _)| *event == name);
    let Some((_, how)) = planned else {
        return Ok(());
    };
    let uuid = Uuid::from_u128(PLAYER);
    match how {
        How::Names(names) => names.iter().try_for_each(|name| {
            let player = ctx.entity(uuid);
            keep(&player.slot(name)?)?;
            player.set_slot(name, &empty())
        }),
        How::Number(slot) => {
            let holder = Holder {
                size: abi::size_of::<Holder>(),
                kind: holder::ENTITY,
                entity: uuid,
                pos: BlockPos { x: 0, y: 0, z: 0 },
                world: ctx.entity(uuid).location()?.world,
                container: 0,
            };
            let mut stack = [item_stack::EMPTY];
            raw::inventories::slots(ctx, &holder, slot, &mut stack)?;
            keep(&ItemStack::from_handle(stack[0]))?;
            raw::inventories::set_slots(ctx, &holder, slot, &[item_stack::EMPTY])
        }
        How::Cursor(times) => (0..times).try_for_each(|_| {
            let player = ctx.player(uuid);
            keep(&player.menu().cursor()?)?;
            player.menu().set_cursor(&empty())
        }),
    }
}

struct Keeper;

impl Plugin for Keeper {
    fn load(load: &mut Load<Self>) -> Result<Self> {
        load.on::<event::PlayerItemConsume>()
            .handle(|_, ctx, _| act("consume", ctx))?;
        // With it the input runs where a click's handler reaches every player.
        load.on::<event::PlayerJoin>().handle(|_, _, _| Ok(()))?;
        load.on::<event::InventoryClick>()
            .handle(|_, ctx, _| act("click", ctx))?;
        // An event of the world, not of the player: what its handler writes waits.
        load.on::<event::BlockFertilize>()
            .handle(|_, ctx, _| act("fertilize", ctx))?;
        load.on::<event::InventoryClose>()
            .handle(|_, ctx, _| act("close", ctx))?;
        load.command(Command::literal("take").executes(|_, ctx, _| {
            act("command", ctx)?;
            Ok(1)
        }))?;
        load.command(Command::literal("recipe").executes(|_, _, _| {
            Recipe::shapeless(
                "minecraft:planks",
                ItemStack::of("minecraft:oak_planks", 4)?,
            )
            .ingredient("minecraft:oak_log")
            .add()?;
            Ok(1)
        }))?;
        load.command(Command::literal("grid").executes(|_, ctx, _| {
            let log = ItemStack::of("minecraft:oak_log", 1)?;
            ctx.entity(Uuid::from_u128(PLAYER))
                .set_slot("player.crafting.1", &log)?;
            Ok(1)
        }))?;
        load.command(Command::literal("chest").executes(|_, ctx, _| {
            let menu = Menu::chest(1, Text::plain("Chest"));
            ctx.player(Uuid::from_u128(PLAYER)).open(&menu)?;
            Ok(1)
        }))?;
        load.command(Command::literal("look").executes(|_, ctx, _| {
            let owner = Uuid::from_u128(PLAYER);
            let world = ctx.entity(owner).location()?.world;
            MenuTarget::player(world, owner).open(
                ctx,
                Uuid::from_u128(OTHER),
                &Text::plain("Inventory"),
            )?;
            Ok(1)
        }))?;
        Ok(Self)
    }
}

extern "C" fn entry() -> *const abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Keeper>>()
}

/// Two players and the plugin of a test.
pub(super) struct Test {
    dir: PathBuf,
    pub(super) server: Server,
    pub(super) player: InboundSender,
    other: InboundSender,
}

impl Test {
    pub(super) fn new(name: &str, entry: extern "C" fn() -> *const abi::PluginInfo) -> Test {
        let (dir, mut server, player) = with_plugin(name, "keeper", entry);
        arrives(&mut server, &player);
        let other = server.join_unread("Other", OTHER, None, 2);
        server.step_until_held(WorldId(0), OTHER);
        Test {
            dir,
            server,
            player,
            other,
        }
    }

    /// Runs `f` with the inventory of a player.
    pub(super) fn inventory<R>(
        &mut self,
        player: u128,
        f: impl FnOnce(&mut soulshale_game::inventory::PlayerInventory) -> R,
    ) -> R {
        on(&mut self.server, WorldId(0), |w| {
            let entities = w.entities_mut();
            let id = entities.player_by_uuid(player).unwrap();
            f(&mut entities.player_mut(id).unwrap().inventory)
        })
    }

    /// How many of an item are in the world: with both players and lying around.
    pub(super) fn count(&mut self, item: u16) -> i32 {
        let of = move |s: &Item| if s.item == item { s.count } else { 0 };
        let mut all = 0;
        for player in [PLAYER, OTHER] {
            all += self.inventory(player, |inventory| {
                let own = (0..=40).map(|i| of(inventory.get(i))).sum::<i32>();
                let more = inventory.craft.iter().chain(&inventory.ender_chest);
                own + more.map(of).sum::<i32>() + of(inventory.carried())
            });
        }
        let lying = on(&mut self.server, WorldId(0), |w| {
            let items = w.entities().all_items();
            items.map(|(_, i)| of(&i.stack)).sum::<i32>()
        });
        all + lying
    }

    /// The logs, the planks and how many of these the player's crafting result shows.
    fn crafting(&mut self) -> (i32, i32, i32) {
        let result = self.inventory(PLAYER, |i| {
            soulshale_game::menu::MenuSlots::item(i, 0).count
        });
        let logs = self.count(ids::OAK_LOG.0);
        (logs, self.count(ids::OAK_PLANKS.0), result)
    }

    fn sends(&mut self, other: bool, packet: ServerboundPlay) {
        let line = if other { &self.other } else { &self.player };
        assert!(line.try_send(Inbound { seq: 0, packet }));
        self.server.step_once();
    }

    fn open(&mut self, player: u128) -> i32 {
        self.inventory(player, |i| {
            i.container.as_ref().map_or(0, |m| m.state.container_id)
        })
    }

    /// A player clicks a slot of its open menu.
    pub(super) fn clicks(&mut self, other: bool, slot: i16) {
        let click = ContainerClick {
            container_id: self.open(if other { OTHER } else { PLAYER }),
            state_id: 0,
            slot,
            button: 0,
            input: ContainerInput::Pickup,
            changed: Vec::new(),
            carried: HashedStack { item: None },
        };
        self.sends(other, ServerboundPlay::ContainerClick(Box::new(click)));
    }

    pub(super) fn closes(&mut self) {
        let container_id = self.open(PLAYER);
        let close = ContainerClose { container_id };
        self.sends(false, ServerboundPlay::ContainerClose(close));
    }

    pub(super) fn command(&mut self, line: &str) {
        types(&mut self.server, &self.player, line);
    }

    fn console(&mut self, line: &str) {
        self.server.handle().console(line.to_owned());
        self.server.step_once();
    }

    /// The plugin takes the diamond in the next event of a name.
    fn plan(&mut self, event: &'static str, how: How) {
        *TOOK.lock().unwrap() = 0;
        assert_eq!(self.count(ids::DIAMOND.0), 1);
        *ACT.lock().unwrap() = Some((event, how));
    }

    /// The plugin has the only diamond.
    fn took(&mut self, case: &str) {
        self.server.step_once();
        assert_eq!(*ACT.lock().unwrap(), None, "{case}: the event came");
        let there = (*TOOK.lock().unwrap(), self.count(ids::DIAMOND.0));
        assert_eq!(there, (1, 0), "{case}");
    }

    pub(super) fn ends(self) {
        self.server.shutdown();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// A write to the crafting grid makes the result anew: the old one would hand out what is no
/// longer in the grid.
#[test]
fn the_crafting_result_goes_with_its_grid() {
    if !own_process::is_own(module_path!(), "the_crafting_result_goes_with_its_grid") {
        return;
    }
    let mut test = Test::new("taken-items-grid", entry);
    test.command("recipe");
    for taken in ["item", "clear", "plugin"] {
        test.command("grid");
        assert_eq!(test.crafting(), (1, 0, 4), "{taken}");
        match taken {
            "item" => test.console("item replace entity Customer player.crafting.1 with air"),
            "clear" => test.console("clear Customer oak_log"),
            _ => {
                *ACT.lock().unwrap() = Some(("click", How::Names(&["player.crafting.1"])));
            }
        }
        // The result is empty now.
        test.clicks(false, 0);
        assert_eq!(test.crafting(), (0, 0, 0), "{taken}");
    }
    test.ends();
}

/// A plugin takes an item out of the slot of a player that another one clicks in its menu.
#[test]
fn a_slot_another_player_clicks_is_empty_once_a_plugin_took_its_item() {
    if !own_process::is_own(
        module_path!(),
        "a_slot_another_player_clicks_is_empty_once_a_plugin_took_its_item",
    ) {
        return;
    }
    let mut test = Test::new("taken-items-shown", entry);
    for how in [
        How::Names(&["container.5"]),
        How::Names(&["hotbar.5"]),
        How::Number(5),
    ] {
        test.command("look");
        test.inventory(PLAYER, |inventory| {
            *inventory.get_mut(5).unwrap() = Item::new(ids::DIAMOND.0, 1);
        });
        test.plan("click", how);
        test.clicks(true, 5);
        test.took(&format!("{how:?}"));
    }
    test.ends();
}

/// The cursor is empty for every later reader once a plugin took its item, and nothing gives the
/// item back.
#[test]
fn the_cursor_is_empty_once_a_plugin_took_its_item() {
    if !own_process::is_own(
        module_path!(),
        "the_cursor_is_empty_once_a_plugin_took_its_item",
    ) {
        return;
    }
    let mut test = Test::new("taken-items-cursor", entry);
    for (event, how) in [
        ("command", How::Cursor(2)),
        ("click", How::Cursor(2)),
        ("close", How::Cursor(2)),
        ("click", How::Names(&["player.cursor"])),
        ("close", How::Names(&["player.cursor"])),
        ("consume", How::Cursor(2)),
    ] {
        if event != "consume" {
            test.command("chest");
        }
        test.inventory(PLAYER, |inventory| {
            *inventory.get_mut(0).unwrap() = Item::new(ids::BREAD.0, 8);
            *inventory.carried_mut() = Item::new(ids::DIAMOND.0, 1);
        });
        test.plan(event, how);
        match event {
            "command" => test.command("take"),
            "click" => test.clicks(false, 0),
            "consume" => use_item(&mut test.server, &test.player, Use::Finish),
            _ => {}
        }
        test.closes();
        test.took(&format!("{event} {how:?}"));
    }
    test.ends();
}

/// What a handler writes in an event of the world waits for the end of the step: until then the
/// item it took is gone for every reader, by any name of its slot.
#[test]
fn an_item_a_waiting_write_takes_is_gone_at_once() {
    if !own_process::is_own(
        module_path!(),
        "an_item_a_waiting_write_takes_is_gone_at_once",
    ) {
        return;
    }
    let mut test = Test::new("taken-items-waiting", entry);
    for (slot, how) in [
        (Some(5), How::Names(&["hotbar.5", "container.5"])),
        (Some(12), How::Names(&["container.12", "inventory.3"])),
        (None, How::Cursor(2)),
        (None, How::Names(&["player.cursor", "player.cursor"])),
    ] {
        test.inventory(PLAYER, |inventory| {
            let stack = match slot {
                Some(slot) => inventory.get_mut(slot).unwrap(),
                None => inventory.carried_mut(),
            };
            *stack = Item::new(ids::DIAMOND.0, 1);
        });
        test.plan("fertilize", how);
        on(&mut test.server, WorldId(0), |w| {
            let (level, _) = w.level_and_frame();
            let kind = soulshale_game::hooks::EventKind::BlockFertilize;
            soulshale_game::block::hook_events_fire(level, kind, |event| event)
                .expect("the plugin listens");
        });
        test.took(&format!("{how:?}"));
    }
    test.ends();
}
