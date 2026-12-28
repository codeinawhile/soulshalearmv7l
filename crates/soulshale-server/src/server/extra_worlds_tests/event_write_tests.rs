//! What a plugin writes in an event that runs inside one of its tasks: it is in the world before
//! the task goes on and before another thread gets the world, as on Paper.

use std::sync::{Mutex, mpsc};

use soulshale_abi::BlockPos;
use soulshale_plugin::{
    BlockState, Concurrent, ConcurrentPlugin, Ctx, ItemStack, Load, Owner, event, raw, scheduler,
};

use super::*;
use soulshale_plugin_host::GlobalWorlds as _;

const CHEST: BlockPos = BlockPos { x: 8, y: 80, z: 8 };
/// Farmland with the wheat that gets the bone meal.
const CROP: BlockPos = BlockPos { x: 4, y: 80, z: 4 };

/// The first slots of the chest as a task saw them: after the event, and at its end.
static SEEN: Mutex<Vec<Vec<String>>> = Mutex::new(Vec::new());

type Handler = fn(&Ctx<'_>, WorldHandle) -> soulshale_plugin::Result<()>;

/// What the event's handler does instead of filling the chest.
static HANDLER: Mutex<Option<Handler>> = Mutex::new(None);

/// What the handler of a second event does, which lends the acting player's inventory.
static SECOND: Mutex<Option<Handler>> = Mutex::new(None);

fn put(ctx: &Ctx<'_>, world: WorldHandle, slot: u32, item: &str) -> soulshale_plugin::Result<()> {
    let world = ctx.world(world);
    let stack = one(item)?;
    world.block_entity_at(CHEST).set_contents(slot, &[stack])
}

fn one(item: &str) -> soulshale_plugin::Result<ItemStack> {
    match item {
        "" => Ok(ItemStack::from_handle(soulshale_abi::item_stack::EMPTY)),
        item => ItemStack::of(item, 1),
    }
}

fn look(ctx: &Ctx<'_>, world: WorldHandle) -> soulshale_plugin::Result<()> {
    let slots = ctx.world(world).block_entity_at(CHEST).contents()?;
    let name = |s: &ItemStack| {
        if s.is_empty() {
            return Ok(String::new());
        }
        s.kind()?.name()
    };
    let slots: soulshale_plugin::Result<_> = slots.iter().take(3).map(name).collect();
    SEEN.lock().unwrap().push(slots?);
    Ok(())
}

struct Trader;

impl ConcurrentPlugin for Trader {
    fn load(load: &mut Load<Self, Concurrent>) -> soulshale_plugin::Result<Self> {
        load.on::<event::BlockFertilize>()
            .nested()
            .handle(|_, ctx, _| {
                let Owner::World(world) = ctx.owner()? else {
                    return Ok(());
                };
                let handler = *HANDLER.lock().unwrap();
                if let Some(handler) = handler {
                    return handler(ctx, world);
                }
                put(ctx, world, 0, "minecraft:gold_ingot")?;
                put(ctx, world, 1, "minecraft:emerald")?;
                put(ctx, world, 2, "minecraft:diamond")
            })?;
        load.on::<event::PlayerSwapHands>()
            .nested()
            .handle(|_, ctx, _| {
                let handler = *SECOND.lock().unwrap();
                match (handler, ctx.owner()?) {
                    (Some(handler), Owner::World(world)) => handler(ctx, world),
                    _ => Ok(()),
                }
            })?;
        Ok(Self)
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Trader>>()
}

/// The task: it puts bone meal on wheat, whose event fills the chest, then it (or a thread it
/// waits for) writes the chest's first slot.
fn task(ctx: &Ctx<'_>, world: WorldHandle, thread: bool) -> soulshale_plugin::Result<()> {
    let here = ctx.world(world);
    let chest = u32::from(soulshale_data::block::ids::CHEST.default_state().0);
    raw::chunks::load(ctx, world, 0, 0)?;
    here.set_block_quietly(CHEST, BlockState(0))?;
    here.set_block_quietly(CHEST, BlockState(chest))?;
    let farmland = soulshale_data::block::ids::FARMLAND.default_state();
    let wheat = soulshale_data::block::ids::WHEAT.default_state();
    here.set_block_quietly(CROP, BlockState(u32::from(farmland.0)))?;
    let above = BlockPos {
        y: CROP.y + 1,
        ..CROP
    };
    here.set_block_quietly(above, BlockState(u32::from(wheat.0)))?;
    assert!(raw::blocks::bone_meal(ctx, world, above, 1)?);
    if thread {
        let (done, wait) = mpsc::channel();
        scheduler::run_on(Owner::Background, 0, move |ctx| {
            put(ctx, world, 0, "minecraft:dirt")?;
            done.send(()).unwrap();
            Ok(())
        })?;
        wait.recv().unwrap();
    } else {
        look(ctx, world)?;
        put(ctx, world, 0, "minecraft:dirt")?;
    }
    look(ctx, world)
}

/// Turns the plugin on; the overworld.
fn trader(server: &mut Server) -> WorldHandle {
    let host = server.global.plugin.plugins.clone();
    let manifest = "id = \"trader\"\nname = \"trader\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"trader\"\n";
    host.load_linked(manifest, entry).expect("the plugin loads");
    let on = host.enable_linked("trader", &mut lent::LentWorlds::new(server));
    assert_eq!(on, soulshale_plugin_host::Switched::On { pack: false });
    // The SDK's hook logs panics in the plugin's name: this test's own would not be seen.
    drop(std::panic::take_hook());
    handle(&server.services(), WorldId(0))
}

/// The writes of the event are there when the task goes on, and what the task or another thread
/// writes over one of them drops none of the others.
#[test]
fn writes_of_an_event_inside_a_task_are_there_before_anybody_goes_on() {
    if !own_process::is_own(
        module_path!(),
        "writes_of_an_event_inside_a_task_are_there_before_anybody_goes_on",
    ) {
        return;
    }
    let (dir, mut server) = start("event-writes-in-tasks", "");
    let world = trader(&mut server);
    let of_event = [
        "minecraft:gold_ingot",
        "minecraft:emerald",
        "minecraft:diamond",
    ];
    let written = ["minecraft:dirt", "minecraft:emerald", "minecraft:diamond"];
    let (mut seen, mut want) = (Vec::new(), Vec::new());
    for owner in [Owner::World(world), Owner::Global] {
        for thread in [false, true] {
            scheduler::run_on(owner, 0, move |ctx| task(ctx, world, thread)).unwrap();
            for _ in 0..3 {
                server.step_once();
            }
            // A tick later nothing of it is lost.
            scheduler::run_on(owner, 0, move |ctx| look(ctx, world)).unwrap();
            server.step_once();
            let case = format!("{owner:?}, another thread writes: {thread}");
            seen.push((case.clone(), std::mem::take(&mut *SEEN.lock().unwrap())));
            let looks = if thread {
                vec![written, written]
            } else {
                vec![of_event, written, written]
            };
            let looks = looks.iter().map(|slots| slots.map(str::to_owned).to_vec());
            want.push((case, looks.collect::<Vec<_>>()));
        }
    }
    assert_eq!(seen, want);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

const GOLD: &str = "minecraft:gold_ingot";
const EMERALD: &str = "minecraft:emerald";
const DIRT: &str = "minecraft:dirt";

/// Drops a gold ingot beside the chest.
fn drop_gold(ctx: &Ctx<'_>, world: WorldHandle) -> soulshale_plugin::Result<()> {
    let at = soulshale_abi::Vec3 {
        x: 8.5,
        y: 82.0,
        z: 8.5,
    };
    let item = "{Item:{id:\"minecraft:gold_ingot\",count:1}}";
    let kind = soulshale_plugin::Key::of("minecraft:item")?;
    ctx.world(world).spawn(kind, at, 0.0, 0.0, item).map(drop)
}

/// The first slots of the chest, and how many items lie in the world.
type Left = ([&'static str; 3], usize);

/// What the test is about, what the chest holds, the handler, what the game makes of the first
/// slot after the event (`None`: it leaves it), and what is left then.
type Case = (
    &'static str,
    [&'static str; 3],
    Handler,
    Option<&'static str>,
    Left,
);

const CASES: [Case; 9] = [
    (
        "a menu drawn slot by slot",
        [GOLD, "", ""],
        |ctx, world| {
            put(ctx, world, 0, "minecraft:diamond")?;
            put(ctx, world, 1, EMERALD)?;
            put(ctx, world, 2, DIRT)
        },
        Some(""),
        (["", EMERALD, DIRT], 0),
    ),
    (
        "an item taken out and dropped",
        [GOLD, "", ""],
        |ctx, world| {
            put(ctx, world, 0, "")?;
            drop_gold(ctx, world)?;
            put(ctx, world, 2, DIRT)
        },
        Some(""),
        (["", "", DIRT], 0),
    ),
    (
        "an item dropped and taken out",
        [GOLD, "", ""],
        |ctx, world| {
            drop_gold(ctx, world)?;
            put(ctx, world, 0, "")?;
            put(ctx, world, 2, DIRT)
        },
        Some(""),
        (["", "", DIRT], 0),
    ),
    (
        "the same without the game",
        [GOLD, "", ""],
        |ctx, world| {
            drop_gold(ctx, world)?;
            put(ctx, world, 0, "")
        },
        None,
        (["", "", ""], 1),
    ),
    (
        "an item moved to where the game puts one",
        ["", GOLD, ""],
        |ctx, world| {
            put(ctx, world, 1, "")?;
            put(ctx, world, 0, GOLD)
        },
        Some(DIRT),
        ([DIRT, GOLD, ""], 0),
    ),
    (
        "two items swapped",
        [GOLD, EMERALD, ""],
        |ctx, world| {
            put(ctx, world, 0, EMERALD)?;
            put(ctx, world, 1, GOLD)
        },
        Some(""),
        (["", EMERALD, ""], 0),
    ),
    (
        "an item renamed on its way",
        [GOLD, "", ""],
        |ctx, world| {
            put(ctx, world, 0, "")?;
            let named = ItemStack::of(GOLD, 1)?;
            named.set_component("minecraft:custom_name", "\"Mine\"")?;
            let chest = ctx.world(world).block_entity_at(CHEST);
            chest.set_contents(1, &[named])
        },
        Some(""),
        (["", "", ""], 0),
    ),
    (
        "a slot written over again",
        [GOLD, "", ""],
        |ctx, world| {
            put(ctx, world, 0, EMERALD)?;
            put(ctx, world, 0, "")?;
            put(ctx, world, 1, EMERALD)
        },
        Some(DIRT),
        ([DIRT, "", ""], 0),
    ),
    (
        "one slot, then all of them",
        [GOLD, "", ""],
        |ctx, world| {
            put(ctx, world, 1, EMERALD)?;
            let all = [GOLD, EMERALD, DIRT].map(|item| ItemStack::of(item, 1));
            let all: Vec<ItemStack> = all.into_iter().collect::<Result<_, _>>()?;
            let chest = ctx.world(world).block_entity_at(CHEST);
            chest.set_contents(0, &all)
        },
        None,
        ([GOLD, EMERALD, DIRT], 0),
    ),
];

/// Where the game changes a slot after a handler wrote it, that write is dropped and only what
/// moves the same items goes with it: nothing exists twice, nothing is lost.
#[test]
fn a_slot_the_game_changes_drops_only_what_moves_its_items() {
    if !own_process::is_own(
        module_path!(),
        "a_slot_the_game_changes_drops_only_what_moves_its_items",
    ) {
        return;
    }
    let (dir, mut server) = start("event-writes-refused", "");
    let world = trader(&mut server);
    server.step_once();
    let (mut seen, mut want) = (Vec::new(), Vec::new());
    for (case, holds, handler, game, left) in CASES {
        scheduler::run_on(Owner::World(world), 0, move |ctx| {
            let chest = u32::from(soulshale_data::block::ids::CHEST.default_state().0);
            raw::chunks::set_ticket(ctx, world, 0, 0, true)?;
            raw::chunks::load(ctx, world, 0, 0)?;
            ctx.world(world)
                .set_block_quietly(CHEST, BlockState(chest))?;
            for (slot, item) in (0..).zip(holds) {
                put(ctx, world, slot, item)?;
            }
            Ok(())
        })
        .unwrap();
        server.step_once();
        *HANDLER.lock().unwrap() = Some(handler);
        travel::on(&mut server, WorldId(0), |w| {
            let (level, _) = w.level_and_frame();
            let pos = soulshale_base::BlockPos::new(CROP.x, CROP.y, CROP.z);
            let kind = soulshale_game::hooks::EventKind::BlockFertilize;
            soulshale_game::block::hook_events_fire(level, kind, |event| {
                soulshale_game::hooks::Event { pos, ..event }
            })
            .expect("the plugin listens");
        });
        if let Some(item) = game {
            // As the step goes on: past the queue of the plugins' writes.
            let slots = (0..).zip([item, holds[1], holds[2]]);
            let slots = slots.filter(|(_, item)| !item.is_empty());
            let items: Vec<String> = slots
                .map(|(slot, item): (u32, &str)| format!("{{Slot:{slot}b,id:\"{item}\",count:1}}"))
                .collect();
            let items = format!("{{Items:[{}]}}", items.join(","));
            let mut worlds = lent::LentWorlds::new(&mut server);
            worlds.lend();
            worlds.with_world(0, &mut |w| {
                soulshale_plugin_host::api::BlocksWrite::merge_entity_nbt(w, world, CHEST, &items)
                    .unwrap();
                status::OK
            });
        }
        *HANDLER.lock().unwrap() = None;
        server.step_once();
        scheduler::run_on(Owner::World(world), 0, move |ctx| look(ctx, world)).unwrap();
        server.step_once();
        let lying = travel::on(&mut server, WorldId(0), |w| {
            let entities = w.entities_mut();
            let ids: Vec<_> = entities.store.ids().collect();
            let ids = ids.into_iter().filter(|&id| entities.item(id).is_some());
            let ids: Vec<_> = ids.collect();
            for &id in &ids {
                assert!(entities.remove_by_plugin(id));
            }
            ids.len()
        });
        let slots = std::mem::take(&mut *SEEN.lock().unwrap());
        seen.push((case, slots, lying));
        want.push((case, vec![left.0.map(str::to_owned).to_vec()], left.1));
    }
    assert_eq!(seen, want);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

const PLAYER: u128 = 0x2387;

fn hold(ctx: &Ctx<'_>, item: &str) -> soulshale_plugin::Result<()> {
    let player = ctx.entity(Uuid::from_u128(PLAYER));
    player.set_slot("container.0", &one(item)?)
}

/// Notes what the player's first slot holds for the plugin, and gives its name.
fn held(ctx: &Ctx<'_>) -> soulshale_plugin::Result<String> {
    let stack = ctx.entity(Uuid::from_u128(PLAYER)).slot("container.0")?;
    let name = if stack.is_empty() {
        String::new()
    } else {
        stack.kind()?.name()?
    };
    SEEN.lock().unwrap().push(vec![name.clone()]);
    Ok(name)
}

fn spawn_pig(ctx: &Ctx<'_>, world: WorldHandle) -> soulshale_plugin::Result<()> {
    let at = soulshale_abi::Vec3 {
        x: 8.5,
        y: 82.0,
        z: 8.5,
    };
    let kind = soulshale_plugin::Key::of("minecraft:pig")?;
    ctx.world(world).spawn(kind, at, 0.0, 0.0, "").map(drop)
}

/// The gold in the player's hand goes into the chest.
fn store_gold(ctx: &Ctx<'_>, world: WorldHandle) -> soulshale_plugin::Result<()> {
    hold(ctx, "")?;
    put(ctx, world, 0, GOLD)
}

fn trade_gold(ctx: &Ctx<'_>, world: WorldHandle) -> soulshale_plugin::Result<()> {
    hold(ctx, EMERALD)?;
    put(ctx, world, 0, GOLD)
}

fn hold_emerald(ctx: &Ctx<'_>, _: WorldHandle) -> soulshale_plugin::Result<()> {
    held(ctx)?;
    hold(ctx, EMERALD)
}

fn store_held(ctx: &Ctx<'_>, world: WorldHandle) -> soulshale_plugin::Result<()> {
    let item = held(ctx)?;
    hold(ctx, "")?;
    put(ctx, world, 1, &item)
}

/// What the test is about, the handler of an event that lends the player's inventory read-only,
/// whether the game uses the item up after it, the handler of the next event of the same packet,
/// which lends it writable, what that one finds in the slot, and what is there at the end: in the
/// player's slot and in the chest.
type PlayerCase = (
    &'static str,
    Handler,
    bool,
    Handler,
    &'static str,
    (&'static str, [&'static str; 3]),
);

const PLAYER_CASES: [PlayerCase; 5] = [
    (
        "a slot emptied, then filled",
        store_gold,
        false,
        hold_emerald,
        "",
        (EMERALD, [GOLD, "", ""]),
    ),
    (
        "the same behind a write that waits for the whole world",
        |ctx, world| {
            spawn_pig(ctx, world)?;
            store_gold(ctx, world)
        },
        false,
        hold_emerald,
        "",
        (EMERALD, [GOLD, "", ""]),
    ),
    (
        "an item moved on",
        trade_gold,
        false,
        store_held,
        EMERALD,
        ("", [GOLD, EMERALD, ""]),
    ),
    (
        "the same behind a write that waits for the whole world",
        |ctx, world| {
            spawn_pig(ctx, world)?;
            trade_gold(ctx, world)
        },
        false,
        store_held,
        EMERALD,
        ("", [GOLD, EMERALD, ""]),
    ),
    (
        "an item the game used up in between",
        store_gold,
        true,
        hold_emerald,
        "",
        (EMERALD, ["", "", ""]),
    ),
];

/// A write to a slot of the player whose packet is handled does not pass an older one that waits:
/// the next event that lends the inventory finds it made, and no item is lost or there twice.
#[test]
fn writes_to_the_acting_players_slots_keep_their_order() {
    if !own_process::is_own(
        module_path!(),
        "writes_to_the_acting_players_slots_keep_their_order",
    ) {
        return;
    }
    let (dir, mut server) = start("event-writes-acting-player", "");
    let world = trader(&mut server);
    let _inbound = server.join_unread("Trader", PLAYER, None, 2);
    let deadline = Instant::now() + WAIT;
    while !travel::on(&mut server, WorldId(0), |w| {
        w.entities().player_by_uuid(PLAYER).is_some()
    }) {
        assert!(Instant::now() < deadline, "the player did not join");
        server.step_once();
    }
    let (mut seen, mut want) = (Vec::new(), Vec::new());
    for (case, first, used, second, finds, (slot, chest)) in PLAYER_CASES {
        scheduler::run_on(Owner::World(world), 0, move |ctx| {
            let chest = u32::from(soulshale_data::block::ids::CHEST.default_state().0);
            raw::chunks::set_ticket(ctx, world, 0, 0, true)?;
            raw::chunks::load(ctx, world, 0, 0)?;
            let here = ctx.world(world);
            here.set_block_quietly(CHEST, BlockState(chest))?;
            for slot in 0..3 {
                put(ctx, world, slot, "")?;
            }
            hold(ctx, GOLD)
        })
        .unwrap();
        server.step_once();
        *HANDLER.lock().unwrap() = Some(first);
        *SECOND.lock().unwrap() = Some(second);
        travel::on(&mut server, WorldId(0), |w| {
            use soulshale_game::hooks::{Event, EventKind, HookWorld, LentLevel};
            let (level, _) = w.level_and_frame();
            let id = level.entities.player_by_uuid(PLAYER).unwrap();
            let mut taken = level.entities.take_player(id).unwrap();
            taken.data.lend_to(level, id, |level| {
                let hooks = Arc::clone(level.hooks().unwrap());
                let mut event = Event::new(EventKind::BlockFertilize);
                hooks.event(HookWorld::of(level), &mut event);
                if used {
                    let inventory = level.entities.acting_inventory_mut(PLAYER).unwrap();
                    inventory.items[0] = soulshale_game::item::ItemStack::EMPTY;
                }
                let mut event = Event::new(EventKind::PlayerSwapHands);
                event.entity = PLAYER;
                hooks.event_level(&mut LentLevel::with_player(level), &mut event);
            });
            level.entities.return_player(taken);
        });
        *HANDLER.lock().unwrap() = None;
        *SECOND.lock().unwrap() = None;
        server.step_once();
        scheduler::run_on(Owner::World(world), 0, move |ctx| {
            held(ctx)?;
            look(ctx, world)
        })
        .unwrap();
        server.step_once();
        seen.push((case, std::mem::take(&mut *SEEN.lock().unwrap())));
        let chest = chest.map(str::to_owned).to_vec();
        let ends = [vec![finds.to_owned()], vec![slot.to_owned()], chest];
        want.push((case, ends.to_vec()));
    }
    assert_eq!(seen, want);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// The two names of the slot a handler moves the player's gold out of, and whether it empties the
/// slot by the first one.
static NAMES: Mutex<(&str, u32, bool)> = Mutex::new(("", 0, false));

/// The item of the player's slot by its name and by its number.
fn both_names(ctx: &Ctx<'_>, name: &str, slot: u32) -> soulshale_plugin::Result<Vec<String>> {
    let uuid = Uuid::from_u128(PLAYER);
    let all = ctx.player(uuid).all_slots()?;
    let slot = usize::try_from(slot).expect("small");
    let named = ctx.entity(uuid).slot(name)?;
    let item = |s: &ItemStack| {
        if s.is_empty() {
            return Ok(String::new());
        }
        s.kind()?.name()
    };
    Ok(vec![item(&named)?, item(&all[slot])?])
}

/// The gold goes into the chest, and an emerald into its slot by the slot's other name.
fn trade_by_two_names(ctx: &Ctx<'_>, world: WorldHandle) -> soulshale_plugin::Result<()> {
    let (name, slot, by_name) = *NAMES.lock().unwrap();
    let uuid = Uuid::from_u128(PLAYER);
    let write = |by_name: bool, item: &str| {
        if by_name {
            ctx.entity(uuid).set_slot(name, &one(item)?)
        } else {
            ctx.player(uuid).set_all_slots(slot, &[one(item)?])
        }
    };
    write(by_name, "")?;
    let seen = both_names(ctx, name, slot)?;
    SEEN.lock().unwrap().push(seen);
    put(ctx, world, 0, GOLD)?;
    write(!by_name, EMERALD)?;
    let seen = both_names(ctx, name, slot)?;
    SEEN.lock().unwrap().push(seen);
    Ok(())
}

/// What happens to the player between the handler and its writes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Meanwhile {
    Nothing,
    /// The game takes the gold out of the slot.
    Taken,
    /// The player disconnects.
    Left,
}

/// Removes the gold on the ground: how many items it was.
fn take_lying_gold(server: &mut Server) -> usize {
    travel::on(server, WorldId(0), |w| {
        let entities = w.entities_mut();
        let ids: Vec<_> = entities.store.ids().collect();
        let gold = ids.into_iter().filter(|&id| {
            let item = entities.item(id).map(|item| item.stack.item);
            item == Some(soulshale_data::item::ids::GOLD_INGOT.0) && entities.remove_by_plugin(id)
        });
        gold.count()
    })
}

/// A slot has two names: a handler that empties it by one of them does not find the item by the
/// other, and the item is there once whatever the game does before the writes apply.
#[test]
fn an_item_moved_by_two_names_of_its_slot_is_there_once() {
    use soulshale_game::inventory::PlayerInventory;
    use soulshale_game::item::ItemStack as Item;

    if !own_process::is_own(
        module_path!(),
        "an_item_moved_by_two_names_of_its_slot_is_there_once",
    ) {
        return;
    }
    let (dir, mut server) = start("event-writes-two-names", "");
    let world = trader(&mut server);
    let (mut seen, mut want) = (Vec::new(), Vec::new());
    let slots = [("enderchest.3", 49), ("player.cursor", 41)];
    let all = [Meanwhile::Nothing, Meanwhile::Taken, Meanwhile::Left];
    for (meanwhile, (name, slot), by_name) in all.into_iter().flat_map(|m| {
        let both = move |s| [(m, s, true), (m, s, false)];
        slots.into_iter().flat_map(both)
    }) {
        let inbound = server.join_unread("Trader", PLAYER, None, 2);
        server.step_until_held(WorldId(0), PLAYER);
        scheduler::run_on(Owner::World(world), 0, move |ctx| {
            let chest = u32::from(soulshale_data::block::ids::CHEST.default_state().0);
            raw::chunks::set_ticket(ctx, world, 0, 0, true)?;
            raw::chunks::load(ctx, world, 0, 0)?;
            let here = ctx.world(world);
            here.set_block_quietly(CHEST, BlockState(chest))?;
            (0..3).try_for_each(|slot| put(ctx, world, slot, ""))
        })
        .unwrap();
        server.step_once();
        let set = |inventory: &mut PlayerInventory, stack: Item| {
            if slot == 41 {
                *inventory.carried_mut() = stack;
            } else {
                inventory.ender_chest[3] = stack;
            }
        };
        let gold = Item::new(soulshale_data::item::ids::GOLD_INGOT.0, 1);
        *NAMES.lock().unwrap() = (name, slot, by_name);
        *HANDLER.lock().unwrap() = Some(trade_by_two_names);
        travel::on(&mut server, WorldId(0), |w| {
            let (level, _) = w.level_and_frame();
            let id = level.entities.player_by_uuid(PLAYER).unwrap();
            let player = level.entities.player_mut(id).unwrap();
            player.inventory.items = [const { Item::EMPTY }; 36];
            set(&mut player.inventory, gold);
            let kind = soulshale_game::hooks::EventKind::BlockFertilize;
            soulshale_game::block::hook_events_fire(level, kind, |event| event)
                .expect("the plugin listens");
            let player = level.entities.player_mut(id).unwrap();
            if meanwhile == Meanwhile::Taken {
                set(&mut player.inventory, Item::EMPTY);
            }
        });
        *HANDLER.lock().unwrap() = None;
        let connected = (meanwhile != Meanwhile::Left).then_some(inbound);
        server.step_once();
        let case = (meanwhile, name, by_name);
        let read = std::mem::take(&mut *SEEN.lock().unwrap());
        let both = |item: &str| vec![item.to_owned(), item.to_owned()];
        assert_eq!(read, [both(""), both(EMERALD)], "{case:?}");
        if connected.is_some() {
            scheduler::run_on(Owner::World(world), 0, move |ctx| {
                let there = both_names(ctx, name, slot)?;
                SEEN.lock().unwrap().push(there);
                look(ctx, world)
            })
            .unwrap();
            server.step_once();
            let there = match meanwhile {
                Meanwhile::Nothing => [EMERALD, GOLD],
                _ => ["", ""],
            };
            let chest = vec![there[1].to_owned(), String::new(), String::new()];
            seen.push((case, std::mem::take(&mut *SEEN.lock().unwrap())));
            want.push((case, vec![both(there[0]), chest]));
        }
        drop(connected);
        let deadline = Instant::now() + WAIT;
        while server.holds_player(WorldId(0), PLAYER) {
            assert!(Instant::now() < deadline, "the player did not leave");
            server.step_once();
        }
        // The cursor of a player that leaves falls to the ground. The save can take more of these
        // unthrottled ticks than an item lies there before it despawns.
        let mut lying = take_lying_gold(&mut server);
        while !server.player_store.on_disk(PLAYER) {
            assert!(Instant::now() < deadline, "the player is not saved");
            server.step_once();
        }
        lying += take_lying_gold(&mut server);
        if meanwhile == Meanwhile::Left {
            scheduler::run_on(Owner::World(world), 0, move |ctx| look(ctx, world)).unwrap();
            server.step_once();
            let data = server.player_store.load(PLAYER).unwrap().unwrap();
            let left = PlayerInventory::load(&data.other);
            let gold = |s: &&Item| s.item == soulshale_data::item::ids::GOLD_INGOT.0;
            let kept = left.items.iter().chain(&left.ender_chest);
            let kept = kept.filter(gold).count();
            let chest = std::mem::take(&mut *SEEN.lock().unwrap());
            let stored = chest[0].iter().filter(|s| *s == GOLD).count();
            assert_eq!(
                kept + lying + stored,
                1,
                "{case:?}: {kept} {lying} {chest:?}"
            );
        }
    }
    assert_eq!(seen, want);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// Brings a cow with `UUID` 5 back as a plugin's spawn consumer that loads a saved mob's data into
/// the new one: what it finds of it, or why the server refused.
fn bring_back(ctx: &Ctx<'_>, world: WorldHandle) -> soulshale_plugin::Result<Vec<String>> {
    use soulshale_abi::entities::prop;
    let kind = soulshale_plugin::Key::of("minecraft:cow")?;
    let pos = Vec3 {
        x: 8.5,
        y: 90.0,
        z: 8.5,
    };
    let draft = raw::entities::prepare_mob(ctx, world, kind.raw(), pos)?;
    let nbt = r#"{UUID:[I;0,0,0,5],Health:5.0f,PersistenceRequired:1b,equipment:{head:{id:"minecraft:stone",count:1}},attributes:[{id:"minecraft:max_health",base:30.0d}]}"#;
    let cow = match ctx
        .world(world)
        .spawn_prepared(draft, kind, pos, 0.0, 0.0, nbt)
    {
        Ok(cow) => cow,
        Err(e) => return Ok(vec![e.to_string()]),
    };
    let number = |p| raw::entities::get(ctx, cow, p).map(|v| v.f.to_string());
    Ok(vec![
        cow.to_u128().to_string(),
        number(prop::HEALTH)?,
        number(prop::MAX_HEALTH)?,
    ])
}

/// A prepared mob takes the health, attributes and equipment of the data given last (Prism's rollback
/// of a killed mob); the same mob a second time is refused with the reason.
#[test]
fn a_prepared_mob_takes_the_data_of_a_saved_one() {
    if !own_process::is_own(
        module_path!(),
        "a_prepared_mob_takes_the_data_of_a_saved_one",
    ) {
        return;
    }
    let (dir, mut server) = start("prepared-saved-mob", "");
    let world = trader(&mut server);
    scheduler::run_on(Owner::World(world), 0, move |ctx| {
        raw::chunks::set_ticket(ctx, world, 0, 0, true)?;
        raw::chunks::load(ctx, world, 0, 0)?;
        let both = vec![bring_back(ctx, world)?, bring_back(ctx, world)?];
        *SEEN.lock().unwrap() = both;
        Ok(())
    })
    .unwrap();
    server.step_once();
    let seen = std::mem::take(&mut *SEEN.lock().unwrap());
    assert_eq!(seen[0], ["5", "5", "30"]);
    assert!(
        seen[1][0].contains("commands.summon.failed.uuid"),
        "{seen:?}"
    );
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
