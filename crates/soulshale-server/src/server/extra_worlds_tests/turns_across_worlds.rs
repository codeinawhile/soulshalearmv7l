//! Functions of players of several worlds share storages and scores: what one of them does never
//! mixes with what another one does at the same time or later.

use super::*;

const PUT: &str = r#"summon minecraft:item 0 102 0 {Tags:["new"],PickupDelay:200,Item:{id:"minecraft:stone",count:1}}
data modify entity @e[tag=new,limit=1] Item set from storage t:tmp v
tag @e remove new"#;
/// A pack hands each player's item on through one storage.
const HAND_ON: &str = r#"data modify storage t:tmp v set value {id:"minecraft:apple",count:1}
execute as @a at @s run function t:put
data modify storage t:tmp v set value {id:"minecraft:stick",count:1}
execute as @a at @s run function t:put"#;
/// The first line ends the function for the player.
const EITHER: &str = "execute as @a at @s run return run scoreboard players add either t 1
scoreboard players add either t 1";
const TICK: &str = r#"{"values":["t:both"]}"#;
const BOTH: &str = "scoreboard players add runs t 1
execute as Visitor at @s run function t:far
function t:home";

/// Sets a storage value and reads it back, often.
fn swaps(name: &str, value: u8) -> String {
    format!(
        "data modify storage t:tmp n set value {value}
execute unless data storage t:tmp {{n:{value}}} run scoreboard players add {name} t 1
"
    )
    .repeat(500)
}

fn start_turns(name: &str) -> (PathBuf, Server, soulshale_protocol::InboundSender) {
    let (home, far) = (swaps("home", 1), swaps("far", 2));
    let files = [
        ("data/t/function/put.mcfunction", PUT),
        ("data/t/function/hand_on.mcfunction", HAND_ON),
        ("data/t/function/either.mcfunction", EITHER),
        ("data/t/function/both.mcfunction", BOTH),
        ("data/t/function/home.mcfunction", home.as_str()),
        ("data/t/function/far.mcfunction", far.as_str()),
        ("data/t/tags/function/both.json", TICK),
    ];
    let (dir, mut server, inbound) = start_across(name, true, &files);
    console(&mut server, "gamemode creative Visitor");
    console(
        &mut server,
        "execute in minecraft:the_nether run tp Visitor 0 110 0",
    );
    step_until_there(&mut server, FAR);
    reset(&mut server);
    console(&mut server, "scoreboard objectives add t dummy");
    (dir, server, inbound)
}

fn alone(server: &mut Server, line: &str) {
    let global = Arc::clone(&server.global);
    {
        let mut worlds = lent::LentWorlds::new(server);
        worlds.lend();
        run_alone(&mut worlds, &global, line);
    }
    settle(server);
}

fn score(server: &Server, name: &str) -> Option<i32> {
    let board = server.global.systems.game.scoreboard();
    board.score(name, "t").map(|s| s.value)
}

#[test]
fn an_item_in_a_shared_storage_goes_to_no_second_player() {
    let (dir, mut server, _inbound) = start_turns("turns-storage");
    alone(&mut server, "function t:hand_on");
    let state = state(&mut server);
    let sticks: Vec<_> = state.iter().filter(|s| s.ends_with("stick")).collect();
    assert!(
        sticks.is_empty() || sticks == ["far item: 1 stick"],
        "{state:#?}"
    );
    targets_across_worlds::scheduled(&mut server, "t:hand_on");
    let state = self::state(&mut server);
    for item in ["far item: 1 apple", "far item: 1 stick"] {
        assert_eq!(state.iter().filter(|s| *s == item).count(), 1, "{state:#?}");
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_line_that_returns_does_not_run_beside_the_lines_after_it() {
    let (dir, mut server, _inbound) = start_turns("turns-return");
    alone(&mut server, "function t:either");
    assert_eq!(score(&server, "either"), Some(1));
    targets_across_worlds::scheduled(&mut server, "t:either");
    assert_eq!(score(&server, "either"), Some(2));
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn functions_for_players_of_two_worlds_do_not_run_side_by_side() {
    let (dir, mut server, _inbound) = start_turns("turns-mixed");
    console(&mut server, "schedule function #t:both 1t");
    for _ in 0..40 {
        console(&mut server, "schedule function #t:both 1t");
        server.step_once();
    }
    settle(&mut server);
    let mixed = ["home", "far"].map(|n| score(&server, n));
    assert_eq!(mixed, [None, None]);
    assert!(score(&server, "runs") >= Some(39));
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
