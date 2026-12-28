//! What Rust plugins make of the stacks an event hands them: read, replaced, changed in place,
//! released and kept. The game goes on with exactly those, and no handle is left.

use std::sync::Mutex;

use soulshale_data::item::ids as items;
use soulshale_game::hooks::{Event, EventKind, HookWorld, drops_out, event_item, event_items};
use soulshale_game::item::ItemStack as Item;
use soulshale_plugin::prelude::*;
use soulshale_plugin::{Concurrent, ConcurrentPlugin, abi, event, raw};
use soulshale_protocol::components::ids::DAMAGE;

use super::player_commands::with_plugin;
use super::*;

/// What the first handler does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Nothing,
    /// Sets three stones and a dirt.
    Replace,
    Empty,
    /// Sets a stack that is released already: changes nothing.
    ReplaceReleased,
    /// Makes the result handed over seven.
    InPlace,
    /// Releases the stack handed over.
    Release,
    /// Keeps a copy.
    Keep,
}

static ACT: Mutex<Act> = Mutex::new(Act::Nothing);
/// The counts the second handler read.
static READ: Mutex<Vec<u32>> = Mutex::new(Vec::new());
static KEPT: Mutex<Vec<ItemStack>> = Mutex::new(Vec::new());

fn chosen() -> Act {
    *ACT.lock().unwrap()
}

fn act(item: event::ItemRef<'_>) -> Result<()> {
    match chosen() {
        Act::InPlace => raw::items::set_count(item.handle(), 7),
        Act::Release => raw::items::release(item.handle()),
        Act::Keep => {
            KEPT.lock().unwrap().push(item.to_owned()?);
            Ok(())
        }
        _ => Ok(()),
    }
}

struct Handlers;

impl ConcurrentPlugin for Handlers {
    fn load(load: &mut Load<Self, Concurrent>) -> Result<Self> {
        load.on::<event::EntityDrops>()
            .priority(Priority::LOW)
            .handle(|_, _, e| {
                let stone = ItemStack::of("minecraft:stone", 3)?;
                let dirt = ItemStack::of("minecraft:dirt", 1)?;
                let new = [stone.handle(), dirt.handle()];
                match chosen() {
                    Act::Replace => e.set_drops(&new),
                    Act::Empty => e.set_drops(&[]),
                    Act::ReplaceReleased => {
                        drop(dirt);
                        e.set_drops(&new);
                    }
                    _ => act(e.drops()[0])?,
                }
                Ok(())
            })?;
        load.on::<event::EntityDrops>().handle(|_, _, e| {
            let counts = e.drops().into_iter().map(|d| d.count().unwrap_or(0));
            READ.lock().unwrap().extend(counts);
            Ok(())
        })?;
        load.on::<event::FurnaceSmelt>()
            .handle(|_, _, e| act(e.result()))?;
        load.on::<event::EntityPickupItem>().handle(|_, _, e| {
            READ.lock().unwrap().push(e.item().count()?);
            act(e.item())
        })?;
        Ok(Self)
    }
}

extern "C" fn handlers() -> *const abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Handlers>>()
}

/// The event after its handlers, and the counts they read.
fn fired(server: &mut Server, act: Act, mut event: Event) -> (Event, Vec<u32>) {
    *ACT.lock().unwrap() = act;
    READ.lock().unwrap().clear();
    let event = travel::on(server, WorldId(0), |w| {
        let level = w.level_mut();
        let hooks = level.hooks_for(event.kind).expect("a listener");
        hooks.event(HookWorld::of(level), &mut event);
        event
    });
    (event, READ.lock().unwrap().clone())
}

#[test]
fn stacks_go_to_plugins_and_back_once() {
    if !own_process::is_own(module_path!(), "stacks_go_to_plugins_and_back_once") {
        return;
    }
    let (dir, mut server, _inbound) = with_plugin("direct-stacks", "handlers", handlers);
    let stacks = server.global.plugin.item_stacks.clone();
    let before = stacks.held();
    let mut sword = Item::new(items::IRON_SWORD.0, 1);
    sword.set_component(DAMAGE, Box::new([5]));
    let arrows = Item::new(items::ARROW.0, 2);
    let (stone, dirt) = (Item::new(items::STONE.0, 3), Item::new(items::DIRT.0, 1));

    for (act, read, drops) in [
        (Act::Nothing, vec![1, 2], None),
        (Act::Replace, vec![3, 1], Some(vec![stone, dirt])),
        (Act::Empty, vec![], Some(vec![])),
        (Act::ReplaceReleased, vec![1, 2], None),
        // The list is set, not its stacks.
        (Act::InPlace, vec![7, 2], None),
        (Act::Release, vec![0, 2], None),
        (Act::Keep, vec![1, 2], None),
    ] {
        let event = Event {
            item: event_items([&sword, &Item::EMPTY, &arrows]),
            ..Event::new(EventKind::EntityDrops)
        };
        let (event, seen) = fired(&mut server, act, event);
        assert_eq!((seen, drops_out(&event)), (read, drops), "{act:?}: drops");
        assert_eq!(event.item[0], sword, "{act:?}");
        let kept = usize::from(act == Act::Keep);
        assert_eq!(stacks.held(), before + kept, "{act:?}: drops");
    }

    for (act, result) in [
        (Act::Nothing, None),
        (Act::InPlace, Some(Item::new(items::ARROW.0, 7))),
        (Act::Release, None),
    ] {
        let event = Event {
            item: event_item(&arrows),
            other_item: event_item(&sword),
            ..Event::new(EventKind::FurnaceSmelt)
        };
        let (event, _) = fired(&mut server, act, event);
        assert_eq!(event.new_item(), result, "{act:?}: smelting");
        assert_eq!(stacks.held(), before + 1, "{act:?}: smelting");
    }

    // The pickup only reads: what a handler makes of its stack stays out of the world.
    let event = Event {
        item: event_item(&arrows),
        ..Event::new(EventKind::EntityPickupItem)
    };
    let (event, seen) = fired(&mut server, Act::InPlace, event);
    assert_eq!((seen, event.new_item()), (vec![2], None));

    KEPT.lock().unwrap().clear();
    assert_eq!(stacks.held(), before);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
