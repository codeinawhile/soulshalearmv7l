//! Logins that end before the player joins: a plugin that heard `PLAYER_PRE_LOGIN` hears of the end
//! of each exactly once (`PLAYER_CONNECTION_CLOSE`), and whether the player had joined.

use soulshale_plugin::{Concurrent, ConcurrentPlugin, Event as _, Load, event};
use soulshale_protocol::client::{ClientResult, TestClient};
use soulshale_protocol::packets::configuration::serverbound::{
    ClientInformation, SelectKnownPacks,
};
use soulshale_protocol::packets::handshake::Intent;
use soulshale_protocol::packets::play::serverbound::ConfigurationAcknowledged;
use soulshale_protocol::sets::{ClientboundConfiguration, ClientboundPlay};
use soulshale_protocol::types::Uuid as WireUuid;

use super::super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Heard {
    PreLogin,
    Join,
    /// Whether the player had joined.
    Close(bool),
}

static HEARD: Mutex<Vec<(String, Heard)>> = Mutex::new(Vec::new());

fn hear(name: &str, what: Heard) {
    HEARD.lock().unwrap().push((name.to_owned(), what));
}

struct Hears;

impl ConcurrentPlugin for Hears {
    fn load(load: &mut Load<Self, Concurrent>) -> soulshale_plugin::Result<Self> {
        load.on::<event::PlayerPreLogin>().handle(|_, _, e| {
            hear(e.name(), Heard::PreLogin);
            if e.name() == "Early" {
                e.cancel();
            }
            Ok(())
        })?;
        load.on::<event::PlayerLogin>().handle(|_, _, e| {
            if e.name() == "Refused" {
                e.cancel();
            }
            Ok(())
        })?;
        load.on::<event::PlayerJoin>().handle(|_, _, e| {
            hear(e.name(), Heard::Join);
            Ok(())
        })?;
        load.on::<event::PlayerConnectionClose>()
            .handle(|_, ctx, e| {
                // A handler reaches the worlds, as in every event of no world.
                let world = soulshale_plugin::World::find("minecraft:overworld")?;
                ctx.world(world.0).is_chunk_loaded(0, 0)?;
                assert_eq!(
                    e.player(),
                    soulshale_plugin::Uuid::from_u128(WireUuid::offline(e.name()).0)
                );
                assert_eq!(e.address(), "127.0.0.1");
                hear(e.name(), Heard::Close(e.joined()));
                Ok(())
            })?;
        Ok(Self)
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Hears>>()
}

/// Where a client goes away.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Until {
    /// As its configuration begins.
    Configuration,
    /// When it is told of the resource pack.
    ResourcePack,
    /// Back in its configuration, which the server sent it to from the game.
    Reconfiguration,
    /// When the server ends the connection.
    TheEnd,
}

/// A client on its own thread, which goes away at `until`.
fn client(server: &Server, name: &'static str, until: Until) {
    let opener = server.virtual_opener().unwrap();
    let play = move || -> ClientResult<()> {
        let mut client = TestClient::new(crate::test_bot::Stream::open(&opener, name));
        client.handshake("localhost", 25565, Intent::Login)?;
        client.login(name, None)?;
        match until {
            Until::Configuration => return Ok(()),
            Until::ResourcePack => {
                client.send(&ClientInformation(
                    soulshale_protocol::packets::common::ClientInfo::default(),
                ))?;
                loop {
                    match ClientboundConfiguration::decode(&client.recv_raw()?)? {
                        ClientboundConfiguration::SelectKnownPacks(p) => {
                            client.send(&SelectKnownPacks { packs: p.packs })?;
                        }
                        ClientboundConfiguration::ResourcePackPush(_) => return Ok(()),
                        _ => {}
                    }
                }
            }
            Until::Reconfiguration | Until::TheEnd => client.configure()?,
        }
        loop {
            let body = client.recv_raw()?;
            if until == Until::Reconfiguration
                && let Ok(ClientboundPlay::StartConfiguration(_)) = ClientboundPlay::decode(&body)
            {
                return client.send(&ConfigurationAcknowledged);
            }
        }
    };
    let named = soulshale_platform::thread::named(name.to_owned());
    drop(named.spawn(move || drop(play())).unwrap());
}

/// Ticks until the plugin heard as much as `expected`, then some more: exactly that, in this
/// order.
fn hears(server: &mut Server, name: &str, expected: &[Heard]) {
    let deadline = Instant::now() + WAIT;
    while HEARD.lock().unwrap().len() < expected.len() {
        assert!(
            Instant::now() < deadline,
            "{name}: {:?}",
            HEARD.lock().unwrap()
        );
        server.step_once();
    }
    for _ in 0..20 {
        server.step_once();
        soulshale_platform::thread::sleep(Duration::from_millis(2));
    }
    let heard = std::mem::take(&mut *HEARD.lock().unwrap());
    let expected: Vec<_> = expected.iter().map(|&h| (name.to_owned(), h)).collect();
    assert_eq!(heard, expected);
}

fn sink(server: &Server, name: &str) -> Arc<dyn soulshale_game::player::PacketSink> {
    let uuid = crate::player_list::Uuid(WireUuid::offline(name).0);
    server.global.roster.players.connection(uuid).unwrap().0
}

#[test]
fn each_login_that_passed_the_pre_login_ends_once() {
    let name = "each_login_that_passed_the_pre_login_ends_once";
    if own_process::is_own(module_path!(), name) {
        check(false);
    }
}

#[test]
fn each_login_that_passed_the_pre_login_ends_once_with_world_threads() {
    let name = "each_login_that_passed_the_pre_login_ends_once_with_world_threads";
    if own_process::is_own(module_path!(), name) {
        check(true);
    }
}

fn check(parallel: bool) {
    use Heard::{Close, Join, PreLogin};
    let dir = new_dir(&format!("broken-logins-{parallel}"));
    write_config(
        &dir,
        &format!("[performance.tick]\nparallel-dimensions = {parallel}\n"),
    );
    let properties = dir.join("server.properties");
    let packs = "resource-pack=http://localhost/pack.zip\n";
    let all = fs::read_to_string(&properties).unwrap() + packs;
    fs::write(&properties, all).unwrap();
    let mut server = start_with(&dir, true, |_| {}).expect("server starts");
    let host = server.global.plugin.plugins.clone();
    let manifest = "id = \"hears\"\nname = \"hears\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"hears\"\n";
    host.load_linked(manifest, entry).expect("the plugin loads");
    host.enable_linked("hears", &mut lent::LentWorlds::new(&mut server));
    drop(std::panic::take_hook());

    // The client goes away on its way into the game.
    client(&server, "Config", Until::Configuration);
    hears(&mut server, "Config", &[PreLogin, Close(false)]);
    client(&server, "Packs", Until::ResourcePack);
    hears(&mut server, "Packs", &[PreLogin, Close(false)]);

    // Refused after the pre-login; one refused in it did not pass it.
    client(&server, "Refused", Until::TheEnd);
    hears(&mut server, "Refused", &[PreLogin, Close(false)]);
    client(&server, "Early", Until::TheEnd);
    hears(&mut server, "Early", &[PreLogin]);

    // A second login of a player in the game breaks off: the player stays and ends once itself.
    client(&server, "Alice", Until::TheEnd);
    hears(&mut server, "Alice", &[PreLogin, Join]);
    client(&server, "Alice", Until::Configuration);
    hears(&mut server, "Alice", &[PreLogin, Close(false)]);
    let first = sink(&server, "Alice");
    assert!(!first.is_closed());
    first.close();
    hears(&mut server, "Alice", &[Close(true)]);

    // A player sent back to its configuration left the game, but its connection ends only now.
    client(&server, "Erin", Until::Reconfiguration);
    hears(&mut server, "Erin", &[PreLogin, Join]);
    assert!(sink(&server, "Erin").request_reconfigure(7));
    hears(&mut server, "Erin", &[Close(true)]);

    assert!(server.global.roster.logins.is_empty());
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
