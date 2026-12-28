//! The server list names nobody while a plugin that answers it is away.

#![allow(clippy::expect_used, reason = "a test: a failed step fails it")]

use std::sync::Arc;

use soulshale_abi::events::{SubscribeSpec, event};
use soulshale_abi::{Ctx, EventHeader, Status, priority, size_of, status};

use crate::api::events::EventsHost as _;
use crate::api::route::tests::plugin_named;
use crate::children::tests::Hosted;
use crate::{NoWorlds, PingStatus, Plugin, PluginHost, Settings};

const NAMES: &str = r#"[{"id":"0","name":"Hidden"}]"#;

extern "C" fn ignore(_: *mut std::ffi::c_void, _: Ctx, _: *mut EventHeader) -> Status {
    status::OK
}

fn handles_pings(hosted: &Hosted, plugin: &Arc<Plugin>) {
    let added = hosted.call(plugin).subscribe(&SubscribeSpec {
        size: size_of::<SubscribeSpec>(),
        kind: event::SERVER_LIST_PING,
        priority: priority::NORMAL,
        flags: 0,
        run: ignore,
        drop: None,
        user: std::ptr::null_mut(),
    });
    assert!(added.is_ok());
}

/// Whether the answer to a status request names the players; their number always stays.
fn names(host: &PluginHost) -> bool {
    if !host.wants_server_list_ping() {
        return true;
    }
    let mut status = PingStatus {
        address: "127.0.0.1".to_owned(),
        hostname: "localhost:25565".to_owned(),
        handshake_host: "localhost:25565".to_owned(),
        client_protocol: 1,
        motd: "\"\"".to_owned(),
        online: 1,
        max: 20,
        hide_players: false,
        sample: NAMES.to_owned(),
        favicon: String::new(),
        version: String::new(),
        protocol: 1,
    };
    host.server_list_ping(&mut status);
    assert_eq!((status.online, status.hide_players), (1, false));
    assert!(["[]", NAMES].contains(&status.sample.as_str()));
    status.sample == NAMES
}

#[test]
fn a_ping_has_no_names_while_its_plugin_is_away() {
    let hosted = Hosted::with("ping-names", Settings::default());
    let host = &hosted.host;
    let vanish = plugin_named(host, "vanish", None);
    let other = plugin_named(host, "other", None);
    handles_pings(&hosted, &vanish);
    assert!(names(host));

    // Reloaded: until it is enabled again, not only while it has no handler.
    host.restart("vanish", &mut NoWorlds).expect("it restarts");
    assert!(!names(host));
    handles_pings(&hosted, &vanish);
    assert!(!names(host));
    host.inner.release_names(&vanish.key());
    vanish
        .enabled
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(names(host));

    // Gone and back while a request was being answered.
    let ((), withheld) = host.inner.names_withheld(|| {
        host.inner.withhold_names(&vanish);
        host.inner.release_names(&vanish.key());
    });
    assert!(withheld);
    assert!(names(host));

    // A plugin that does not handle the server list changes nothing.
    host.inner.withhold_names(&other);
    assert!(names(host));

    // Crashed.
    vanish.stop("it crashed");
    assert!(!names(host));
}

#[test]
fn a_ping_has_no_names_once_the_server_stops() {
    let hosted = Hosted::with("ping-names-stop", Settings::default());
    let host = &hosted.host;
    let vanish = plugin_named(host, "vanish", None);
    host.stopping();
    assert!(names(host), "no plugin handles the server list");
    handles_pings(&hosted, &vanish);
    host.disable_all(&mut NoWorlds);
    assert!(!names(host));
}
