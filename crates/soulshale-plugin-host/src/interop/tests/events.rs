//! Events between plugins: who may publish, who hears it, and the news of the directory.

use soulshale_abi::EventHeader;
use soulshale_abi::events::{CustomEvent, PluginApiEvent, SubscribeSpec, event, subscribe_flag};
use soulshale_abi::status;

use super::*;
use crate::api::events::EventsHost as _;
use crate::api::hosting::HostingHost as _;

unsafe extern "C" fn hears(user: *mut c_void, _ctx: abi::Ctx, header: *mut EventHeader) -> Status {
    // SAFETY: the list `listen` leaked for the test, and the event of the running call, whose
    // record its kind names.
    let (list, text) = unsafe {
        let text = match (*header).kind {
            event::PLUGIN_API_ADDED | event::PLUGIN_API_REMOVED => {
                let e = &*header.cast::<c_void>().cast::<PluginApiEvent>();
                let name = e.name.to_str().expect("UTF-8");
                let plugin = e.plugin.to_str().expect("UTF-8");
                format!("{name} {}.{} {plugin}", e.major, e.minor)
            }
            _ => {
                let e = &*header.cast::<c_void>().cast::<CustomEvent>();
                e.source.to_str().expect("UTF-8").to_owned()
            }
        };
        (&*user.cast::<CheckedMutex<Vec<String>>>(), text)
    };
    list.lock().expect("the list").push(text);
    status::OK
}

pub(super) fn listen(
    host: &PluginHost,
    plugin: &Arc<Plugin>,
    kind: u32,
    flags: u32,
) -> Shared<String> {
    let list = Shared::<String>::default();
    let spec = SubscribeSpec {
        size: size_of::<SubscribeSpec>(),
        kind,
        priority: 0,
        flags,
        run: hears,
        drop: None,
        // The host of the test ends before the list does.
        user: Arc::as_ptr(&list).cast_mut().cast(),
    };
    assert!(on(host, plugin).subscribe(&spec).is_ok());
    list
}

#[test]
fn only_the_owner_of_a_name_publishes_it_and_genuine_handlers_hear_only_that() {
    let host = running();
    let shop = plugin_named(&host, "shop", None);
    let layer = plugin_named(&host, "layer", None);
    let gui = plugin_named(&host, "gui", None);
    let kind = on(&host, &gui).kind_of("shop:sold").expect("a kind");
    let hosted = on(&host, &gui).kind_of("bank:paid").expect("a kind");
    let every = listen(&host, &gui, kind, 0);
    let genuine = listen(&host, &gui, kind, subscribe_flag::GENUINE);
    let own = listen(&host, &layer, hosted, subscribe_flag::NESTED);

    assert_eq!(
        on(&host, &shop).publish(NO_CTX, 0, kind, b"").ok(),
        Some(false)
    );
    assert_eq!(taken(&every), ["shop"]);
    assert_eq!(taken(&genuine), ["shop"]);
    // Another plugin fires the name as before; who asked for genuine events does not hear it.
    assert!(on(&host, &layer).fire(NO_CTX, kind, b"").is_ok());
    assert_eq!(taken(&every), ["layer"]);
    assert_eq!(taken(&genuine), [] as [String; 0]);
    let forged = on(&host, &layer).publish(NO_CTX, 0, kind, b"");
    assert_eq!(forged.map_err(|e| e.code), Err(status::DENIED));

    // A hosted plugin publishes under its id, and the plugins beside it hear it.
    let bank = on(&host, &layer).open_identity("Bank").expect("free");
    let as_layer = on(&host, &layer).publish(NO_CTX, 0, hosted, b"");
    assert_eq!(as_layer.map_err(|e| e.code), Err(status::DENIED));
    assert!(on(&host, &layer).publish(NO_CTX, bank, hosted, b"").is_ok());
    assert_eq!(taken(&own), ["bank"]);
    let big = vec![0; (1 << 20) + 1];
    let refused = on(&host, &shop).publish(NO_CTX, 0, kind, &big);
    assert_eq!(refused.map_err(|e| e.code), Err(status::LIMIT));
}

/// An event that fires inside a call of the plugin skips its `SKIP_OWN` handler silently; one
/// without the flag is dropped with a warning. Outside of its calls both hear it.
#[test]
fn a_handler_can_skip_the_events_of_its_own_calls_silently() {
    let host = running();
    let shop = plugin_named(&host, "shop", None);
    let gui = plugin_named(&host, "gui", None);
    let other = plugin_named(&host, "other", None);
    let kind = on(&host, &gui).kind_of("shop:sold").expect("a kind");
    let warned = || !gui.refused.lock().expect("the set").is_empty();
    let sell = || {
        let sold = on(&host, &shop).publish(NO_CTX, 0, kind, b"");
        assert_eq!(sold.map_err(|e| e.code), Ok(false));
        status::OK
    };
    let silent = listen(&host, &gui, kind, subscribe_flag::SKIP_OWN);
    let beside = listen(&host, &other, kind, 0);
    sell();
    assert_eq!(taken(&silent), ["shop"]);
    assert_eq!(gui.call("a command", sell), status::OK);
    assert_eq!(taken(&silent), [] as [String; 0]);
    assert_eq!(taken(&beside), ["shop", "shop"]);
    assert!(!warned());

    let plain = listen(&host, &gui, kind, 0);
    assert_eq!(gui.call("a command", sell), status::OK);
    assert_eq!(taken(&plain), [] as [String; 0]);
    assert!(warned());
}

#[test]
fn others_hear_of_an_api_once_when_it_comes_and_when_it_goes() {
    let host = running();
    let shop = plugin_named(&host, "shop", None);
    let gui = plugin_named(&host, "gui", None);
    let added = listen(&host, &gui, event::PLUGIN_API_ADDED, 0);
    let removed = listen(&host, &gui, event::PLUGIN_API_REMOVED, 0);
    let api = offer(&host, &shop, &[open("run")], |_, _| ok(b""));
    host.inner.tell_apis(shop.local, true);
    assert_eq!(taken(&added), ["shop 1.0 shop"]);
    assert_eq!(taken(&removed), [] as [String; 0]);
    assert!(on(&host, &gui).withdraw(api).is_err(), "not its own");
    assert!(on(&host, &shop).withdraw(api).is_ok());
    assert!(on(&host, &shop).withdraw(api).is_err());
    host.inner.drop_interop(shop.local);
    assert_eq!(taken(&removed), ["shop 1.0 shop"]);
    assert_eq!(taken(&added), [] as [String; 0]);
}

#[test]
fn others_hear_once_that_a_plugin_that_panicked_no_longer_answers() {
    let host = running();
    let shop = plugin_named(&host, "shop", None);
    let gui = plugin_named(&host, "gui", None);
    let removed = listen(&host, &gui, event::PLUGIN_API_REMOVED, 0);
    offer(&host, &shop, &[open("run")], |_, _| ok(b""));
    for _ in 0..2 {
        shop.call("a task", || status::PANICKED);
    }
    assert_eq!(taken(&removed), ["shop 1.0 shop"]);
    // Its removal is no second change.
    host.inner.drop_interop(shop.local);
    assert_eq!(taken(&removed), [] as [String; 0]);
}
