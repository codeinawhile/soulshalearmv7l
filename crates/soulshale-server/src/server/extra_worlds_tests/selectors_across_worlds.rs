//! Selectors that ask about a player of another world: read there when that world is at hand, else
//! as it published the player, with the tags the running function changed. The functions of a tick,
//! of a load and of `/schedule` have every world at hand.

use super::*;

/// What a world that ticks beside the player's knows too.
const PUBLISHED: &str = "tag @a add sel
execute as @a[tag=sel] run scoreboard players add as t 1
execute as @a[tag=!sel] run scoreboard players add wrong t 1
execute as @a[tag=] run scoreboard players add wrong t 1
execute as @a if entity @s[tag=sel] run scoreboard players add own t 1
execute as @a unless entity @s[tag=sel] run scoreboard players add wrong t 1
execute unless entity @a[tag=sel] run scoreboard players add wrong t 1
execute store result score count t if entity @a[tag=sel,limit=1]
execute as @a[level=7] run scoreboard players add level t 1
execute as @a[level=8..] run scoreboard players add wrong t 1
execute as @a[x_rotation=40..50] run scoreboard players add rotation t 1
execute as @a[x_rotation=-10..10] run scoreboard players add wrong t 1
give @a[tag=sel] emerald 1
execute as @a[tag=sel] run tag @s remove sel
give @a[tag=sel] emerald 1
execute if entity @a[tag=sel] run scoreboard players add wrong t 1";
/// What only the player's world knows.
const THERE: &str = r#"execute as @a[nbt={SelectedItem:{id:"minecraft:diamond"}}] run scoreboard players add nbt t 1
execute as @a[nbt=!{SelectedItem:{id:"minecraft:diamond"}}] run scoreboard players add wrong t 1
execute as @a if entity @s[nbt={SelectedItem:{id:"minecraft:diamond"}}] run scoreboard players add nbt_own t 1
execute as @e[tag=mob] run scoreboard players add mob t 1
execute as 00000000-0000-0000-0000-000000002686 run scoreboard players add mob_uuid t 1
execute as @e[type=pig,nbt={Tags:["mob"]}] run scoreboard players add mob_nbt t 1
execute as @a[predicate=t:holds] run scoreboard players add predicate t 1
execute as @a[predicate=!t:holds] run scoreboard players add wrong t 1
execute as @a[predicate=!t:other] run scoreboard players add predicate_not t 1
execute as @a[predicate=t:other] run scoreboard players add wrong t 1
execute as @a[advancements={t:done=true}] run scoreboard players add advancement t 1
execute as @a[advancements={t:done=false}] run scoreboard players add wrong t 1
execute as @a[advancements={t:open=false}] run scoreboard players add advancement_not t 1
execute as @a[advancements={t:open=true}] run scoreboard players add wrong t 1"#;
/// Changes that no world has published when the next line asks.
const LIVE: &str = r#"xp set @a 9 levels
execute as @a[level=9] run scoreboard players add live t 1
execute as @a[level=7] run scoreboard players add wrong t 1
xp set @a 7 levels
rotate Visitor 90 -30
execute as @a[x_rotation=-35..-25,y_rotation=85..95] run scoreboard players add live t 1
execute as @a[x_rotation=40..50] run scoreboard players add wrong t 1
rotate Visitor 0 45
item replace entity @a hotbar.0 with minecraft:stick
execute as @a[nbt={SelectedItem:{id:"minecraft:stick"}}] run scoreboard players add live t 1
execute as @a[predicate=!t:holds] run scoreboard players add live t 1
execute as @a[predicate=t:holds] run scoreboard players add wrong t 1
item replace entity @a hotbar.0 with minecraft:diamond
tag @e[tag=mob] add new
execute as @e[tag=new] run scoreboard players add live t 1
execute as @e[type=pig,tag=!new] run scoreboard players add wrong t 1
tag @e[tag=mob] remove new
execute as @e[tag=new] run scoreboard players add wrong t 1"#;
const LIVE_LINES: i32 = 5;
const ALL: &str = "function t:published
function t:there
function t:live";
const ON_TICK: &str = "execute if score tick gate matches 1 run function t:all
scoreboard players set tick gate 0";
const ON_LOAD: &str = "execute if score load gate matches 1 run function t:all
scoreboard players set load gate 0";
const HOLDS: &str = r#"{"type":"minecraft:entity_properties","entity":"this","predicate":{
    "equipment":{"mainhand":{"items":"minecraft:diamond"}}}}"#;
const OTHER: &str = r#"{"type":"minecraft:entity_properties","entity":"this","predicate":{
    "equipment":{"mainhand":{"items":"minecraft:apple"}}}}"#;
const ADVANCEMENT: &str = r#"{"criteria":{"c":{"trigger":"minecraft:impossible"}}}"#;
const FILES: [(&str, &str); 14] = [
    ("data/t/function/live.mcfunction", LIVE),
    ("data/t/function/all.mcfunction", ALL),
    ("data/t/function/on_tick.mcfunction", ON_TICK),
    ("data/t/function/on_load.mcfunction", ON_LOAD),
    (
        "data/minecraft/tags/function/tick.json",
        r#"{"values":["t:on_tick"]}"#,
    ),
    (
        "data/minecraft/tags/function/load.json",
        r#"{"values":["t:on_load"]}"#,
    ),
    ("data/t/predicate/holds.json", HOLDS),
    ("data/t/predicate/other.json", OTHER),
    ("data/t/advancement/done.json", ADVANCEMENT),
    ("data/t/advancement/open.json", ADVANCEMENT),
    ("data/t/function/published.mcfunction", PUBLISHED),
    ("data/t/function/there.mcfunction", THERE),
    (
        "data/t/function/pay.mcfunction",
        "execute as @a[tag=pay] run function t:paid",
    ),
    (
        "data/t/function/paid.mcfunction",
        "give @s emerald 1\ntag @s remove pay",
    ),
];

const SCORES: [(&str, i32); 5] = [
    ("as", 1),
    ("own", 1),
    ("count", 1),
    ("level", 1),
    ("rotation", 1),
];
const THERE_SCORES: [(&str, i32); 9] = [
    ("nbt", 1),
    ("nbt_own", 1),
    ("mob", 1),
    ("mob_uuid", 1),
    ("mob_nbt", 1),
    ("predicate", 1),
    ("predicate_not", 1),
    ("advancement", 1),
    ("advancement_not", 1),
];

fn prepare(server: &mut Server) {
    reset(server);
    for line in [
        "scoreboard objectives remove t",
        "scoreboard objectives add t dummy",
        "xp set Visitor 7 levels",
    ] {
        console(server, line);
    }
    // The end of a tick publishes the level.
    server.step_once();
}

fn check(server: &Server, name: &str, there: bool) {
    let far = THERE_SCORES.iter().map(|&(n, v)| (n, there.then_some(v)));
    let right = SCORES.iter().map(|&(n, v)| (n, Some(v))).chain(far);
    let right: Vec<_> = right.chain([("wrong", None)]).collect();
    let now: Vec<_> = right
        .iter()
        .map(|&(n, _)| (n, score(server, n, "t")))
        .collect();
    assert_eq!(now, right, "{name}");
}

fn score(server: &Server, name: &str, objective: &str) -> Option<i32> {
    let board = server.global.systems.game.scoreboard();
    board.score(name, objective).map(|s| s.value)
}

fn emeralds(server: &mut Server) -> Vec<String> {
    let mut found = state(server);
    found.retain(|s| s.contains("player") && s.contains("emerald"));
    found
}

fn selectors(name: &str, parallel: bool) {
    let (dir, mut server, _inbound) = start_across(name, parallel, &FILES);
    load_loot(&dir, &mut server, "t:all");
    console(&mut server, "scoreboard objectives add gate dummy");
    console(&mut server, "advancement grant Visitor only t:done");
    console(&mut server, "gamemode creative Visitor");
    let global = Arc::clone(&server.global);
    console(
        &mut server,
        "execute in minecraft:the_nether run tp Visitor 0 120 0 0 45",
    );
    step_until_there(&mut server, FAR);
    console(
        &mut server,
        "execute in minecraft:the_nether run summon pig 0 120 0 {Tags:[\"mob\"],NoAI:1b,NoGravity:1b,UUID:[I;0,0,0,9862]}",
    );
    let once = ["far player: 1 emerald"];

    prepare(&mut server);
    {
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        run_alone(&mut worlds, &global, "function t:published");
        run_alone(&mut worlds, &global, "function t:there");
    }
    settle(&mut server);
    check(&server, &format!("{name}, not at hand"), false);
    assert_eq!(emeralds(&mut server), once, "{name}, not at hand");

    prepare(&mut server);
    console(&mut server, "function t:published");
    console(&mut server, "function t:there");
    settle(&mut server);
    check(&server, &format!("{name}, at hand"), true);
    assert_eq!(emeralds(&mut server), once, "{name}, at hand");

    for by in ["schedule", "tick", "load"] {
        prepare(&mut server);
        if by == "schedule" {
            targets_across_worlds::scheduled(&mut server, "t:all");
        } else {
            console(&mut server, &format!("scoreboard players set {by} gate 1"));
            if by == "load" {
                console(&mut server, "reload");
            }
            let deadline = Instant::now() + WAIT;
            while score(&server, by, "gate") != Some(0) {
                assert!(Instant::now() < deadline, "{name}: the {by} function runs");
                server.step_once();
            }
            settle(&mut server);
        }
        check(&server, &format!("{name}, {by}"), true);
        assert_eq!(
            score(&server, "live", "t"),
            Some(LIVE_LINES),
            "{name}, {by}"
        );
        assert_eq!(emeralds(&mut server), once, "{name}, {by}");
    }

    // A function that takes the tag it pays for runs again before the other world got to it.
    prepare(&mut server);
    console(&mut server, "tag Visitor add pay");
    late(&mut server, "function t:pay", |worlds, global| {
        run_alone(worlds, global, "function t:pay");
    });
    console(&mut server, "function t:pay");
    assert_eq!(emeralds(&mut server), once, "{name}, paid");
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn selectors_of_other_worlds_in_turn_find_what_is_there() {
    selectors("selectors-sequential", false);
}

#[test]
fn selectors_of_other_worlds_side_by_side_find_what_is_there() {
    selectors("selectors-parallel", true);
}
