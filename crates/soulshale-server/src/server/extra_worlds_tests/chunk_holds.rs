//! What keeps chunks of a world loaded (`chunks.holds`), as a plugin reads it.

use std::sync::Mutex;

use soulshale_game::level::{PortalTicket, SavedTickets};
use soulshale_plugin::abi::chunks::chunk_hold;
use soulshale_plugin::{
    Concurrent, ConcurrentPlugin, HeldChunks, Load, Owner, World, raw, scheduler,
};

use super::super::travel::on;
use super::super::*;
use super::step_until;

struct Holder;

impl ConcurrentPlugin for Holder {
    fn load(_: &mut Load<Self, Concurrent>) -> soulshale_plugin::Result<Self> {
        Ok(Self)
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Holder>>()
}

static HOLDS: Mutex<Option<Vec<HeldChunks>>> = Mutex::new(None);

/// Runs `f` in a task of the plugin on `world`, then reads what holds chunks of it: kind, plugin
/// and count.
fn holds_after(
    server: &mut Server,
    world: World,
    f: impl FnOnce(&soulshale_plugin::Ctx<'_>) + Send + 'static,
) -> Vec<(u32, Option<String>, u64)> {
    let read = move |ctx: &soulshale_plugin::Ctx<'_>| {
        f(ctx);
        *HOLDS.lock().unwrap() = Some(ctx.world(world.0).chunk_holds()?);
        Ok(())
    };
    scheduler::run_on(Owner::World(world.0), 0, read).unwrap();
    let mut held = None;
    step_until(server, "the task runs", |_| {
        held = HOLDS.lock().unwrap().take();
        held.is_some()
    });
    let held = held.into_iter().flatten();
    held.map(|h| (h.kind, h.plugin, h.chunks)).collect()
}

#[test]
fn plugins_read_what_keeps_a_world_loaded() {
    let name = "plugins_read_what_keeps_a_world_loaded";
    if !own_process::is_own(module_path!(), name) {
        return;
    }
    let toml = "[performance.chunks]\nunload-delay = 1\n\n\
                [extra-worlds.held]\ngenerator = \"void\"\n";
    let (dir, mut server) = start("chunk-holds", toml);
    server.set_pause_when_empty(0);
    let host = server.global.plugin.plugins.clone();
    let manifest = "id = \"holder\"\nname = \"holder\"\nversion = \"1.0.0\"\napi = \"1.0\"\n\
                    library = \"holder\"\n";
    host.load_linked(manifest, entry).expect("the plugin loads");
    host.enable_linked("holder", &mut lent::LentWorlds::new(&mut server));
    drop(std::panic::take_hook());
    server.step_once();
    let world = World::find("minecraft:held").unwrap();
    let id = WorldId(u16::try_from(world.0.index).unwrap());
    let loaded = |server: &mut Server| {
        on(server, id, |w| {
            (w.level().chunks.full(), w.level().chunks.sync_loads())
        })
    };
    step_until(&mut server, "empty at first", |server| {
        loaded(server).0 == 0
    });
    let before = loaded(&mut server);
    assert_eq!(holds_after(&mut server, world, |_| ()), []);
    assert_eq!(loaded(&mut server), before, "the question loads nothing");

    // Two tickets, and a hold on one of the same chunks: each chunk once.
    let hold = world.hold_chunk(0, 0, true, |_| Ok(())).unwrap();
    let plugin = |chunks| (chunk_hold::PLUGIN, Some("holder".to_owned()), chunks);
    let ticket = move |x, held| {
        move |ctx: &soulshale_plugin::Ctx<'_>| {
            raw::chunks::set_ticket(ctx, world.0, x, 0, held).unwrap();
        }
    };
    holds_after(&mut server, world, ticket(0, true));
    assert_eq!(
        holds_after(&mut server, world, ticket(9, true)),
        [plugin(2)]
    );
    holds_after(&mut server, world, ticket(0, false));
    assert_eq!(
        holds_after(&mut server, world, ticket(9, false)),
        [plugin(1)],
        "the hold is left"
    );

    // Forced, kept and a portal, in the order of the kinds.
    on(&mut server, id, |w| {
        w.restore_tickets(SavedTickets {
            portal: vec![PortalTicket {
                pos: soulshale_base::ChunkPos::new(30, 0),
                level: 30,
                ticks_left: 1_000_000,
            }],
            kept: Vec::new(),
        });
    });
    let all = holds_after(&mut server, world, move |ctx| {
        let world = ctx.world(world.0);
        for x in 40..43 {
            world.set_force_loaded(x, 0, true).unwrap();
        }
        world.keep_chunk_loaded(50, 0, 1_000_000).unwrap();
    });
    let others = [
        (chunk_hold::FORCED, None, 3),
        plugin(1),
        (chunk_hold::KEPT, None, 1),
        (chunk_hold::TRAVEL, None, 1),
    ];
    assert_eq!(all, others);

    drop(hold);
    let left = holds_after(&mut server, world, move |ctx| {
        let world = ctx.world(world.0);
        for x in 40..43 {
            world.set_force_loaded(x, 0, false).unwrap();
        }
        world.keep_chunk_loaded(50, 0, 0).unwrap();
    });
    assert_eq!(left, [(chunk_hold::TRAVEL, None, 1)]);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
