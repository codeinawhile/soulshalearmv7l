//! What Rust plugins make of the item a hopper or dropper moves and of the result of a crafter.
//! The second handler reads what the first one set, whose own stack is released by then.

use std::sync::Mutex;

use soulshale_block::PosExt;
use soulshale_data::block::ids as blocks;
use soulshale_data::block::property::FACING;
use soulshale_data::item::ids as items;
use soulshale_game::hooks::EventKind;
use soulshale_game::item::ItemStack as Item;
use soulshale_game::level::BlockEntity;
use soulshale_plugin::prelude::*;
use soulshale_plugin::{Concurrent, ConcurrentPlugin, abi, event};

use super::player_commands::with_plugin;
use super::*;

/// What the first handler does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Nothing,
    /// Sets three stones.
    Replace,
    /// Sets three stones besides the item of a dropper, as `setItem` of a Java plugin.
    Add,
    Empty,
    Cancel,
}

const ACTS: [Act; 5] = [
    Act::Nothing,
    Act::Replace,
    Act::Add,
    Act::Empty,
    Act::Cancel,
];
const HOPPER: soulshale_base::BlockPos = soulshale_base::BlockPos::new(4, 200, 4);
const DROPPER: soulshale_base::BlockPos = soulshale_base::BlockPos::new(8, 200, 4);

static ACT: Mutex<Act> = Mutex::new(Act::Nothing);
/// The count the second handler read, 0 for no item.
static READ: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// What the first handler sets: `None` leaves the item.
fn change() -> Result<Option<Vec<ItemStack>>> {
    Ok(match *ACT.lock().unwrap() {
        Act::Nothing | Act::Cancel => None,
        Act::Replace | Act::Add => Some(vec![ItemStack::of("minecraft:stone", 3)?]),
        Act::Empty => Some(Vec::new()),
    })
}

fn handles(stacks: &[ItemStack]) -> Vec<abi::ItemStack> {
    stacks.iter().map(ItemStack::handle).collect()
}

fn read(item: event::ItemRef<'_>) -> Result<()> {
    let count = if item.is_empty() { 0 } else { item.count()? };
    READ.lock().unwrap().push(count);
    Ok(())
}

struct Handlers;

impl ConcurrentPlugin for Handlers {
    fn load(load: &mut Load<Self, Concurrent>) -> Result<Self> {
        load.on::<event::InventoryMoveItem>()
            .priority(Priority::LOW)
            .nested()
            .handle(|_, _, e| {
                if let Some(stacks) = change()? {
                    e.set_item(&handles(&stacks));
                    if *ACT.lock().unwrap() == Act::Add {
                        e.set_takes_own(false);
                    }
                }
                e.set_cancelled(*ACT.lock().unwrap() == Act::Cancel);
                Ok(())
            })?;
        load.on::<event::InventoryMoveItem>()
            .nested()
            .handle(|_, _, e| read(e.item()))?;
        load.on::<event::CrafterCraft>()
            .priority(Priority::LOW)
            .handle(|_, _, e| {
                if let Some(stacks) = change()? {
                    e.set_result(&handles(&stacks));
                }
                e.set_cancelled(*ACT.lock().unwrap() == Act::Cancel);
                Ok(())
            })?;
        load.on::<event::CrafterCraft>()
            .handle(|_, _, e| read(e.result()))?;
        Ok(Self)
    }
}

extern "C" fn handlers() -> *const abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Handlers>>()
}

fn slots(entity: &mut BlockEntity) -> &mut [Item] {
    match entity {
        BlockEntity::Container(c) => &mut c.items,
        BlockEntity::Hopper(h) => &mut h.items,
        _ => panic!("a container"),
    }
}

/// `block` with five dirt over an empty chest.
fn place(
    server: &mut Server,
    at: soulshale_base::BlockPos,
    block: soulshale_data::block::BlockState,
) {
    travel::on(server, WorldId(0), |w| {
        let level = w.level_mut();
        for pos in [at, at.below()] {
            level.set_block(pos, blocks::AIR.default_state(), 2);
        }
        level.set_block(at.below(), blocks::CHEST.default_state(), 2);
        level.set_block(at, block, 2);
        let entity = level.block_entity_mut(at).unwrap();
        slots(entity)[0] = Item::new(items::DIRT.0, 5);
    });
}

/// The dirt left in the block at `at`, and the item and count in the chest below. Both are empty
/// afterwards: what they drop would go into the next hopper.
fn held(server: &mut Server, at: soulshale_base::BlockPos) -> (i32, Option<(u16, i32)>) {
    travel::on(server, WorldId(0), |w| {
        let level = w.level_mut();
        let left = slots(level.block_entity_mut(at).unwrap());
        let left = left.iter().map(|s| s.count).sum();
        let chest = slots(level.block_entity_mut(at.below()).unwrap());
        let mut full = chest.iter().filter(|s| !s.is_empty());
        let first = full.next().map(|s| (s.item, s.count));
        assert!(full.next().is_none());
        chest.fill(Item::EMPTY);
        slots(level.block_entity_mut(at).unwrap()).fill(Item::EMPTY);
        (left, first)
    })
}

#[test]
fn a_moved_item_is_replaced_emptied_or_stays() {
    if !own_process::is_own(module_path!(), "a_moved_item_is_replaced_emptied_or_stays") {
        return;
    }
    let (dir, mut server, _inbound) = with_plugin("moved-items", "handlers", handlers);
    let (dirt, stone) = (items::DIRT.0, items::STONE.0);
    for act in ACTS {
        *ACT.lock().unwrap() = act;
        let seen = match act {
            Act::Nothing | Act::Cancel => 1,
            Act::Replace | Act::Add => 3,
            Act::Empty => 0,
        };
        READ.lock().unwrap().clear();
        place(&mut server, HOPPER, blocks::HOPPER.default_state());
        server.step_once();
        assert_eq!(*READ.lock().unwrap(), [seen], "{act:?}: hopper");
        // The hopper gives one item for whatever goes in, nothing when cancelled.
        let expected = match act {
            Act::Nothing => (4, Some((dirt, 1))),
            Act::Replace | Act::Add => (4, Some((stone, 3))),
            Act::Empty => (4, None),
            Act::Cancel => (5, None),
        };
        assert_eq!(held(&mut server, HOPPER), expected, "{act:?}: hopper");
        travel::on(&mut server, WorldId(0), |w| {
            let level = w.level_mut();
            level.set_block(HOPPER, blocks::AIR.default_state(), 2);
        });

        READ.lock().unwrap().clear();
        let down = blocks::DROPPER.default_state();
        let down = down.set(FACING, soulshale_base::Direction::Down);
        place(&mut server, DROPPER, down);
        travel::on(&mut server, WorldId(0), |w| {
            assert!(soulshale_game::block::dispense_from(w.level_mut(), DROPPER));
        });
        assert_eq!(*READ.lock().unwrap(), [seen], "{act:?}: dropper");
        // The dropper gives one item as well, unless the plugin adds the stones to it.
        let expected = match act {
            Act::Nothing => (4, Some((dirt, 1))),
            Act::Replace => (4, Some((stone, 3))),
            Act::Add => (5, Some((stone, 3))),
            Act::Empty => (4, None),
            Act::Cancel => (5, None),
        };
        assert_eq!(held(&mut server, DROPPER), expected, "{act:?}: dropper");
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_crafters_result_is_replaced_emptied_or_cancelled() {
    if !own_process::is_own(
        module_path!(),
        "a_crafters_result_is_replaced_emptied_or_cancelled",
    ) {
        return;
    }
    let (dir, mut server, _inbound) = with_plugin("crafter-result", "handlers", handlers);
    let planks = Item::new(items::OAK_PLANKS.0, 4);
    for act in ACTS {
        *ACT.lock().unwrap() = act;
        let (seen, expected) = match act {
            Act::Nothing => (4, Some(planks.clone())),
            Act::Replace | Act::Add => (3, Some(Item::new(items::STONE.0, 3))),
            Act::Empty => (0, Some(Item::EMPTY)),
            Act::Cancel => (4, None),
        };
        // What the crafter does with it: `soulshale_game::block::machine_event_tests`.
        let result = travel::on(&mut server, WorldId(0), |w| {
            let level = w.level_mut();
            let hooks = level.hooks_for(EventKind::CrafterCraft).unwrap();
            let recipe = "minecraft:oak_planks";
            soulshale_game::inventory_events::crafter_craft(
                &*hooks,
                level,
                HOPPER,
                recipe,
                planks.clone(),
            )
        });
        assert_eq!(result, expected, "{act:?}");
        assert_eq!(
            std::mem::take(&mut *READ.lock().unwrap()),
            [seen],
            "{act:?}"
        );
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
