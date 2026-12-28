//! Plugin events with bytes of their own through the SDK: who publishes and who hears them. The
//! SDK connects one plugin per process, so each plugin linked into a test has a test binary of its
//! own.

#![allow(clippy::expect_used, reason = "a test: a failed step fails it")]

use std::sync::{Mutex, PoisonError};

use soulshale_plugin::prelude::*;
use soulshale_plugin::{Concurrent, ErrorCode};
use soulshale_plugin_host::{NoWorlds, PluginHost};

/// What the handlers heard: which one, the plugin that fired the event, and its data.
static HEARD: Mutex<Vec<(&str, String, Vec<u8>)>> = Mutex::new(Vec::new());
/// What the plugin was answered when it published under its own name and under the shop's.
static PUBLISHED: Mutex<Vec<Result<bool, ErrorCode>>> = Mutex::new(Vec::new());

struct Gui;

impl ConcurrentPlugin for Gui {
    fn load(load: &mut Load<Self, Concurrent>) -> Result<Self> {
        let hears = |handler| {
            move |_: &Self, _: &Ctx<'_>, e: &mut event::CustomEvent<'_>| {
                let heard = (handler, e.source().to_owned(), e.data().to_vec());
                let mut all = HEARD.lock().unwrap_or_else(PoisonError::into_inner);
                all.push(heard);
                Ok(())
            }
        };
        load.on_custom("shop:sold")?.handle(hears("every"))?;
        let genuine = load.on_custom("shop:sold")?.genuine();
        genuine.handle(hears("genuine"))?;
        Ok(Gui)
    }

    fn enable(&self, ctx: &Ctx<'_>) -> Result<()> {
        let answers = ["gui:opened", "shop:sold"]
            .map(|name| ctx.publish_raw(name, b"\xff").map_err(|e| e.code()));
        let mut all = PUBLISHED.lock().unwrap_or_else(PoisonError::into_inner);
        all.extend(answers);
        Ok(())
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Gui>>()
}

#[test]
fn a_forged_event_reaches_no_genuine_handler_and_cannot_be_published() {
    let host = PluginHost::empty();
    let manifest = "id = \"gui\"\nname = \"gui\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"gui\"\nthreading = \"concurrent\"\n";
    host.load_linked(manifest, entry).expect("it loads");
    host.enable_all(&mut NoWorlds);
    assert_eq!(
        *PUBLISHED.lock().expect("enabled"),
        [Ok(false), Err(ErrorCode::Denied)]
    );

    // No CBOR: the bytes are the plugins' own business.
    let fire = |source| host.fire_event("shop:sold", source, b"\xff", false);
    let heard = || std::mem::take(&mut *HEARD.lock().expect("heard"));
    let by = |handler, source: &str| (handler, source.to_owned(), b"\xff".to_vec());
    assert_eq!(fire("shop"), Some(false));
    assert_eq!(heard(), [by("every", "shop"), by("genuine", "shop")]);
    assert_eq!(fire("thief"), Some(false));
    assert_eq!(heard(), [by("every", "thief")]);
}
