//! Scheduled and tick functions act on the players of every world, there or here as in Vanilla, line
//! by line, with the worlds in turn and side by side.

use super::*;

const LINES: &str = r"execute as @a at @s run scoreboard players add as_at t 1
execute at @a run scoreboard players add at t 1
execute as Visitor at @s run scoreboard players add name t 1
execute at 00000000-0000-0000-0000-000000002646 run scoreboard players add uuid t 1
execute as @a at @s as @a at @s run scoreboard players add nested t 1
execute as @a at @s[tag=yes] run scoreboard players add tagged t 1
execute as @a at @s[tag=no] run scoreboard players add wrong t 1
execute as @a at @s if entity @s[tag=yes,distance=..1] run scoreboard players add near t 1
execute as @a at @s unless entity @s[tag=yes] run scoreboard players add wrong t 1
execute as @a at @s if score @s gate matches 1 run scoreboard players add gated t 1
execute as @a at @s unless score @s gate matches 1 run scoreboard players add wrong t 1
scoreboard players set Visitor gate 0
execute as @a rotated as @s if dimension minecraft:overworld run scoreboard players add rotated t 1
execute as @a facing entity @s eyes if dimension minecraft:overworld run scoreboard players add facing t 1
execute as @a on vehicle if dimension minecraft:overworld run scoreboard players add vehicle t 1
execute as @a positioned as @s if dimension minecraft:overworld positioned ~ ~-19 ~ run setblock ~3 ~ ~ minecraft:gold_block
execute store result score stored t as @a at @s run data get entity @s Pos[1]
execute store result score returned t as @a at @s run function t:inner {n:7}
execute as @a at @s run item replace block 0 101 0 container.1 from entity @s hotbar.0
item replace entity @a hotbar.0 with minecraft:air
execute as @a positioned as @s run item replace block 0 101 0 container.2 from entity @s hotbar.1
item replace entity @a hotbar.1 with minecraft:air";
const INNER: &str = "$scoreboard players add inner t $(n)
return 5
scoreboard players add wrong t 1";
/// Each line sees what the one before did, also in another world. The player arrives after them.
const IN_TURN: &str = "execute as @a at @s run item replace block 0 101 0 container.1 from entity @s hotbar.0
execute in minecraft:overworld run tp Visitor 12 120 12
item replace entity @a hotbar.0 with minecraft:air
execute as @a at @s run item replace block 0 101 0 container.2 from entity @s hotbar.1
item replace entity @a hotbar.1 with minecraft:air
execute in minecraft:the_nether run data modify storage t:tmp v set from block 0 101 0 Items[{Slot:1b}]
execute in minecraft:the_nether run item replace block 0 101 0 container.1 with minecraft:air
execute in minecraft:the_nether run data modify block 0 101 0 Items append from storage t:tmp v";
/// The items lie there once: they are cleared before the player dies.
const DIES: &str =
    "execute as @a at @s run item replace block 0 101 0 container.1 from entity @s hotbar.0
item replace entity @a hotbar.0 with minecraft:air
execute as @a at @s run loot insert 0 101 0 kill @s
kill @a";
const TICKING: &str = "execute as @a at @s run scoreboard players add ticked t 1";
const RETURNS: &str = "execute as @a at @s run return run function t:inner {n:1}
scoreboard players add after t 1";

const SCORES: [(&str, Option<i32>); 15] = [
    ("as_at", Some(1)),
    ("at", Some(1)),
    ("name", Some(1)),
    ("uuid", Some(1)),
    ("nested", Some(1)),
    ("tagged", Some(1)),
    ("near", Some(1)),
    ("gated", Some(1)),
    ("rotated", Some(1)),
    ("facing", Some(1)),
    ("vehicle", Some(1)),
    ("stored", Some(120)),
    ("returned", Some(5)),
    ("inner", Some(7)),
    ("wrong", None),
];

fn start_targets(
    name: &str,
    parallel: bool,
) -> (PathBuf, Server, soulshale_protocol::InboundSender) {
    let files = [
        ("data/t/function/targets.mcfunction", LINES),
        ("data/t/function/inner.mcfunction", INNER),
        ("data/t/function/in_turn.mcfunction", IN_TURN),
        ("data/t/function/dies.mcfunction", DIES),
        ("data/t/function/returns.mcfunction", RETURNS),
        ("data/t/function/ticking.mcfunction", TICKING),
        (
            "data/minecraft/tags/function/tick.json",
            r#"{"values":["t:ticking"]}"#,
        ),
    ];
    let (dir, mut server, inbound) = start_across(name, parallel, &files);
    console(&mut server, "gamemode creative Visitor");
    console(&mut server, "tag Visitor add yes");
    (dir, server, inbound)
}

fn clear(server: &mut Server) {
    for line in [
        "scoreboard objectives remove t",
        "scoreboard objectives add gate dummy",
        "scoreboard objectives add t dummy",
        "scoreboard players set Visitor gate 1",
    ] {
        console(server, line);
    }
}

fn scores(server: &Server) -> Vec<(&'static str, Option<i32>)> {
    let board = server.global.systems.game.scoreboard();
    let value = |name| board.score(name, "t").map(|s| s.value);
    SCORES
        .iter()
        .map(|(name, _)| (*name, value(name)))
        .collect()
}

/// Runs the function as `/schedule` does, in the next tick.
pub(super) fn scheduled(server: &mut Server, function: &str) {
    console(server, &format!("schedule function {function} 1t"));
    server.step_once();
    settle(server);
}

fn score(server: &Server, name: &str) -> Option<i32> {
    let board = server.global.systems.game.scoreboard();
    board.score(name, "t").map(|s| s.value)
}

fn targets(name: &str, parallel: bool) {
    let (dir, mut server, _inbound) = start_targets(name, parallel);
    for (world, dimension, at) in [
        (HOME, "minecraft:overworld", "home"),
        (FAR, "minecraft:the_nether", "far"),
    ] {
        console(
            &mut server,
            &format!("execute in {dimension} run tp Visitor 0 120 0"),
        );
        step_until_there(&mut server, world);
        reset(&mut server);
        clear(&mut server);
        for line in [
            "summon minecraft:pig 0 120 0 {Tags:[\"seat\"],NoAI:1b,NoGravity:1b}",
            "ride Visitor mount @e[tag=seat,limit=1]",
        ] {
            console(&mut server, &format!("execute in {dimension} run {line}"));
        }
        console(
            &mut server,
            &format!("execute in {dimension} run tp @e[tag=seat] 0 120 0"),
        );
        scheduled(&mut server, "t:targets");
        assert_eq!(scores(&server), SCORES, "{name}: {at}");
        let gone = ["home player: 1 diamond", "home player: 5 oak_log"];
        let (chest, dirt) = (
            format!("{at} chest: 1 diamond"),
            format!("{at} player: 7 dirt"),
        );
        let more = [&chest, "home chest: 5 oak_log", "home 3 gold_block", &dirt];
        let gone = [gone[0], gone[1], "home player: 7 dirt"];
        assert_eq!(state(&mut server), expected(&gone, &more), "{name}: {at}");
        console(&mut server, "ride Visitor dismount");
        console(
            &mut server,
            &format!("execute in {dimension} run kill @e[tag=seat]"),
        );
        // The dead pig is gone before the next one.
        for _ in 0..25 {
            server.step_once();
        }
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn targets_of_other_worlds_in_turn_are_reached_once() {
    targets("targets-sequential", false);
}

#[test]
fn targets_of_other_worlds_side_by_side_are_reached_once() {
    targets("targets-parallel", true);
}

/// The player is in the Nether: what each function leaves, and how often it ran there.
fn lines(name: &str, parallel: bool) {
    let (dir, mut server, _inbound) = start_targets(name, parallel);
    let far = handle(&server.services(), FAR);
    go_now(&mut server, far);
    reset(&mut server);
    clear(&mut server);
    console(&mut server, "reload");
    let before = score(&server, "ticked").unwrap_or(0);
    let deadline = Instant::now() + WAIT;
    while score(&server, "ticked").unwrap_or(0) < before + 5 {
        assert!(Instant::now() < deadline, "{name}: the tick function runs");
        server.step_once();
    }

    scheduled(&mut server, "t:returns");
    assert_eq!(score(&server, "inner"), Some(1), "{name}");
    assert_eq!(score(&server, "after"), None, "{name}");

    scheduled(&mut server, "t:in_turn");
    step_until_there(&mut server, HOME);
    let gone = ["home player: 1 diamond", "home player: 5 oak_log"];
    let more = ["far chest: 1 diamond", "far chest: 5 oak_log"];
    assert_eq!(
        state(&mut server),
        expected(&gone, &more),
        "{name}: in turn"
    );

    go_now(&mut server, far);
    reset(&mut server);
    console(&mut server, "gamemode survival Visitor");
    on(&mut server, FAR, |w| {
        let entities = w.entities_mut();
        let id = entities.player_by_uuid(VISITOR).unwrap();
        let player = entities.player_mut(id).unwrap();
        player.connection.movement.mark_client_loaded();
        player.connection.movement.clear_changing_dimension();
    });
    scheduled(&mut server, "t:dies");
    let own = [
        "home player: 1 diamond",
        "home player: 5 oak_log",
        "home player: 7 dirt",
    ];
    let more = [
        "far chest: 1 diamond",
        "far item: 5 oak_log",
        "far item: 7 dirt",
    ];
    assert_eq!(state(&mut server), expected(&own, &more), "{name}: died");
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn lines_of_functions_with_worlds_in_turn_follow_each_other() {
    lines("lines-sequential", false);
}

#[test]
fn lines_of_functions_with_worlds_side_by_side_follow_each_other() {
    lines("lines-parallel", true);
}
