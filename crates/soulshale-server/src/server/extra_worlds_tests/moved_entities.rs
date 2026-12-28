//! `ENTITIES_MOVED` as a Rust plugin gets it.

use std::sync::Mutex;

use soulshale_plugin::prelude::*;
use soulshale_plugin::{Concurrent, ConcurrentPlugin, abi, event};

use super::player_commands::with_plugin;
use super::*;

/// The type and the X of the old and the new block of each entity.
type Moves = Vec<(String, i32, i32)>;

/// What each call of the handler got.
static SEEN: Mutex<Vec<Moves>> = Mutex::new(Vec::new());

const NOTHING: [Moves; 0] = [];

struct Watcher;

impl ConcurrentPlugin for Watcher {
    fn load(load: &mut Load<Self, Concurrent>) -> Result<Self> {
        load.on::<event::EntitiesMoved>().handle(|_, _, e| {
            let mut moves = Vec::new();
            for m in e.moves() {
                let kind = Key::from_raw(m.kind).name()?;
                moves.push((kind, m.from.x, m.to.x));
            }
            moves.sort();
            SEEN.lock().unwrap().push(moves);
            Ok(())
        })?;
        Ok(Self)
    }
}

extern "C" fn watcher() -> *const abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Watcher>>()
}

#[test]
fn entities_in_another_block_come_once_a_tick() {
    if !own_process::is_own(module_path!(), "entities_in_another_block_come_once_a_tick") {
        return;
    }
    let (dir, mut server, _inbound) = with_plugin("moved-entities", "watcher", watcher);
    let seen = |server: &mut Server| {
        SEEN.lock().unwrap().clear();
        server.step_once();
        std::mem::take(&mut *SEEN.lock().unwrap())
    };
    let of = |kind: &str, from, to| (soulshale_data::ident::qualify(kind).into_owned(), from, to);
    server.run_console_command("gamerule spawn_mobs false");
    server.run_console_command("kill @e[type=!player]");
    for (kind, x) in [("zombie", 2), ("item", 4), ("minecart", 6), ("arrow", 8)] {
        let item = if kind == "item" {
            "Item:{id:\"minecraft:stone\"},"
        } else {
            ""
        };
        server.run_console_command(&format!(
            "summon {kind} {x}.5 150 2.5 {{{item}NoGravity:1b,NoAI:1b,PersistenceRequired:1b,Tags:[\"t\"]}}"
        ));
    }
    seen(&mut server);
    assert_eq!(seen(&mut server), NOTHING, "nothing moves");

    // Inside its block, the player, and one that is gone again.
    server.run_console_command("execute as @e[type=item] at @s run tp @s ~0.3 ~ ~");
    server.run_console_command("tp @a 20 150 2");
    server.run_console_command("execute as @e[type=arrow] at @s run tp @s ~1 ~ ~");
    server.run_console_command("kill @e[type=arrow]");
    assert_eq!(seen(&mut server), NOTHING);

    // Several, one of them twice.
    server.run_console_command("execute as @e[tag=t] at @s run tp @s ~1 ~ ~");
    server.run_console_command("execute as @e[type=zombie] at @s run tp @s ~1 ~ ~");
    assert_eq!(
        seen(&mut server),
        [[of("item", 4, 5), of("minecart", 6, 7), of("zombie", 2, 4)]]
    );
    assert_eq!(seen(&mut server), NOTHING);

    // By itself, from the block it came into the world in.
    server.run_console_command(
        "summon item 30.9 150 2.5 {Item:{id:\"minecraft:stone\"},NoGravity:1b,Motion:[0.5,0.0,0.0]}",
    );
    assert_eq!(seen(&mut server), [[of("item", 30, 31)]]);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
