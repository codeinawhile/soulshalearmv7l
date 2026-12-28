//! Who listens to the events plugins define: `events.has_handlers` and `HANDLERS_CHANGED`.

#![allow(clippy::expect_used, reason = "a test: a failed step fails it")]

use std::sync::Arc;

use soulshale_abi::events::{
    HandlersEvent, ServerCommandEvent, SpawnLocationEvent, SubscribeSpec, event,
};
use soulshale_abi::{Ctx, EventHeader, Status, Str, priority, size_of, status, text_format};

use crate::api::events::EventsHost as _;
use crate::api::route::tests::plugin_named;
use crate::children::tests::Hosted;
use crate::lockcheck::CheckedMutex;
use crate::{GameEvent, NoWorlds, Plugin, Settings};

/// What one plugin heard: `<event> <whether somebody listens>`.
type Heard = CheckedMutex<Vec<String>>;

#[allow(
    clippy::cast_ptr_alignment,
    reason = "the header is the start of a whole record of the kind"
)]
extern "C" fn note(user: *mut std::ffi::c_void, _: Ctx, header: *mut EventHeader) -> Status {
    // SAFETY: the test keeps the list, and the host lends the record of the kind with its name
    // for the call.
    let (heard, handled, name) = unsafe {
        let e = &*header.cast::<HandlersEvent>();
        (&*user.cast::<Heard>(), e.handled, e.name.to_str())
    };
    let mut heard = heard.lock().expect("no panic");
    heard.push(format!("{} {}", name.unwrap_or("?"), handled != 0));
    status::OK
}

extern "C" fn ignore(_: *mut std::ffi::c_void, _: Ctx, _: *mut EventHeader) -> Status {
    status::OK
}

struct Test {
    hosted: Hosted,
    tick: u64,
}

impl Test {
    fn subscribe(&self, plugin: &Arc<Plugin>, kind: u32, heard: Option<&Heard>) -> u64 {
        let user = heard.map_or(std::ptr::null(), std::ptr::from_ref);
        let spec = SubscribeSpec {
            size: size_of::<SubscribeSpec>(),
            kind,
            priority: priority::NORMAL,
            flags: 0,
            run: if heard.is_some() { note } else { ignore },
            drop: None,
            user: user.cast_mut().cast(),
        };
        let added = self.hosted.call(plugin).subscribe(&spec);
        added.map_err(|e| e.code).expect("the handler is added")
    }

    fn arm(&self, plugin: &Arc<Plugin>, handler: u64, armed: bool) {
        assert!(self.hosted.call(plugin).set_armed(handler, armed).is_ok());
    }

    fn kind(&self, plugin: &Arc<Plugin>, name: &str) -> u32 {
        let kind = self.hosted.call(plugin).kind_of(name);
        kind.map_err(|e| e.code).expect("a kind")
    }

    fn asks(&self, plugin: &Arc<Plugin>, kind: u32) -> Result<bool, Status> {
        let answer = self.hosted.call(plugin).has_handlers(kind);
        answer.map_err(|e| e.code)
    }

    /// What `heard` got in the next tick.
    fn tick(&mut self, heard: &Heard) -> Vec<String> {
        self.tick += 1;
        self.hosted.host.run_global_tasks(self.tick, &mut NoWorlds);
        std::mem::take(&mut heard.lock().expect("no panic"))
    }
}

const NONE: [&str; 0] = [];

#[test]
fn a_plugin_hears_who_listens_to_its_events() {
    let hosted = Hosted::with("listeners", Settings::default());
    let guard = plugin_named(&hosted.host, "guard", None);
    let shop = plugin_named(&hosted.host, "shop", None);
    let warps = plugin_named(&hosted.host, "warps", None);
    let mut test = Test { hosted, tick: 0 };
    let heard = Heard::default();
    // `shop` asks for the kind first and listens before `guard` knows it.
    let enter = test.kind(&shop, "guard:enter");
    let first = test.subscribe(&shop, enter, None);
    assert_eq!(test.kind(&guard, "guard:enter"), enter);
    test.subscribe(&guard, event::HANDLERS_CHANGED, Some(&heard));
    assert_eq!(test.asks(&guard, enter), Ok(true));
    assert_eq!(test.asks(&shop, enter), Ok(false), "only its own handler");
    assert_eq!(test.tick(&heard), ["guard:enter true"]);
    assert_eq!(test.tick(&heard), NONE);

    // The first and the last armed handler count, those between do not.
    let second = test.subscribe(&warps, enter, None);
    test.arm(&shop, first, false);
    assert_eq!(test.tick(&heard), NONE);
    test.arm(&warps, second, false);
    assert_eq!(test.asks(&guard, enter), Ok(false));
    assert_eq!(test.tick(&heard), ["guard:enter false"]);
    // Within one tick: nothing to tell.
    test.arm(&shop, first, true);
    test.arm(&shop, first, false);
    assert_eq!(test.tick(&heard), NONE);
    test.arm(&shop, first, true);
    assert_eq!(test.tick(&heard), ["guard:enter true"]);

    // Its own handlers do not count.
    let own = test.subscribe(&guard, enter, None);
    assert_eq!(test.tick(&heard), NONE);
    assert_eq!(test.asks(&shop, enter), Ok(true));
    // A plugin that goes takes its handlers along.
    test.hosted.host.inner.forget(shop.local);
    assert_eq!(test.asks(&guard, enter), Ok(false));
    assert_eq!(test.tick(&heard), ["guard:enter false"]);
    assert!(test.hosted.call(&guard).unsubscribe(own).is_ok());
    assert_eq!(test.tick(&heard), NONE);

    let invalid = Err(status::INVALID_ARGUMENT);
    assert_eq!(test.asks(&guard, event::PLAYER_JOIN), invalid);
    assert_eq!(test.asks(&guard, enter + 1), invalid);
}

#[test]
fn a_sandboxed_plugin_hears_only_of_its_own_events() {
    let hosted = Hosted::with("sandboxed-listeners", Settings::default());
    let guest = hosted.child("shop");
    let native = plugin_named(&hosted.host, "guard", None);
    let mut test = Test { hosted, tick: 0 };
    let heard = Heard::default();
    test.subscribe(&guest, event::HANDLERS_CHANGED, Some(&heard));
    let own = test.kind(&guest, "shop:sale");
    let foreign = ["guard:enter", "shopping:sale", "shop"].map(|name| test.kind(&guest, name));
    test.subscribe(&native, own, None);
    for kind in foreign {
        test.subscribe(&native, kind, None);
        assert_eq!(test.asks(&guest, kind), Err(status::DENIED));
    }
    assert_eq!(test.asks(&guest, own), Ok(true));
    assert_eq!(test.tick(&heard), ["shop:sale true"]);
}

#[allow(
    clippy::cast_ptr_alignment,
    reason = "the header is the start of a whole record of the kind"
)]
extern "C" fn replace(_: *mut std::ffi::c_void, _: Ctx, header: *mut EventHeader) -> Status {
    // SAFETY: the host lends the record of the kind and its out record for the call.
    unsafe {
        let out = &*(*header.cast::<ServerCommandEvent>()).command_out;
        (out.set)(out.state, Str::new("stop"), text_format::PLAIN);
    }
    status::OK
}

/// A command line a sandboxed plugin put in place of another keeps that plugin's limits, also
/// when a trusted plugin changes it again.
#[test]
fn a_replaced_command_line_tells_whether_a_sandboxed_plugin_wrote_it() {
    let hosted = Hosted::with("replaced-lines", Settings::default());
    let guest = hosted.child("shop");
    let native = plugin_named(&hosted.host, "guard", None);
    let replace_line = |plugin: &Arc<Plugin>| {
        let spec = SubscribeSpec {
            size: size_of::<SubscribeSpec>(),
            kind: event::SERVER_COMMAND,
            priority: priority::NORMAL,
            flags: 0,
            run: replace,
            drop: None,
            user: std::ptr::null_mut(),
        };
        let added = hosted.call(plugin).subscribe(&spec);
        assert!(added.is_ok(), "the handler is added");
    };
    let line = || {
        let mut event = GameEvent {
            kind: event::SERVER_COMMAND,
            text: "help",
            ..GameEvent::default()
        };
        hosted.host.game_event(None, &mut event);
        let text = event.text_out.map(|text| text.as_str().to_owned());
        (text, event.text_sandboxed)
    };
    replace_line(&native);
    assert_eq!(line(), (Some("stop".to_owned()), false));
    replace_line(&guest);
    replace_line(&native);
    assert_eq!(line(), (Some("stop".to_owned()), true));
}

/// Adds `user` to the x of the place.
#[allow(
    clippy::cast_ptr_alignment,
    reason = "the header is the start of a whole record of the kind"
)]
extern "C" fn shift(user: *mut std::ffi::c_void, _: Ctx, header: *mut EventHeader) -> Status {
    // SAFETY: the test keeps the number, and the host lends the record of the kind for the call.
    unsafe { (*header.cast::<SpawnLocationEvent>()).location.pos.x += *user.cast::<f64>() };
    status::OK
}

/// Paper leaves the vehicle of a player whose spawn a plugin moves where it was, so the server
/// has to know whether the Java layer chose the place: whoever changed it last did.
#[test]
fn a_spawn_location_tells_whether_the_java_layer_set_it() {
    let hosted = Hosted::with("spawn-locations", Settings::default());
    // Handlers of one priority run in the order the plugins loaded.
    let java = plugin_named(&hosted.host, "openbukkit", None);
    let native = plugin_named(&hosted.host, "guard", None);
    let (one, nothing) = (1.0f64, 0.0f64);
    let listen = |plugin: &Arc<Plugin>, by: &f64| {
        let spec = SubscribeSpec {
            size: size_of::<SubscribeSpec>(),
            kind: event::PLAYER_SPAWN_LOCATION,
            priority: priority::NORMAL,
            flags: 0,
            run: shift,
            drop: None,
            user: std::ptr::from_ref(by).cast_mut().cast(),
        };
        let added = hosted.call(plugin).subscribe(&spec);
        assert!(added.is_ok(), "the handler is added");
    };
    let chosen = || {
        let mut event = GameEvent {
            kind: event::PLAYER_SPAWN_LOCATION,
            ..GameEvent::default()
        };
        hosted.host.game_event(None, &mut event);
        (event.to.pos[0], event.cause)
    };
    listen(&java, &nothing);
    assert_eq!(chosen(), (0.0, 0));
    listen(&java, &one);
    assert_eq!(chosen(), (1.0, 1));
    listen(&native, &nothing);
    assert_eq!(chosen(), (1.0, 1));
    listen(&native, &one);
    assert_eq!(chosen(), (2.0, 0));
}
