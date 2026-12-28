//! What a handler of an event set is what the ones after it read. A handler that reads the drops,
//! changes them and writes them back must neither bring back what another one took nor lose what
//! another one added.

use std::sync::Mutex;

use soulshale_game::item::ItemStack as Item;
use soulshale_plugin::prelude::*;
use soulshale_plugin::{BlockAction, BlockState, Concurrent, ConcurrentPlugin, abi, event};

use super::player_commands::{types, with_plugin};
use super::*;

/// What a handler does to the drops.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Nothing,
    /// Sets the list it read.
    WriteBack,
    TakeAll,
    /// Sets the list without its first stack.
    TakeFirst,
    /// Sets the list with [`EXTRA`] more.
    Add,
    /// Takes the first item entity still there out of `add`.
    Flag,
    /// Gives the first item entity still there [`CHANGED`] items.
    Entity,
    Cancel,
}

const ACTS: [Act; 8] = [
    Act::Nothing,
    Act::WriteBack,
    Act::TakeAll,
    Act::TakeFirst,
    Act::Add,
    Act::Flag,
    Act::Entity,
    Act::Cancel,
];
const EXTRA: u32 = 4;
const CHANGED: u32 = 5;

/// What the first two handlers do; the third only reads.
static ACT: Mutex<[Act; 2]> = Mutex::new([Act::Nothing; 2]);
/// The counts of the drops each handler read.
static READ: Mutex<Vec<Vec<u32>>> = Mutex::new(Vec::new());
/// The texts and drops the handlers of joins and deaths read.
static HEARD: Mutex<Vec<(String, Vec<u32>)>> = Mutex::new(Vec::new());

fn counts(drops: &[event::ItemRef<'_>]) -> Result<Vec<u32>> {
    drops.iter().map(event::ItemRef::count).collect()
}

/// The drops as a handler and the server should see them.
#[derive(Clone, Debug)]
struct Drops {
    counts: Vec<u32>,
    /// How many of them, from the first, have an item entity.
    entities: usize,
    cancelled: bool,
}

impl Drops {
    fn after(mut self, act: Act) -> Self {
        match act {
            Act::Nothing | Act::WriteBack => {}
            Act::TakeAll => self.counts.clear(),
            Act::TakeFirst if self.counts.is_empty() => {}
            Act::TakeFirst => drop(self.counts.remove(0)),
            Act::Add => self.counts.push(EXTRA),
            Act::Flag if self.entities > 0 => {
                self.counts.remove(0);
                self.entities -= 1;
            }
            Act::Entity if self.entities > 0 => self.counts[0] = CHANGED,
            Act::Flag | Act::Entity => {}
            Act::Cancel => self.cancelled = true,
        }
        self.entities = self.entities.min(self.counts.len());
        self
    }
}

fn act(act: Act, ctx: &Ctx<'_>, e: &mut event::BlockDropEvent<'_>) -> Result<()> {
    let drops = e.drops();
    READ.lock().unwrap().push(counts(&drops)?);
    let mut list: Vec<_> = drops.iter().map(event::ItemRef::handle).collect();
    let first = e.add().iter().position(|&add| add != 0);
    match act {
        Act::Nothing => {}
        Act::WriteBack => e.set_drops(&list),
        Act::TakeAll => e.set_drops(&[]),
        Act::TakeFirst => e.set_drops(list.get(1..).unwrap_or_default()),
        Act::Add => {
            let extra = ItemStack::of("minecraft:diamond", EXTRA)?;
            list.push(extra.handle());
            e.set_drops(&list);
        }
        Act::Flag => {
            if let Some(first) = first {
                e.add()[first] = 0;
            }
        }
        Act::Entity => {
            if let Some(first) = first {
                let changed = ItemStack::of("minecraft:dirt", CHANGED)?;
                ctx.entity(e.entities()[first])
                    .set_slot("contents", &changed)?;
            }
        }
        Act::Cancel => e.set_cancelled(true),
    }
    Ok(())
}

/// Breaks a barrel with one dirt, two logs and three stones above the player (without the
/// game's data only contents drop).
fn break_barrel(ctx: &Ctx<'_>, player: Uuid) -> Result<()> {
    let at = ctx.entity(player).location()?;
    let pos = soulshale_base::BlockPos::containing(at.pos.x, 200.0, at.pos.z);
    let (x, y, z) = (pos.x, pos.y, pos.z);
    let (world, pos) = (ctx.world(at.world), BlockPos { x, y, z });
    let barrel = soulshale_data::block::ids::BARREL.default_state().0;
    world.set_block_quietly(pos, BlockState(u32::from(barrel)))?;
    let contents = r#"{Items:[{Slot:0b,id:"minecraft:dirt",count:1},{Slot:1b,id:"minecraft:oak_log",count:2},{Slot:2b,id:"minecraft:stone",count:3}]}"#;
    world.merge_block_entity(pos, contents)?;
    let action = BlockAction::new(abi::blocks::block_action::BREAK_AS_PLAYER).target(player);
    world.block_entity_at(pos).act(&action).map(drop)
}

fn heard(message: &str, drops: &[event::ItemRef<'_>]) -> Result<()> {
    let heard = (message.to_owned(), counts(drops)?);
    HEARD.lock().unwrap().push(heard);
    Ok(())
}

struct Handlers;

impl ConcurrentPlugin for Handlers {
    fn load(load: &mut Load<Self, Concurrent>) -> Result<Self> {
        for (i, priority) in [Priority::LOW, Priority::HIGH].into_iter().enumerate() {
            load.on::<event::BlockDrop>()
                .priority(priority)
                .nested()
                .handle(move |_, ctx, e| {
                    let now = ACT.lock().unwrap()[i];
                    act(now, ctx, e)
                })?;
        }
        load.on::<event::BlockDrop>()
            .priority(Priority::MONITOR)
            .nested()
            .handle(|_, ctx, e| act(Act::Nothing, ctx, e))?;
        load.command(Command::literal("breaks").executes(|_, ctx, inv| {
            break_barrel(ctx, inv.player()?.uuid())?;
            Ok(1)
        }))?;

        load.on::<event::PlayerJoin>()
            .priority(Priority::LOW)
            .handle(|_, _, e| {
                match e.name() {
                    "Silent" => e.set_message(&Text::plain("")),
                    "Named" => e.set_message(&Text::plain("Changed")),
                    _ => {}
                }
                Ok(())
            })?;
        load.on::<event::PlayerJoin>()
            .handle(|_, _, e| heard(e.message(), &[]))?;
        load.on::<event::PlayerDeath>()
            .priority(Priority::LOW)
            .handle(|_, _, e| {
                match e.player().to_u128() {
                    KEEPS => e.set_keep_inventory(true),
                    LOSES => e.set_drops(&[]),
                    _ => {
                        let rest: Vec<_> =
                            e.drops()[1..].iter().map(event::ItemRef::handle).collect();
                        e.set_drops(&rest);
                    }
                }
                assert_eq!(e.screen_message(), "", "nobody set it yet");
                e.set_screen_message(&Text::plain("Screen"));
                e.set_message(&Text::plain("Changed"));
                Ok(())
            })?;
        load.on::<event::PlayerDeath>().handle(|_, _, e| {
            let drops = e.drops();
            heard(&format!("{} {}", e.message(), e.screen_message()), &drops)?;
            if e.player().to_u128() == LATE {
                // The first handler set the drops: they must not drop and stay.
                e.set_keep_inventory(true);
                return Ok(());
            }
            // Read, changed and written back.
            let list: Vec<_> = drops.iter().map(event::ItemRef::handle).collect();
            e.set_drops(&list);
            Ok(())
        })?;
        Ok(Self)
    }
}

extern "C" fn handlers() -> *const abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Handlers>>()
}

/// Takes the items lying in the overworld; their counts, sorted.
fn pick_up(server: &mut Server) -> Vec<u32> {
    travel::on(server, WorldId(0), |w| {
        let entities = w.entities_mut();
        let items: Vec<_> = entities.all_items().map(|(id, _)| id).collect();
        let count = |&id: &_| entities.item(id).unwrap().stack.count.cast_unsigned();
        let mut counts: Vec<_> = items.iter().map(count).collect();
        for id in items {
            assert!(entities.remove_by_plugin(id));
        }
        counts.sort_unstable();
        counts
    })
}

#[test]
fn drops_two_handlers_change_are_there_once() {
    if !own_process::is_own(module_path!(), "drops_two_handlers_change_are_there_once") {
        return;
    }
    let (dir, mut server, inbound) = with_plugin("later-drops", "handlers", handlers);
    // An operator's commands are no spam.
    server.run_console_command("op Customer");
    for first in ACTS {
        for second in ACTS {
            *ACT.lock().unwrap() = [first, second];
            types(&mut server, &inbound, "breaks");
            let start = Drops {
                counts: vec![1, 2, 3],
                entities: 3,
                cancelled: false,
            };
            let between = start.clone().after(first);
            let mut end = between.clone().after(second);
            let read = std::mem::take(&mut *READ.lock().unwrap());
            let expected = [&start, &between, &end].map(|d| d.counts.clone());
            assert_eq!(read, expected, "{first:?}, {second:?}: read");
            if end.cancelled {
                end.counts.clear();
            }
            end.counts.sort_unstable();
            assert_eq!(pick_up(&mut server), end.counts, "{first:?}, {second:?}");
        }
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

const KEEPS: u128 = 0x5411;
const LOSES: u128 = 0x5412;
const PARTLY: u128 = 0x5413;
const LATE: u128 = 0x5414;

#[test]
fn messages_and_death_drops_reach_the_next_handler() {
    if !own_process::is_own(
        module_path!(),
        "messages_and_death_drops_reach_the_next_handler",
    ) {
        return;
    }
    let (dir, mut server, _inbound) = with_plugin("later-messages", "handlers", handlers);
    let heard = || std::mem::take(&mut *HEARD.lock().unwrap());
    let mut joined = Vec::new();
    for (name, uuid) in [
        ("Silent", KEEPS),
        ("Named", LOSES),
        ("Other", PARTLY),
        ("OtherLate", LATE),
    ] {
        joined.push(server.join_unread(name, uuid, None, 2));
        server.step_until_held(WorldId(0), uuid);
        let heard = heard();
        assert_eq!(heard.len(), 1, "{name}");
        let message = &heard[0].0;
        match name {
            "Silent" => assert_eq!(message, ""),
            "Named" => assert!(message.contains("Changed"), "{message}"),
            _ => assert!(message.contains("Other"), "{message}"),
        }
    }
    let given = [
        soulshale_data::item::ids::DIRT,
        soulshale_data::item::ids::OAK_LOG,
        soulshale_data::item::ids::STONE,
    ];
    for (uuid, name, read, lying, kept) in [
        (KEEPS, "Silent", vec![], vec![], 6),
        (LOSES, "Named", vec![], vec![], 0),
        (PARTLY, "Other", vec![2, 3], vec![2, 3], 0),
        (LATE, "OtherLate", vec![2, 3], vec![], 6),
    ] {
        travel::on(&mut server, WorldId(0), |w| {
            let entities = w.entities_mut();
            let id = entities.player_by_uuid(uuid).unwrap();
            let player = entities.player_mut(id).unwrap();
            // A player is invulnerable until its client loaded the world.
            player.connection.movement.mark_client_loaded();
            for (slot, (item, count)) in given.iter().zip(1..).enumerate() {
                player.inventory.items[slot] = Item::new(item.0, count);
            }
        });
        server.run_console_command(&format!("kill {name}"));
        let heard = heard();
        assert_eq!(heard.len(), 1, "{name}");
        assert!(heard[0].0.contains("Changed"), "{name}: {}", heard[0].0);
        assert!(heard[0].0.contains("Screen"), "{name}: {}", heard[0].0);
        assert_eq!(heard[0].1, read, "{name}: read");
        assert_eq!(pick_up(&mut server), lying, "{name}: lying");
        let left: i32 = travel::on(&mut server, WorldId(0), |w| {
            let entities = w.entities_mut();
            let id = entities.player_by_uuid(uuid).unwrap();
            let items = &entities.player(id).unwrap().inventory.items;
            items.iter().map(|s| s.count).sum()
        });
        assert_eq!(left, kept, "{name}: kept");
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
