//! A join waits for a plugin that is busy with work of its own; the world goes on meanwhile, and
//! nothing of the player is there yet to be heard of or saved.

use std::sync::atomic::AtomicU32;

use soulshale_abi::hosting::{ChildPlugin, JoinGate};
use soulshale_abi::{Bool, Str, size_of};
use soulshale_plugin::raw;

use super::*;

static BUSY: AtomicBool = AtomicBool::new(false);
/// How often the server asked the gate.
static ASKED: AtomicU32 = AtomicU32::new(0);
static LOG: Mutex<Vec<&str>> = Mutex::new(Vec::new());

extern "C" fn ready(_: *mut std::ffi::c_void) -> Bool {
    ASKED.fetch_add(1, Ordering::Relaxed);
    Bool::from(!BUSY.load(Ordering::Relaxed))
}

/// Runs another plugin that can be busy, and hears joins and leaves.
struct Layer;

impl Plugin for Layer {
    fn load(load: &mut Load<Self>) -> Result<Self> {
        load.on::<event::PlayerJoin>().handle(|_, _, _| {
            LOG.lock().unwrap().push("join");
            Ok(())
        })?;
        load.on::<event::PlayerLeave>().handle(|_, _, _| {
            LOG.lock().unwrap().push("leave");
            Ok(())
        })?;
        let guest = ChildPlugin {
            size: size_of::<ChildPlugin>(),
            id: Str::new("guest"),
            name: Str::new("guest"),
            version: Str::new("1"),
            description: Str::EMPTY,
            authors: Str::EMPTY,
            website: Str::EMPTY,
            group: Str::EMPTY,
            flags: 0,
            sha256: Str::EMPTY,
        };
        let gate = JoinGate {
            size: size_of::<JoinGate>(),
            ready,
            drop: None,
            user: std::ptr::null_mut(),
        };
        // SAFETY: the records and their strings live during the calls; the gate has no data.
        unsafe {
            let guest = raw::hosting::add_child(&guest)?;
            raw::hosting::set_join_gate(guest, Some(&gate))?;
        }
        Ok(Self)
    }
}

extern "C" fn entry() -> *const abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Layer>>()
}

/// A player joins while the plugin is busy, up to the first "no" and some ticks more.
fn joins_busy(server: &mut Server, player: u128) -> InboundSender {
    BUSY.store(true, Ordering::Relaxed);
    ASKED.store(0, Ordering::Relaxed);
    let line = Some(Arc::new(Line::default()) as Arc<dyn soulshale_game::player::PacketSink>);
    let inbound = server.join_unread("Waiter", player, line, 2);
    let deadline = Instant::now() + WAIT;
    while ASKED.load(Ordering::Relaxed) == 0 && Instant::now() < deadline {
        server.step_once();
    }
    let (asked, time) = (
        ASKED.load(Ordering::Relaxed),
        server.global.world.level.game_time(),
    );
    assert!(asked > 0, "the server asks before it places the player");
    steps(server, 5);
    assert_eq!(server.global.world.level.game_time(), time + 5);
    assert_eq!(ASKED.load(Ordering::Relaxed), asked + 5);
    assert!(!server.holds_player(WorldId(0), player));
    assert_eq!(server.global.roster.players.count(), 1);
    assert_eq!(events(), [""; 0]);
    inbound
}

fn steps(server: &mut Server, ticks: usize) {
    for _ in 0..ticks {
        server.step_once();
    }
}

fn events() -> Vec<&'static str> {
    std::mem::take(&mut *LOG.lock().unwrap())
}

#[test]
fn a_join_waits_for_a_busy_plugin_and_the_world_does_not() {
    if !own_process::is_own(
        module_path!(),
        "a_join_waits_for_a_busy_plugin_and_the_world_does_not",
    ) {
        return;
    }
    let (dir, mut server) = start("waiting-joins", "");
    let host = server.global.plugin.plugins.clone();
    let manifest =
        "id = \"layer\"\nname = \"layer\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"l\"\n";
    host.load_linked(manifest, entry).expect("the plugin loads");
    let on = host.enable_linked("layer", &mut lent::LentWorlds::new(&mut server));
    assert_eq!(on, soulshale_plugin_host::Switched::On { pack: false });
    drop(std::panic::take_hook());

    // Placed once the plugin is free.
    let inbound = joins_busy(&mut server, 1);
    BUSY.store(false, Ordering::Relaxed);
    steps(&mut server, 2);
    assert_eq!(events(), ["join"]);
    assert!(server.holds_player(WorldId(0), 1));
    drop(inbound);
    steps(&mut server, 3);
    assert_eq!(events(), ["leave"]);

    // The client leaves meanwhile: nobody hears of it, and nothing is saved.
    drop(joins_busy(&mut server, 2));
    steps(&mut server, 2);
    assert_eq!(server.global.roster.players.count(), 0);
    BUSY.store(false, Ordering::Relaxed);
    steps(&mut server, 3);
    assert_eq!(events(), [""; 0]);
    assert!(server.player_store.load(2).unwrap().is_none());

    // The same player logs in again meanwhile: the first one goes at once, the second joins.
    let first = joins_busy(&mut server, 3);
    let (sink, _) = (server.global.roster.players)
        .connection(crate::player_list::Uuid(3))
        .expect("it is listed");
    sink.kick(soulshale_protocol::text::Component::text("again"));
    steps(&mut server, 1);
    assert_eq!(server.global.roster.players.count(), 0);
    let second = joins_busy(&mut server, 3);
    BUSY.store(false, Ordering::Relaxed);
    steps(&mut server, 3);
    assert_eq!(events(), ["join"]);
    drop((first, second));
    steps(&mut server, 3);
    assert_eq!(events(), ["leave"]);

    // A plugin that stays busy keeps nobody out.
    let inbound = joins_busy(&mut server, 4);
    server.run_in_world(WorldId(0), Box::new(ServerWorld::end_join_waits));
    steps(&mut server, 2);
    assert_eq!(events(), ["join"]);
    drop(inbound);
    steps(&mut server, 3);
    assert_eq!(events(), ["leave"]);

    // The server stops meanwhile: no events, and no file of a player that was in no world.
    let _inbound = joins_busy(&mut server, 5);
    server.shutdown();
    assert_eq!(events(), [""; 0]);
    let saved = |player: u128| {
        let name = format!(
            "world/players/data/{}.dat",
            soulshale_storage::player_data::uuid_string(player)
        );
        dir.join(name).exists()
    };
    assert!(saved(4) && !saved(5));
    let _ = fs::remove_dir_all(&dir);
}
