//! Command blocks and plugins beside an execution that needs another world.

use super::*;

const VISITING: &str = r#"{"values":["t:visiting"]}"#;
const FILES: [(&str, &str); 3] = [
    ("data/minecraft/tags/function/tick.json", VISITING),
    (
        "data/t/function/visiting.mcfunction",
        "execute as @a at @s run scoreboard players add made t 1",
    ),
    (
        "data/t/function/init.mcfunction",
        "scoreboard objectives add t dummy",
    ),
];

/// A conditional chain block runs after its repeating block succeeded, whatever a data pack does
/// in other worlds meanwhile.
fn conditional(name: &str, parallel: bool) {
    let (dir, mut server, _inbound) = start_across(name, parallel, &FILES);
    console(&mut server, "reload");
    let deadline = Instant::now() + WAIT;
    while server
        .global
        .systems
        .game
        .functions()
        .get("t:visiting")
        .is_none()
    {
        assert!(Instant::now() < deadline, "the functions load");
        server.step_once();
    }
    console(&mut server, "function t:init");
    console(&mut server, "gamemode creative Visitor");
    console(
        &mut server,
        "execute in minecraft:the_nether run tp Visitor 0 110 0",
    );
    step_until_there(&mut server, FAR);
    console(
        &mut server,
        r#"setblock 9 101 5 minecraft:chain_command_block[facing=east,conditional=true]{auto:1b,Command:"scoreboard players add second t 1"}"#,
    );
    console(
        &mut server,
        r#"setblock 8 101 5 minecraft:repeating_command_block[facing=east]{auto:1b,Command:"scoreboard players add first t 1"}"#,
    );
    for _ in 0..20 {
        server.step_once();
    }
    let board = server.global.systems.game.scoreboard();
    let scores = ["made", "first", "second"].map(|n| board.score(n, "t").map(|s| s.value));
    drop(board);
    assert!(scores[1] >= Some(10), "{name}: {scores:?}");
    assert_eq!(scores[1], scores[2], "{name}: {scores:?}");
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn conditional_blocks_in_turn_follow() {
    conditional("chain-sequential", false);
}

#[test]
fn conditional_blocks_side_by_side_follow() {
    conditional("chain-parallel", true);
}

/// Three commands of one chain: copy here, something in another world, empty the slot. The
/// player dies in the same tick.
#[test]
fn a_chain_with_another_world_between_keeps_items_once() {
    let (dir, mut server, _inbound) = start_cases("chain-copy", true);
    reset(&mut server);
    console(&mut server, "gamemode survival Visitor");
    let copy = "item replace block 0 101 0 container.1 from entity Visitor hotbar.0";
    let between = "execute in minecraft:the_nether run data get block 0 101 0";
    let clear = "item replace entity Visitor hotbar.0 with minecraft:air";
    {
        let global = Arc::clone(&server.global);
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        for line in [copy, between, clear] {
            run_alone(&mut worlds, &global, line);
        }
        let w = worlds.world(0).unwrap();
        let id = w.entities().player_by_uuid(VISITOR).unwrap();
        let frame = Arc::clone(w.frame());
        let player = w.entities_mut().player_mut(id).unwrap();
        player.connection.movement.mark_client_loaded();
        crate::survival::WorldSurvival::die(
            w.level_mut(),
            &global,
            &frame,
            "minecraft:overworld",
            id,
        );
    }
    settle(&mut server);
    let state = state(&mut server);
    let diamonds = state.iter().filter(|s| s.contains("diamond")).count();
    assert_eq!(diamonds, 1, "{state:#?}");
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// A plugin copies with a command and then empties the slot itself.
#[test]
fn a_plugin_that_empties_after_its_command_loses_nothing() {
    use crate::plugins::plugin_run::{self, Sender};
    let (dir, mut server, _inbound) = start_cases("plugin-copy", true);
    reset(&mut server);
    {
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        let w = worlds.world(0).unwrap();
        let frame = Arc::clone(w.frame());
        let line = "execute in minecraft:the_nether run item replace block 0 101 0 container.0 from entity Visitor hotbar.0";
        plugin_run::run(w, &*frame, &Sender::Console, line).unwrap();
        let id = w.entities().player_by_uuid(VISITOR).unwrap();
        let player = w.entities_mut().player_mut(id).unwrap();
        player.inventory.items[0] = ItemStack::EMPTY;
    }
    settle(&mut server);
    let state = state(&mut server);
    let diamonds = state.iter().filter(|s| s.contains("diamond")).count();
    assert_eq!(diamonds, 1, "{state:#?}");
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
