//! Commands that copy an item between a player and a block of two worlds, and functions that empty
//! the slot with the next line: the item is there once, with the worlds in turn and side by side.

use soulshale_base::BlockPos;
use soulshale_block::PosExt as _;
use soulshale_data::block::ids as blocks;
use soulshale_data::item::ids as items;
use soulshale_game::item::ItemStack;
use soulshale_game::level::BlockEntity;

use super::super::travel::on;
use super::*;

const VISITOR: u128 = 0x2646;
const CHEST: BlockPos = BlockPos::new(0, 101, 0);
const HOME: WorldId = WorldId(0);
const FAR: WorldId = WorldId(1);

/// Each copies and then empties; the overworld runs them.
const FUNCTIONS: [(&str, &str); 4] = [
    (
        "there",
        "execute in minecraft:the_nether run item replace block 0 101 0 container.0 from entity Visitor hotbar.0
item replace entity Visitor hotbar.0 with minecraft:air
execute in minecraft:the_nether positioned 0 101 0 run item replace block ~ ~ ~ container.1 from entity @a[limit=1] hotbar.1
item replace entity Visitor hotbar.1 with minecraft:air
execute in minecraft:the_nether run data modify block 0 101 0 Items append from entity Visitor Inventory[{Slot:2b}]
item replace entity Visitor hotbar.2 with minecraft:air",
    ),
    (
        "back",
        "execute in minecraft:the_nether run item replace entity Visitor hotbar.0 from block 0 101 0 container.0
execute in minecraft:the_nether run item replace block 0 101 0 container.0 with minecraft:air
execute in minecraft:the_nether run item replace entity Visitor hotbar.1 from block 0 101 0 container.1
execute in minecraft:the_nether run item replace block 0 101 0 container.1 with minecraft:air
execute in minecraft:the_nether run item replace entity Visitor hotbar.2 from block 0 101 0 container.2
execute in minecraft:the_nether run item replace block 0 101 0 container.2 with minecraft:air",
    ),
    // The player is in the other world, the block in the function's.
    (
        "home",
        "item replace block 0 101 0 container.0 from entity Visitor hotbar.0
item replace entity Visitor hotbar.0 with minecraft:air
execute as Visitor run item replace block 0 101 0 container.1 from entity @s hotbar.1
item replace entity Visitor hotbar.1 with minecraft:air
data modify block 0 101 0 Items append from entity Visitor Inventory[{Slot:2b}]
item replace entity Visitor hotbar.2 with minecraft:air",
    ),
    (
        "return",
        "item replace entity Visitor hotbar.0 from block 0 101 0 container.0
item replace block 0 101 0 container.0 with minecraft:air
item replace entity Visitor hotbar.1 from block 0 101 0 container.1
item replace block 0 101 0 container.1 with minecraft:air
item replace entity Visitor hotbar.2 from block 0 101 0 container.2
item replace block 0 101 0 container.2 with minecraft:air",
    ),
];

fn stacks() -> [ItemStack; 3] {
    [
        ItemStack::new(items::DIAMOND.0, 1),
        ItemStack::new(items::OAK_LOG.0, 5),
        ItemStack::new(items::DIRT.0, 7),
    ]
}

fn chest(server: &mut Server, world: WorldId) -> [ItemStack; 3] {
    on(server, world, |w| {
        match w.level_mut().block_entity_mut(CHEST) {
            Some(BlockEntity::Container(c)) => std::array::from_fn(|i| c.items[i].clone()),
            _ => panic!("the chest"),
        }
    })
}

fn hotbar(server: &mut Server, world: WorldId) -> [ItemStack; 3] {
    on(server, world, |w| {
        let entities = w.entities_mut();
        let id = entities.player_by_uuid(VISITOR).unwrap();
        let items = &entities.player(id).unwrap().inventory.items;
        std::array::from_fn(|i| items[i].clone())
    })
}

fn console(server: &mut Server, line: &str) {
    server.handle().console(line.to_owned());
    server.step_once();
}

/// Ticks until the player is in `world`, on whichever thread that is.
fn step_until_there(server: &mut Server, world: WorldId) {
    let deadline = Instant::now() + WAIT;
    while on(server, world, |w| {
        w.entities().player_by_uuid(VISITOR).is_none()
    }) {
        assert!(Instant::now() < deadline, "the player arrives");
        server.step_once();
    }
}

/// The server of a test: the data pack `files`, "Visitor" in the overworld, and an empty chest in
/// each world.
fn start_across(
    name: &str,
    parallel: bool,
    files: &[(&str, &str)],
) -> (PathBuf, Server, soulshale_protocol::InboundSender) {
    let dir = new_dir(name);
    let pack = dir.join("world/datapacks/t");
    let meta = r#"{"pack": {"description": "T", "min_format": 100, "max_format": 9999}}"#;
    for (file, text) in files.iter().copied().chain([("pack.mcmeta", meta)]) {
        let file = pack.join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }
    let toml = format!("[performance.tick]\nparallel-dimensions = {parallel}\n");
    let mut server = start_in(&dir, &toml);
    let inbound = server.join_unread("Visitor", VISITOR, None, 2);
    step_until_there(&mut server, HOME);
    for (world, dimension) in [(HOME, "overworld"), (FAR, "the_nether")] {
        console(
            &mut server,
            &format!("execute in minecraft:{dimension} run forceload add 0 0"),
        );
        let deadline = Instant::now() + WAIT;
        while !on(&mut server, world, |w| w.level_mut().is_loaded(CHEST)) {
            assert!(Instant::now() < deadline, "the chest's chunk loads");
            server.step_once();
        }
        on(&mut server, world, |w| {
            let level = w.level_mut();
            level.set_block(CHEST.above(), blocks::AIR.default_state(), 2);
            level.set_block(CHEST, blocks::CHEST.default_state(), 2);
        });
    }
    (dir, server, inbound)
}

fn fill_hotbar(server: &mut Server, world: WorldId) {
    on(server, world, |w| {
        let entities = w.entities_mut();
        let id = entities.player_by_uuid(VISITOR).unwrap();
        let inventory = &mut entities.player_mut(id).unwrap().inventory;
        inventory.items.fill(ItemStack::EMPTY);
        inventory.items[..3].clone_from_slice(&stacks());
    });
}

fn check(name: &str, parallel: bool) {
    let none = [ItemStack::EMPTY, ItemStack::EMPTY, ItemStack::EMPTY];
    let files = FUNCTIONS.map(|(f, lines)| (format!("data/t/function/{f}.mcfunction"), lines));
    let files: Vec<_> = files
        .iter()
        .map(|(f, lines)| (f.as_str(), *lines))
        .collect();
    let (dir, mut server, _inbound) = start_across(name, parallel, &files);
    fill_hotbar(&mut server, HOME);

    // The console has every world at hand.
    let copy = "execute in minecraft:the_nether run item replace block 0 101 0 container.0 \
                from entity Visitor hotbar.0";
    console(&mut server, copy);
    assert_eq!(chest(&mut server, FAR)[0], stacks()[0], "{name}: console");
    assert_eq!(hotbar(&mut server, HOME), stacks(), "{name}: only copied");

    let run = |server: &mut Server, function: &str, player: WorldId, block: WorldId, there| {
        console(server, &format!("schedule function t:{function} 1t"));
        let (full, empty) = (stacks(), none.clone());
        let (held, stored) = if there { (empty, full) } else { (full, empty) };
        let deadline = Instant::now() + WAIT;
        while (hotbar(server, player) != held || chest(server, block) != stored)
            && Instant::now() < deadline
        {
            server.step_once();
        }
        assert_eq!(hotbar(server, player), held, "{name}: {function}, player");
        assert_eq!(chest(server, block), stored, "{name}: {function}, chest");
    };
    run(&mut server, "there", HOME, FAR, true);
    run(&mut server, "back", HOME, FAR, false);

    console(
        &mut server,
        "execute in minecraft:the_nether run tp Visitor 0 110 0",
    );
    step_until_there(&mut server, FAR);
    run(&mut server, "home", FAR, HOME, true);
    run(&mut server, "return", FAR, HOME, false);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn items_copied_between_worlds_in_turn_are_there_once() {
    check("items-across-sequential", false);
}

#[test]
fn items_copied_between_worlds_side_by_side_are_there_once() {
    check("items-across-parallel", true);
}

#[path = "commands_across_worlds.rs"]
mod commands_across_worlds;
