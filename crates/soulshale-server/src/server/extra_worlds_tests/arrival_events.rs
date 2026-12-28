//! Paper's `EntityAddToWorldEvent` of a player: once for each arrival in a world, before the event
//! of the join, the change of world or the respawn, with the player already there.

use std::sync::Mutex;

use soulshale_abi::Uuid;
use soulshale_game::inventory::PlayerInventory;
use soulshale_plugin::{Ctx, ItemStack, Load, Plugin, event};
use soulshale_storage::player_data::PlayerDataStore;

use super::super::*;
use super::{end_portal, on};

const TRAVELLER: u128 = 0x71;
/// Stands in the nether: every handler reads it there.
const OTHER: u128 = 0x72;

static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn world_of(ctx: &Ctx<'_>, uuid: u128) -> String {
    match ctx.entity(Uuid::from_u128(uuid)).location() {
        Ok(at) => at.world.index.to_string(),
        Err(e) => format!("{e:?}"),
    }
}

fn log(what: &str, ctx: &Ctx<'_>) {
    let (own, other) = (world_of(ctx, TRAVELLER), world_of(ctx, OTHER));
    LOG.lock().unwrap().push(format!("{what} {own} {other}"));
}

struct Listener;

impl Plugin for Listener {
    fn load(load: &mut Load<Self>) -> soulshale_plugin::Result<Self> {
        let traveller = Uuid::from_u128(TRAVELLER);
        load.on::<event::action::AddToWorld>()
            .handle(move |_, ctx, e| {
                if e.entity() != traveller {
                    return Ok(());
                }
                log("add", ctx);
                // One stone more with every arrival.
                let player = ctx.entity(traveller);
                let had = player.slot("container.5")?.count()?;
                let stone = ItemStack::of("minecraft:stone", had + 1)?;
                player.set_slot("container.5", &stone)
            })?;
        load.on::<event::PlayerJoin>().handle(move |_, ctx, e| {
            if e.player() == traveller {
                log("join", ctx);
            }
            Ok(())
        })?;
        load.on::<event::PlayerChangeWorld>().handle(|_, ctx, _| {
            log("changed", ctx);
            Ok(())
        })?;
        load.on::<event::PlayerRespawn>().handle(|_, ctx, _| {
            log("respawn", ctx);
            Ok(())
        })?;
        Ok(Self)
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Listener>>()
}

fn stones(inventory: &PlayerInventory) -> i32 {
    let stone = soulshale_data::item::ids::STONE.0;
    let stones = inventory.items.iter().filter(|s| s.item == stone);
    stones.map(|s| s.count).sum()
}

/// Ticks until the log has `lines` lines; the lines, and the stones the player has.
fn after(server: &mut Server, lines: usize) -> (Vec<String>, i32) {
    let deadline = Instant::now() + WAIT;
    while LOG.lock().unwrap().len() < lines && Instant::now() < deadline {
        server.step_once();
    }
    // Nothing comes twice.
    for _ in 0..3 {
        server.step_once();
    }
    let world = server.world_of(TRAVELLER).unwrap();
    let stones = on(server, world, |w| {
        let id = w.entities().player_by_uuid(TRAVELLER).unwrap();
        stones(&w.entities().player(id).unwrap().inventory)
    });
    (std::mem::take(&mut *LOG.lock().unwrap()), stones)
}

#[test]
fn plugins_hear_once_of_every_arrival_of_a_player() {
    let name = "plugins_hear_once_of_every_arrival_of_a_player";
    if own_process::is_own(module_path!(), name) {
        arrivals(false);
    }
}

#[test]
fn plugins_hear_once_of_every_arrival_while_worlds_tick_in_parallel() {
    let name = "plugins_hear_once_of_every_arrival_while_worlds_tick_in_parallel";
    if own_process::is_own(module_path!(), name) {
        arrivals(true);
    }
}

fn arrivals(parallel: bool) {
    let toml = format!("[performance.tick]\nparallel-dimensions = {parallel}\n");
    let (dir, mut server) = start(&format!("arrivals-{parallel}"), &toml);
    let host = server.global.plugin.plugins.clone();
    let manifest = "id = \"arrivals\"\nname = \"arrivals\"\nversion = \"1.0.0\"\n\
                    api = \"1.0\"\nlibrary = \"arrivals\"\n";
    host.load_linked(manifest, entry).expect("the plugin loads");
    let on_now = host.enable_linked("arrivals", &mut lent::LentWorlds::new(&mut server));
    assert_eq!(on_now, soulshale_plugin_host::Switched::On { pack: false });
    drop(std::panic::take_hook());
    server.run_console_command("gamerule keep_inventory true");
    let nether = ("minecraft:the_nether", [8.5, 100.0, 8.5], [0.0, 0.0]);
    let _other = server.join_new_at("Other", OTHER, None, 2, nether);
    let deadline = Instant::now() + WAIT;
    while !on(&mut server, WorldId(1), |w| w.holds_player(OTHER)) && Instant::now() < deadline {
        server.step_once();
    }

    let lines = |lines: &[&str]| lines.iter().map(|&l| l.to_owned()).collect::<Vec<_>>();
    let _inbound = server.join_unread("Traveller", TRAVELLER, None, 2);
    let joined = after(&mut server, 2);
    assert_eq!(joined, (lines(&["add 0 1", "join 0 1"]), 1));

    // With the boat it rides.
    let end = server.global.world.dimensions.world("minecraft:the_end");
    let end = end.unwrap();
    let at = on(&mut server, WorldId(0), |w| {
        let id = w.entities().player_by_uuid(TRAVELLER).unwrap();
        w.entities().store.get(id).unwrap().pos()
    });
    let (x, y, z) = (at.x, at.y, at.z);
    server.run_console_command(&format!("summon minecraft:oak_boat {x} {y} {z}"));
    server.run_console_command("ride Traveller mount @e[type=minecraft:oak_boat,limit=1]");
    server.step_once();
    let portal = soulshale_base::BlockPos::containing(x, y, z);
    end_portal(&mut server, portal);
    let (add, changed) = (format!("add {} 1", end.0), format!("changed {} 1", end.0));
    let rode = after(&mut server, 2);
    assert_eq!(rode, (lines(&[&add, &changed]), 2));

    // It respawns there.
    let air = soulshale_data::block::ids::AIR.default_state();
    on(&mut server, WorldId(0), |w| {
        w.level_mut()
            .set_block(portal, air, soulshale_game::level::update::ALL)
    });
    server.run_console_command("execute in minecraft:overworld run tp Traveller 0.5 200 0.5");
    let back = after(&mut server, 2);
    assert_eq!(back, (lines(&["add 0 1", "changed 0 1"]), 3));

    on(&mut server, WorldId(0), |w| {
        let entities = w.entities_mut();
        let id = entities.player_by_uuid(TRAVELLER).unwrap();
        entities.player_mut(id).unwrap().survival.health = 0.0;
        w.players.request_respawn(id, true);
    });
    let respawned = after(&mut server, 2);
    assert_eq!(
        respawned,
        (lines(&["add 0 1", "respawn 0 1"]), 4),
        "{parallel}"
    );

    let files = server.global.world.level.data.dir().to_owned();
    server.shutdown();
    let saved = PlayerDataStore::files(&files).load(TRAVELLER);
    let saved = PlayerInventory::load(&saved.unwrap().unwrap().other);
    assert_eq!(stones(&saved), 4);
    let _ = fs::remove_dir_all(&dir);
}
