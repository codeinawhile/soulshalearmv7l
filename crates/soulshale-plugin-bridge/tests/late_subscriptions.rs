//! `Ctx::on_plugin_event` in a serialized plugin. The SDK connects one plugin per process, so each
//! plugin linked into a test has a test binary of its own.

#![allow(clippy::expect_used, reason = "a test: a failed step fails it")]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use soulshale_plugin::calls::Data;
use soulshale_plugin::prelude::*;
use soulshale_plugin::{Serialized, Subscription, data};
use soulshale_plugin_host::{NoWorlds, PluginHost};

static HOST: OnceLock<PluginHost> = OnceLock::new();
/// What the plugin counted after each of its handlers.
static COUNTED: Mutex<Vec<i64>> = Mutex::new(Vec::new());

fn count(now: i64) {
    let mut all = COUNTED.lock().unwrap_or_else(PoisonError::into_inner);
    all.push(now);
}

struct Gui {
    sold: i64,
    heard: Option<Subscription>,
}

impl Gui {
    fn listen(&mut self, ctx: &Ctx<'_>) -> Result<()> {
        let heard = ctx.on_plugin_event::<Self, Serialized, _>("shop:sold", |me, _, e| {
            me.sold += e.get::<i64>("count")?;
            count(me.sold);
            // Taken back: it ends itself.
            if e.get::<i64>("count")? < 0
                && let Some(heard) = me.heard.take()
            {
                heard.cancel()?;
            }
            Ok(())
        })?;
        self.heard = Some(heard);
        Ok(())
    }
}

impl Plugin for Gui {
    fn load(load: &mut Load<Self>) -> Result<Self> {
        load.on_custom("test:does")?.handle(|me, ctx, e| {
            match e.data() {
                b"sells" => sell(100),
                b"rests" => count(
                    me.heard
                        .map_or(-1, |h| i64::from(h.set_armed(false).is_ok())),
                ),
                b"ends" => me.heard.take().map_or(Ok(()), Subscription::cancel)?,
                _ => me.listen(ctx)?,
            }
            count(me.sold);
            Ok(())
        })?;
        Ok(Gui {
            sold: 0,
            heard: None,
        })
    }

    fn enable(&mut self, ctx: &Ctx<'_>) -> Result<()> {
        self.listen(ctx)
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Gui>>()
}

/// The plugin `shop` publishes that it sold something.
fn sell(count: i64) {
    let event: Data = data!({ "count": count });
    let event = event.encode().expect("it is small");
    let host = HOST.get().expect("the test began");
    let _ = host.fire_event("shop:sold", "shop", &event, false);
}

#[test]
fn a_serialized_plugin_subscribes_in_its_callbacks() {
    let host = HOST.get_or_init(PluginHost::empty);
    let manifest =
        "id = \"gui\"\nname = \"gui\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"gui\"\n";
    host.load_linked(manifest, entry).expect("it loads");
    host.enable_all(&mut NoWorlds);
    let does = |what: &str| host.fire_event("test:does", "test", what.as_bytes(), false);
    let counted = || std::mem::take(&mut *COUNTED.lock().expect("counted"));

    sell(1);
    assert_eq!(counted(), [1], "subscribed in `enable`");
    // An event that a call of the plugin caused does not come back to it.
    does("sells");
    assert_eq!(counted(), [1]);
    does("ends");
    sell(2);
    assert_eq!(counted(), [1]);
    does("listens");
    sell(3);
    assert_eq!(counted(), [1, 4]);
    does("rests");
    assert_eq!(counted(), [1, 4], "it can be rested");
    sell(1);
    assert_eq!(counted(), [5], "and still hears what is published");
    sell(-1);
    sell(1);
    assert_eq!(counted(), [4], "it ended itself");

    // Its handlers come and go while other threads publish: nobody waits forever.
    let stop = AtomicBool::new(false);
    #[allow(clippy::disallowed_methods, reason = "test threads")]
    std::thread::scope(|threads| {
        for _ in 0..3 {
            threads.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    sell(0);
                }
            });
        }
        for _ in 0..200 {
            does("listens");
            does("ends");
        }
        stop.store(true, Ordering::Relaxed);
    });
    counted();
    sell(1);
    assert!(counted().is_empty(), "all of them ended");
}
