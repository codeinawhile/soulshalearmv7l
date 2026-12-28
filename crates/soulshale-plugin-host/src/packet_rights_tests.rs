//! Packets that need more than the right to packets: each kind with and without its right.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Arc;

use soulshale_abi::network::{self as net, packet_direction, packet_state};
use soulshale_abi::{self as abi, Status, status};

use super::super::{Around, PacketInterest, PacketProtocol, Peer, Protocol, Verdict};
use crate::api::Caller;
use crate::held::Held;
use crate::interop::tests::{access::Sandbox, run_host};
use crate::lockcheck::CheckedMutex;
use crate::{Plugin, PluginHost, Settings};

struct Names;

const LOGIN: &[&str] = &[
    "login_disconnect",
    "hello",
    "login_finished",
    "cookie_request",
];
const CONFIGURATION: &[&str] = &[
    "cookie_request",
    "custom_payload",
    "disconnect",
    "finish_configuration",
    "ping",
    "store_cookie",
    "transfer",
];
const PLAY: &[&str] = &[
    "bundle_delimiter",
    "animate",
    "block_update",
    "commands",
    "system_chat",
    "x5",
    "x6",
    "disconnect",
    "transfer",
    "cookie_request",
    "store_cookie",
    "start_configuration",
    "custom_payload",
    "player_chat",
    "disguised_chat",
];
const SERVERBOUND: &[&str] = &["attack", "cookie_response"];

impl PacketProtocol for Names {
    fn version(&self) -> i32 {
        1
    }

    fn names(&self, state: u32, direction: u32) -> &'static [&'static str] {
        match (state, direction) {
            (_, packet_direction::SERVERBOUND) => SERVERBOUND,
            (packet_state::LOGIN, _) => LOGIN,
            (packet_state::CONFIGURATION, _) => CONFIGURATION,
            (packet_state::PLAY, _) => PLAY,
            _ => &[],
        }
    }

    fn interest(&self, _wanted: &[PacketInterest]) {}

    fn is_private(&self, body: &[u8]) -> bool {
        body.ends_with(b"private")
    }
}

fn body(names: &[&str], name: &str, fields: &[u8]) -> Vec<u8> {
    let id = names.iter().position(|n| *n == name).expect("the packet");
    let mut body = vec![u8::try_from(id).expect("a short id")];
    body.extend_from_slice(fields);
    body
}

fn channel(name: &str) -> Vec<u8> {
    let mut fields = vec![u8::try_from(name.len()).expect("a short name")];
    fields.extend_from_slice(name.as_bytes());
    fields
}

/// What the listener does with a packet: the body it writes and where; and what came of it.
struct Script {
    write: Option<(Option<u32>, Vec<u8>)>,
    seen: usize,
    code: Status,
}

extern "C" fn listener(user: *mut c_void, _: abi::Ctx, event: *mut net::PacketEvent) -> Status {
    // SAFETY: the script of the running test; the host's event and record, valid for the call.
    unsafe {
        let mut script = (*user.cast::<CheckedMutex<Script>>())
            .lock()
            .expect("the script");
        script.seen += 1;
        if let Some((place, body)) = script.write.take() {
            let (out, body) = (&*(*event).out, abi::Bytes::new(&body));
            script.code = match place {
                None => (out.set)(out.state, body),
                Some(place) => (out.insert)(out.state, place, body),
            };
        }
    }
    status::OK
}

struct Scene {
    sandbox: Sandbox,
    child: Arc<Plugin>,
    script: Held<CheckedMutex<Script>>,
}

impl Scene {
    fn new(name: &str) -> Self {
        let settings = Settings {
            packet_protocol: Some(Protocol(Arc::new(Names))),
            ..Settings::default()
        };
        let host = run_host(PluginHost::new(PathBuf::new(), settings));
        let sandbox = Sandbox::of(name, host);
        let child = sandbox.child("guest");
        let script = Held::new(CheckedMutex::new(
            "script",
            Script {
                write: None,
                seen: 0,
                code: status::OK,
            },
        ));
        let scene = Self {
            sandbox,
            child,
            script,
        };
        scene.listen(&scene.child);
        scene
    }

    fn listen(&self, plugin: &Plugin) {
        for direction in [packet_direction::CLIENTBOUND, packet_direction::SERVERBOUND] {
            for state in [
                packet_state::LOGIN,
                packet_state::CONFIGURATION,
                packet_state::PLAY,
            ] {
                let spec = net::PacketSpec {
                    size: abi::size_of::<net::PacketSpec>(),
                    direction,
                    state,
                    id: net::packet_id::ANY,
                    priority: 0,
                    flags: 0,
                    run: listener,
                    drop: None,
                    user: self.script.as_ptr().cast(),
                    filter: abi::Bytes::new(&[]),
                };
                let added = self.sandbox.host.inner.packets.add(plugin, &spec);
                assert!(added.is_ok());
            }
        }
    }

    fn rights(&self, more: &[&str]) {
        let rights = [&["network.packets"], more].concat();
        self.sandbox.rights(&self.child, &rights);
    }

    fn show(&self, state: u32, clientbound: bool, body: &[u8]) -> (Verdict, Around) {
        let host = &self.sandbox.host;
        let (peer, id) = (Peer::default(), i32::from(body[0]));
        let mut around = Around::default();
        let verdict = if clientbound {
            host.packet_clientbound(peer, state, id, body, &mut around)
        } else {
            host.packet_serverbound(peer, state, id, body)
        };
        (verdict, around)
    }

    /// How many listeners get a packet.
    fn seen(&self, state: u32, clientbound: bool, body: &[u8]) -> usize {
        self.script.lock().expect("the script").seen = 0;
        self.show(state, clientbound, body);
        self.script.lock().expect("the script").seen
    }

    /// The answer to a listener that writes `body` at `place` of `shown`, and whether it went on.
    fn write(
        &self,
        (state, clientbound): (u32, bool),
        shown: &[u8],
        place: Option<u32>,
        body: &[u8],
    ) -> (Status, bool) {
        self.script.lock().expect("the script").write = Some((place, body.to_vec()));
        let (verdict, around) = self.show(state, clientbound, shown);
        let code = self.script.lock().expect("the script").code;
        let went = verdict != Verdict::Pass || around != Around::default();
        (code, went)
    }

    fn send(&self, state: u32, body: &[u8]) -> Status {
        let caller = Caller::new(&self.child);
        let sent = self.sandbox.host.require_to_send(&caller, state, body);
        sent.map_or_else(|e| e.code, |()| status::OK)
    }
}

/// The guarded packets a server sends, with the right each needs.
fn guarded() -> Vec<(u32, Vec<u8>, &'static str)> {
    let mut all = vec![
        (
            packet_state::LOGIN,
            body(LOGIN, "login_disconnect", b"x"),
            "players.kick",
        ),
        (
            packet_state::LOGIN,
            body(LOGIN, "cookie_request", b"x"),
            "players.cookies",
        ),
        (
            packet_state::LOGIN,
            body(LOGIN, "login_finished", b"x"),
            "network.login",
        ),
    ];
    for (state, names, last) in [
        (
            packet_state::CONFIGURATION,
            CONFIGURATION,
            "finish_configuration",
        ),
        (packet_state::PLAY, PLAY, "start_configuration"),
    ] {
        for (name, right) in [
            ("disconnect", "players.kick"),
            ("transfer", "players.transfer"),
            ("cookie_request", "players.cookies"),
            ("store_cookie", "players.cookies"),
            (last, "network.login"),
        ] {
            all.push((state, body(names, name, b"x"), right));
        }
        for name in [
            "bungeecord:main",
            "BungeeCord",
            "minecraft:bungeecord",
            "velocity:x",
        ] {
            let message = body(names, "custom_payload", &channel(name));
            all.push((state, message, "network.proxy"));
        }
    }
    all
}

const PLAIN: [&str; 3] = ["shop:sync", "my:bungeecord", "minecraft:brand"];

#[test]
fn sending_needs_the_right_of_the_matching_function() {
    let scene = Scene::new("packet-send");
    for (state, packet, right) in guarded() {
        let plain = [3];
        for (rights, code) in [(&[][..], status::DENIED), (&[right][..], status::OK)] {
            scene.rights(rights);
            let allowed = code == status::OK;
            let what = format!("{packet:?} in {state} with {rights:?}");
            assert_eq!(scene.send(state, &packet), code, "{what}");
            let set = scene.write((state, true), &plain, None, &packet);
            assert_eq!(set, (code, allowed), "set {what}");
            if state == packet_state::PLAY {
                for place in [net::packet_place::BEFORE, net::packet_place::AFTER] {
                    let insert = scene.write((state, true), &plain, Some(place), &packet);
                    assert_eq!(insert, (code, allowed), "insert {what}");
                }
            }
        }
        // Setting what it saw changes nothing.
        scene.rights(&[]);
        if scene.seen(state, true, &packet) > 0 {
            let same = scene.write((state, true), &packet, None, &packet);
            assert_eq!(same.0, status::OK);
        }
    }
    scene.rights(&[]);
    for name in PLAIN {
        let message = body(PLAY, "custom_payload", &channel(name));
        assert_eq!(
            scene.send(packet_state::PLAY, &message),
            status::OK,
            "{name}"
        );
    }
    // The client may already read the packets of the next state.
    let early = body(CONFIGURATION, "transfer", b"");
    assert_eq!(scene.send(packet_state::LOGIN, &early), status::DENIED);
    let early = body(PLAY, "transfer", b"");
    assert_eq!(
        scene.send(packet_state::CONFIGURATION, &early),
        status::DENIED
    );
    let end = body(PLAY, "start_configuration", b"");
    let after = Some(net::packet_place::AFTER);
    let answer = scene.write((packet_state::PLAY, true), &end, after, &[2]);
    assert_eq!(answer, (status::DENIED, false), "after the end of play");
    // An answer to a cookie request that the client did not give.
    let answer = body(SERVERBOUND, "cookie_response", b"");
    for (rights, code) in [
        (&[][..], status::DENIED),
        (&["players.cookies"], status::OK),
    ] {
        scene.rights(rights);
        let set = scene.write((packet_state::PLAY, false), &[0], None, &answer);
        assert_eq!(set.0, code);
        let caller = Caller::new(&scene.child);
        let host = &scene.sandbox.host;
        let fed = host.require_to_receive(&caller, packet_state::PLAY, &answer);
        assert_eq!(fed.is_ok(), code == status::OK);
    }
    // Native plugins need no right.
    let caller = Caller::new(&scene.sandbox.layer);
    for (state, packet, _) in guarded() {
        let host = &scene.sandbox.host;
        assert!(host.require_to_send(&caller, state, &packet).is_ok());
    }
}

#[test]
fn private_messages_and_cookies_are_seen_with_their_right_only() {
    let scene = Scene::new("packet-see");
    let (play, configuration) = (packet_state::PLAY, packet_state::CONFIGURATION);
    let cookie = body(SERVERBOUND, "cookie_response", b"");
    for (state, clientbound, packet, right) in [
        (
            play,
            true,
            body(PLAY, "player_chat", b"private"),
            "commands.watch",
        ),
        (
            play,
            true,
            body(PLAY, "disguised_chat", b"private"),
            "commands.watch",
        ),
        (
            play,
            true,
            body(PLAY, "store_cookie", b""),
            "players.cookies",
        ),
        (
            configuration,
            true,
            body(CONFIGURATION, "store_cookie", b""),
            "players.cookies",
        ),
        (
            packet_state::LOGIN,
            false,
            cookie.clone(),
            "players.cookies",
        ),
        (configuration, false, cookie.clone(), "players.cookies"),
        (play, false, cookie, "players.cookies"),
    ] {
        scene.rights(&[]);
        assert_eq!(scene.seen(state, clientbound, &packet), 0, "{packet:?}");
        scene.rights(&[right]);
        assert_eq!(scene.seen(state, clientbound, &packet), 1, "{packet:?}");
    }
    scene.rights(&[]);
    for packet in [
        body(PLAY, "player_chat", b"to all"),
        body(PLAY, "disguised_chat", b"to all"),
        body(PLAY, "system_chat", b"private"),
        body(PLAY, "disconnect", b""),
    ] {
        assert_eq!(scene.seen(play, true, &packet), 1, "{packet:?}");
    }
    // A native plugin sees everything.
    scene.listen(&scene.sandbox.layer);
    let private = body(PLAY, "player_chat", b"private");
    assert_eq!(
        scene.seen(play, true, &private),
        1,
        "only the native plugin"
    );
}
