//! What a client sends with its join is handled after the join event, in the order it came,
//! also where no plugin listens to the events of that input.

use std::sync::atomic::{AtomicBool, Ordering};

use soulshale_plugin::prelude::*;
use soulshale_plugin::{Player, Uuid, abi};
use soulshale_protocol::packets::play::serverbound::{ChatCommand, SetCarriedItem};
use soulshale_protocol::sets::ServerboundPlay;
use soulshale_protocol::{Inbound, InboundSender};

use super::*;

#[path = "waiting_joins.rs"]
mod waiting_joins;

const PLAYER: u128 = 0x2531;
static KICK: AtomicBool = AtomicBool::new(false);
static LOG: Mutex<Vec<&str>> = Mutex::new(Vec::new());

fn log(line: &'static str) {
    LOG.lock().unwrap().push(line);
}

/// Listens to joins and leaves and has commands, but no listener for commands.
struct Greeter;

impl Plugin for Greeter {
    fn load(load: &mut Load<Self>) -> Result<Self> {
        load.on::<event::PlayerJoin>().handle(|_, _, _| {
            log("join");
            if KICK.load(Ordering::Relaxed) {
                Player::new(Uuid::from_u128(PLAYER)).kick("out")?;
            }
            Ok(())
        })?;
        load.on::<event::PlayerLeave>().handle(|_, _, _| {
            log("leave");
            Ok(())
        })?;
        load.on::<event::PlayerItemHeld>().handle(|_, _, _| {
            log("slot");
            Ok(())
        })?;
        for name in ["first", "second"] {
            load.command(Command::literal(name).executes(move |_, _, _| {
                log(name);
                Ok(1)
            }))?;
        }
        Ok(Self)
    }
}

extern "C" fn entry() -> *const abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Greeter>>()
}

/// A connection nobody reads, which a kick closes.
#[derive(Default)]
pub(super) struct Line(AtomicBool);

impl soulshale_game::player::PacketSink for Line {
    fn send_body(&self, _: Vec<u8>) -> bool {
        !self.is_closed()
    }
    fn send_shared(&self, _: &Arc<soulshale_protocol::SharedPacket>) -> bool {
        !self.is_closed()
    }
    fn close(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
    fn is_closed(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
    fn latency_ms(&self) -> u32 {
        0
    }
}

fn with_greeter(test: &str) -> (PathBuf, Server) {
    let (dir, mut server) = start(test, "");
    let host = server.global.plugin.plugins.clone();
    let manifest = "id = \"greeter\"\nname = \"greeter\"\nversion = \"1.0.0\"\napi = \"1.0\"\n\
                    library = \"greeter\"\n";
    host.load_linked(manifest, entry).expect("the plugin loads");
    let on = host.enable_linked("greeter", &mut lent::LentWorlds::new(&mut server));
    assert_eq!(on, soulshale_plugin_host::Switched::On { pack: false });
    // The SDK's hook logs panics in the plugin's name: this test's own would not be seen.
    drop(std::panic::take_hook());
    // The plugin's commands get into the server's with the next tick.
    server.step_once();
    (dir, server)
}

/// A player joins whose client sent another slot and two commands already.
fn joins_typing(server: &mut Server) -> InboundSender {
    let line = Some(Arc::new(Line::default()) as Arc<dyn soulshale_game::player::PacketSink>);
    let inbound = server.join_unread("Typer", PLAYER, line, 2);
    let command = |command: &str| {
        let command = command.to_owned();
        ServerboundPlay::ChatCommand(ChatCommand { command })
    };
    for packet in [
        ServerboundPlay::SetCarriedItem(SetCarriedItem { slot: 3 }),
        command("first"),
        command("second"),
    ] {
        assert!(inbound.try_send(Inbound { seq: 0, packet }));
    }
    inbound
}

/// Ticks until the events end with `last`, then some more: the events.
fn events(server: &mut Server, last: &str) -> Vec<&'static str> {
    let deadline = Instant::now() + WAIT;
    while LOG.lock().unwrap().last() != Some(&last) && Instant::now() < deadline {
        server.step_once();
    }
    for _ in 0..3 {
        server.step_once();
    }
    std::mem::take(&mut *LOG.lock().unwrap())
}

#[test]
fn input_sent_with_the_join_runs_after_the_join_event() {
    if !own_process::is_own(
        module_path!(),
        "input_sent_with_the_join_runs_after_the_join_event",
    ) {
        return;
    }
    let (dir, mut server) = with_greeter("join-input-order");
    let _inbound = joins_typing(&mut server);
    // Commands run before the tick's other packets, as in Vanilla.
    assert_eq!(
        events(&mut server, "slot"),
        ["join", "first", "second", "slot"]
    );
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_player_who_leaves_while_joining_leaves_once() {
    if !own_process::is_own(
        module_path!(),
        "a_player_who_leaves_while_joining_leaves_once",
    ) {
        return;
    }
    let (dir, mut server) = with_greeter("join-input-leave");
    // The client is gone before its player is placed: what it sent still counts.
    drop(joins_typing(&mut server));
    assert_eq!(
        events(&mut server, "leave"),
        ["join", "first", "second", "slot", "leave"]
    );
    // A kick in the join event: nothing the client sent runs, as on Paper.
    KICK.store(true, Ordering::Relaxed);
    let _inbound = joins_typing(&mut server);
    assert_eq!(events(&mut server, "leave"), ["join", "leave"]);
    assert!(!server.holds_player(WorldId(0), PLAYER));
    assert_eq!(server.global.roster.players.count(), 0);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
