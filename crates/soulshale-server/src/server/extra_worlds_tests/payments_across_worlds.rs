//! Tick functions that take something from tagged players in two worlds and pay for it, or hand an
//! item on through a shared storage: each player pays and gets once, with their own item.

use soulshale_protocol::Inbound;
use soulshale_protocol::packets::play::serverbound::ChatCommand;
use soulshale_protocol::sets::ServerboundPlay;

use super::*;

const NEIGHBOUR: u128 = 0x2674;
const ON_TICK: &str = "execute if score on gate matches 1 as @a[tag=pay] run function t:pay
execute as @a[tag=there] run function t:swap {from:0,to:8}
execute as @a[tag=back] run function t:swap {from:8,to:0}
tag @a remove there
tag @a remove back";
const PAY: &str = "execute store result score @s took run clear @s minecraft:diamond 1
execute if score @s took matches 1 run give @s minecraft:emerald 1
scoreboard players remove @s coins 1
scoreboard players add @s bought 1
tag @s remove pay";
const SWAP: &str = "$data modify storage t:tmp v set from entity @s Inventory[{Slot:$(from)b}]
$item replace entity @s hotbar.$(from) with minecraft:air
$data modify storage t:tmp v.to set value $(to)
function t:put_back with storage t:tmp v
data remove storage t:tmp v";
const PUT_BACK: &str = "$item replace entity @s hotbar.$(to) with $(id) $(count)";
/// What a player types: it pays the tagged players, and the tick function runs after it.
const TYPED: &str = "scoreboard players set on gate 1
execute as @a[tag=pay] run function t:reward";
const REWARD: &str = "give @s minecraft:emerald 1
scoreboard players remove @s coins 1
scoreboard players add @s bought 1
tag @s remove pay";
const FILES: [(&str, &str); 7] = [
    ("data/t/function/on_tick.mcfunction", ON_TICK),
    ("data/t/function/pay.mcfunction", PAY),
    ("data/t/function/swap.mcfunction", SWAP),
    ("data/t/function/put_back.mcfunction", PUT_BACK),
    ("data/t/function/typed.mcfunction", TYPED),
    ("data/t/function/reward.mcfunction", REWARD),
    (
        "data/minecraft/tags/function/tick.json",
        r#"{"values":["t:on_tick"]}"#,
    ),
];

/// The world, items with their slots, coins and purchases of both players.
fn holdings(server: &mut Server) -> Vec<String> {
    let mut all = Vec::new();
    for (name, uuid) in [("Visitor", VISITOR), ("Neighbour", NEIGHBOUR)] {
        for (world, at) in [(HOME, "home"), (FAR, "far")] {
            let held = on(server, world, |w| {
                let entities = w.entities();
                let id = entities.player_by_uuid(uuid)?;
                let items = entities.player(id)?.inventory.items.iter().enumerate();
                let held = items.filter(|(_, s)| !s.is_empty());
                Some(held.map(|(i, s)| format!("{i}: {}", stack(s))).collect())
            });
            let Some::<Vec<_>>(held) = held else {
                continue;
            };
            let board = server.global.systems.game.scoreboard();
            let [coins, bought] =
                ["coins", "bought"].map(|o| board.score(name, o).map_or(0, |s| s.value));
            all.push(format!(
                "{name} {at}, {coins} coins, {bought} bought, {}",
                held.join(", ")
            ));
        }
    }
    all
}

fn until_neighbour(server: &mut Server, world: WorldId) {
    let deadline = Instant::now() + WAIT;
    while on(server, world, |w| {
        w.entities().player_by_uuid(NEIGHBOUR).is_none()
    }) {
        assert!(Instant::now() < deadline, "the neighbour arrives");
        server.step_once();
    }
}

/// Queues the console's lines for one tick, then lets the tick functions run a few times.
fn round(server: &mut Server, lines: &[&str]) {
    for line in lines {
        server.handle().console((*line).to_owned());
    }
    for _ in 0..5 {
        server.step_once();
    }
    settle(server);
}

fn payments(name: &str, parallel: bool) {
    let (dir, mut server, _inbound) = start_across(name, parallel, &FILES);
    let inbound = server.join_unread("Neighbour", NEIGHBOUR, None, 2);
    until_neighbour(&mut server, HOME);
    for line in [
        "scoreboard objectives add gate dummy",
        "scoreboard objectives add took dummy",
        "scoreboard objectives add coins dummy",
        "scoreboard objectives add bought dummy",
        "gamemode creative @a",
        "op Neighbour",
        "tp Neighbour 12 120 12",
        "execute in minecraft:the_nether run tp Visitor 12 120 12",
    ] {
        console(&mut server, line);
    }
    step_until_there(&mut server, FAR);
    round(
        &mut server,
        &[
            "clear @a",
            "scoreboard players set @a coins 9",
            "scoreboard players set on gate 1",
            "item replace entity @a hotbar.4 with minecraft:diamond 5",
            "item replace entity Visitor hotbar.0 with minecraft:apple 3",
            "item replace entity Neighbour hotbar.0 with minecraft:stick 7",
        ],
    );

    round(&mut server, &["tag @a add pay", "tag @a add there"]);
    // `give` fills the first free slot: the tag for the payment comes first in the function.
    assert_eq!(
        holdings(&mut server),
        [
            "Visitor far, 8 coins, 1 bought, 1: 1 emerald, 4: 4 diamond, 8: 3 apple",
            "Neighbour home, 8 coins, 1 bought, 1: 1 emerald, 4: 4 diamond, 8: 7 stick",
        ],
        "{name}: paid"
    );

    // Both players change worlds in the tick that tags them again.
    round(
        &mut server,
        &[
            "tag @a add pay",
            "execute in minecraft:overworld run tp Visitor 12 120 12",
            "execute in minecraft:the_nether run tp Neighbour 12 120 12",
            "tag @a add back",
        ],
    );
    step_until_there(&mut server, HOME);
    until_neighbour(&mut server, FAR);
    round(&mut server, &[]);
    assert_eq!(
        holdings(&mut server),
        [
            "Visitor home, 7 coins, 2 bought, 0: 3 apple, 1: 2 emerald, 4: 3 diamond",
            "Neighbour far, 7 coins, 2 bought, 0: 7 stick, 1: 2 emerald, 4: 3 diamond",
        ],
        "{name}: moved and paid"
    );

    // A player pays the other world's player, then the tick function runs in the same tick.
    let typed = |server: &mut Server| {
        round(
            server,
            &["scoreboard players set on gate 0", "tag @a add pay"],
        );
        let command = "function t:typed".to_owned();
        let packet = ServerboundPlay::ChatCommand(ChatCommand { command });
        assert!(inbound.try_send(Inbound { seq: 0, packet }));
        round(server, &[]);
    };
    typed(&mut server);
    assert_eq!(
        holdings(&mut server),
        [
            "Visitor home, 6 coins, 3 bought, 0: 3 apple, 1: 3 emerald, 4: 3 diamond",
            "Neighbour far, 6 coins, 3 bought, 0: 7 stick, 1: 3 emerald, 4: 3 diamond",
        ],
        "{name}: typed"
    );

    // The same from the overworld, whose tick runs the functions.
    round(
        &mut server,
        &[
            "execute in minecraft:the_nether run tp Visitor 12 120 12",
            "execute in minecraft:overworld run tp Neighbour 12 120 12",
        ],
    );
    step_until_there(&mut server, FAR);
    until_neighbour(&mut server, HOME);
    typed(&mut server);
    assert_eq!(
        holdings(&mut server),
        [
            "Visitor far, 5 coins, 4 bought, 0: 3 apple, 1: 4 emerald, 4: 3 diamond",
            "Neighbour home, 5 coins, 4 bought, 0: 7 stick, 1: 4 emerald, 4: 3 diamond",
        ],
        "{name}: typed in the overworld"
    );

    // However many commands wait, all of them run before the functions.
    let frame = Arc::clone(&server.frame);
    {
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        for _ in 0..3000 {
            assert!(frame.run_held(FAR, |_| {}));
        }
        worlds.run_held_commands();
    }
    assert!(!server.global.held_commands.waiting(), "{name}: all ran");
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn players_of_worlds_in_turn_pay_and_get_once() {
    payments("payments-sequential", false);
}

#[test]
fn players_of_worlds_side_by_side_pay_and_get_once() {
    payments("payments-parallel", true);
}
