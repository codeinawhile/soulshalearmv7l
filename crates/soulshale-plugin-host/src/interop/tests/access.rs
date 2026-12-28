//! What sandboxed plugins may call.

use std::path::PathBuf;
use std::sync::Arc;

use soulshale_abi::hosting::{ChildPlugin, ChildRights, child_state};
use soulshale_abi::interop::{ApiInfo, function_access, plugin_kind};
use soulshale_abi::status;
use soulshale_platform::fs;

use super::*;
use crate::api::hosting::HostingHost as _;

/// A running host with the plugin `layer`, whose children run in a sandbox.
pub(crate) struct Sandbox {
    pub(crate) host: PluginHost,
    pub(crate) layer: Arc<Plugin>,
    dir: PathBuf,
}

impl Sandbox {
    pub(super) fn new(name: &str) -> Sandbox {
        Self::of(name, running())
    }

    /// One in `host`, which runs.
    pub(crate) fn of(name: &str, host: PluginHost) -> Sandbox {
        let dir = soulshale_platform::env::temp_dir().join(format!(
            "soulshale-interop-{name}-{}",
            soulshale_platform::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        assert!(fs::create_dir_all(&dir).is_ok());
        let mut layer = plugin_named(&host, "layer", None);
        let mut plugins = host.inner.plugins.write().expect("the plugins");
        plugins.clear();
        let own = Arc::get_mut(&mut layer).expect("the only one");
        own.data_dir.clone_from(&dir);
        plugins.push(Arc::clone(&layer));
        drop(plugins);
        Sandbox { host, layer, dir }
    }

    /// Adds an enabled child.
    pub(crate) fn child(&self, id: &'static str) -> Arc<Plugin> {
        let child = self.loading(id);
        self.state(&child, child_state::ENABLED);
        child
    }

    fn state(&self, child: &Plugin, state: u32) {
        let set = on(&self.host, &self.layer).set_child_state(child.abi_id, state);
        assert!(set.is_ok());
    }

    /// Adds a child that loads.
    fn loading(&self, id: &'static str) -> Arc<Plugin> {
        let spec = ChildPlugin {
            size: size_of::<ChildPlugin>(),
            id: Str::new(id),
            name: Str::new(id),
            version: Str::new("1"),
            description: Str::EMPTY,
            authors: Str::EMPTY,
            website: Str::EMPTY,
            group: Str::new("WASM"),
            flags: 0,
            sha256: Str::EMPTY,
        };
        let layer = on(&self.host, &self.layer);
        let child = layer.add_child(&spec).expect("the child is added");
        self.host.inner.plugin(child & 0xffff).expect("the child")
    }

    pub(crate) fn rights(&self, child: &Plugin, rights: &[&str]) {
        let rights: Vec<Str> = rights.iter().map(|r| Str::new(r)).collect();
        let rights = ChildRights {
            size: size_of::<ChildRights>(),
            rights: Items::new(&rights),
            grant: Str::new("/wasm grant"),
        };
        let set = on(&self.host, &self.layer).set_child_rights(child.abi_id, &rights);
        assert!(set.is_ok());
    }

    /// Calls `function` of `api`; its answer or the refusal's text.
    fn ask(&self, caller: &Arc<Plugin>, api: &str, function: &str) -> Result<Vec<u8>, String> {
        let number = find(&self.host, api, function).expect("it is there");
        call_as(&self.host, (caller, 0), NO_CTX, number, b"").map_err(|(code, text)| {
            assert_eq!(code, status::DENIED);
            text
        })
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn a_restricted_function_names_the_command_that_allows_it() {
    let sandbox = Sandbox::new("restricted");
    let host = &sandbox.host;
    let (native, gui) = (plugin_named(host, "shop", None), sandbox.child("my-gui"));
    sandbox.rights(&gui, &[]);
    let functions = [
        open("price"),
        function("buy", function_access::RESTRICTED, 0),
        function("unsaid", function_access::UNSAID, 0),
        function("unknown", 77, 0),
    ];
    offer(host, &native, &functions, |_, call| {
        assert_eq!(call.kind, plugin_kind::SANDBOXED);
        ok(b"yes")
    });
    assert_eq!(sandbox.ask(&gui, "shop", "price"), Ok(b"yes".to_vec()));
    for name in ["buy", "unsaid", "unknown"] {
        let text = sandbox.ask(&gui, "shop", name).expect_err("no right");
        assert!(
            text.ends_with("To allow it: /wasm grant my-gui plugins.call.shop"),
            "{text}"
        );
    }
    let mut listed = Vec::new();
    // SAFETY: the functions are valid for the callback.
    let mut list =
        |api: &ApiInfo| listed.extend(unsafe { api.functions.as_slice() }.iter().map(|f| f.access));
    assert!(on(host, &gui).apis(&mut list).is_ok());
    let restricted = function_access::RESTRICTED;
    assert_eq!(
        listed,
        [function_access::OPEN, restricted, restricted, restricted]
    );

    sandbox.rights(&gui, &["plugins.call.shop"]);
    assert_eq!(sandbox.ask(&gui, "shop", "buy"), Ok(b"yes".to_vec()));
    // Taken back at once.
    sandbox.rights(&gui, &["plugins.call.shops"]);
    assert!(sandbox.ask(&gui, "shop", "buy").is_err());
}

#[test]
fn plugins_without_a_sandbox_call_what_they_like() {
    let sandbox = Sandbox::new("free");
    let host = &sandbox.host;
    let shop = sandbox.child("shop");
    sandbox.rights(&shop, &["world.write"]);
    let functions = [function("buy", function_access::RESTRICTED, 0)];
    offer(host, &shop, &functions, |_, _| ok(b"yes"));
    let native = plugin_named(host, "claims", None);
    assert_eq!(sandbox.ask(&native, "shop", "buy"), Ok(b"yes".to_vec()));
}

/// A sandboxed plugin cannot borrow the rights of another one, also not over several stations:
/// neither those to do something nor those to call a third plugin.
#[test]
fn rights_do_not_travel_over_other_sandboxed_plugins() {
    let sandbox = Sandbox::new("stations");
    let host = &sandbox.host;
    let bank = plugin_named(host, "bank", None);
    let functions = [function("run", function_access::RESTRICTED, 0)];
    offer(host, &bank, &functions, |_, call| {
        ok(call.caller.as_bytes())
    });
    let station = |id: &'static str, next: &'static str| {
        let plugin = sandbox.child(id);
        let own = weak(host, &plugin);
        offer(host, &plugin, &[open("run")], move |ctx, _| {
            let (host, plugin) = own();
            let next = find(&host, next, "run").expect("it is there");
            match call_as(&host, (&plugin, 0), ctx, next, b"") {
                Ok(answer) => (status::OK, answer),
                Err((code, text)) => (code, text.into_bytes()),
            }
        });
        plugin
    };
    let (near, far, gui) = (
        station("near", "bank"),
        station("far", "near"),
        sandbox.child("gui"),
    );
    let holds = "plugins.call.bank";
    sandbox.rights(&near, &[holds]);
    sandbox.rights(&far, &[]);
    sandbox.rights(&gui, &[]);

    // `near` has a right `gui` lacks.
    let text = sandbox.ask(&gui, "near", "run").expect_err("no right");
    assert!(text.contains(&format!("does not have ({holds})")), "{text}");
    assert!(
        text.ends_with("/wasm grant gui plugins.call.near"),
        "{text}"
    );
    // `far` has none, so it may be called; its own call is refused for `far`.
    let text = sandbox.ask(&gui, "far", "run").expect_err("no right");
    assert!(
        text.ends_with("/wasm grant far plugins.call.near"),
        "{text}"
    );
    // Once `far` may call `near`, `gui` may no longer call `far`.
    sandbox.rights(&far, &["plugins.call.near"]);
    let text = sandbox.ask(&gui, "far", "run").expect_err("no right");
    assert!(text.ends_with("/wasm grant gui plugins.call.far"), "{text}");
    sandbox.rights(&gui, &["plugins.call.far"]);
    assert_eq!(sandbox.ask(&gui, "far", "run"), Ok(b"near".to_vec()));
    // Who has all the rights of the provider needs none to call it.
    sandbox.rights(&gui, &[holds]);
    assert_eq!(sandbox.ask(&gui, "near", "run"), Ok(b"near".to_vec()));
}

/// Without a word of the layer about a child's rights nothing is taken for harmless.
#[test]
fn unknown_rights_are_refused() {
    let sandbox = Sandbox::new("unknown");
    let (shop, gui) = (sandbox.child("shop"), sandbox.child("gui"));
    offer(&sandbox.host, &shop, &[open("run")], |_, _| ok(b""));
    let text = sandbox.ask(&gui, "shop", "run").expect_err("no right");
    assert!(text.ends_with("the right plugins.call.shop"), "{text}");
    sandbox.rights(&shop, &[]);
    assert_eq!(sandbox.ask(&gui, "shop", "run"), Ok(Vec::new()));
}

/// The right for one API of a plugin opens only that one; the right for the plugin opens all.
#[test]
fn a_right_for_one_api_opens_no_other() {
    let sandbox = Sandbox::new("api");
    let host = &sandbox.host;
    let (shop, gui) = (plugin_named(host, "shop", None), sandbox.child("gui"));
    sandbox.rights(&gui, &[]);
    let functions = [function("run", function_access::RESTRICTED, 0)];
    for api in ["shop", "shop:read", "shop:delete"] {
        offer_as(host, (&shop, 0), api, &functions, |_, _| ok(b"yes")).expect("offered");
    }
    let may = |api: &str| sandbox.ask(&gui, api, "run").is_ok();
    let text = sandbox.ask(&gui, "shop:read", "run").expect_err("no right");
    let named = "/wasm grant gui plugins.call.shop:read";
    assert!(text.ends_with(named), "{text}");
    for (right, opened) in [
        ("plugins.call.shop:read", [false, true, false]),
        ("plugins.call.shop:rea", [false; 3]),
        ("plugins.call.shop:", [false; 3]),
        ("plugins.call.shop", [true; 3]),
    ] {
        sandbox.rights(&gui, &[right]);
        let got = ["shop", "shop:read", "shop:delete"].map(may);
        assert_eq!(got, opened, "{right}");
    }

    // Lent through a sandboxed plugin: the wide right includes the narrow one, not the other way.
    let near = sandbox.child("near");
    offer(host, &near, &[open("run")], |_, _| ok(b""));
    let (narrow, wide) = ("plugins.call.shop:read", "plugins.call.shop");
    for (theirs, mine, allowed) in [(narrow, wide, true), (wide, narrow, false)] {
        sandbox.rights(&near, &[theirs]);
        sandbox.rights(&gui, &[mine]);
        assert_eq!(may("near"), allowed, "{mine} calls one with {theirs}");
    }

    // The longest name an API can have.
    let id: &'static str = "l".repeat(64).leak();
    let long = format!("{id}:{}", "n".repeat(64));
    offer_as(
        host,
        (&plugin_named(host, id, None), 0),
        &long,
        &functions,
        |_, _| ok(b"yes"),
    )
    .expect("offered");
    sandbox.rights(&gui, &[&format!("plugins.call.{long}")]);
    assert!(may(&long));
}

/// A child calls others from its `enable` on (`ENABLING`), with the rights it has; nobody calls
/// it before it is enabled, and what it may register in `load` it may still register.
#[test]
fn a_child_calls_others_while_it_is_enabled() {
    let sandbox = Sandbox::new("enabling");
    let host = &sandbox.host;
    let (shop, native) = (
        plugin_named(host, "shop", None),
        plugin_named(host, "native", None),
    );
    let functions = [
        open("price"),
        function("buy", function_access::RESTRICTED, 0),
    ];
    offer(host, &shop, &functions, |_, _| ok(b"yes"));
    let price = find(host, "shop", "price").expect("it is there");
    let gui = sandbox.loading("gui");
    sandbox.rights(&gui, &[]);
    offer(host, &gui, &[open("run")], |_, _| ok(b""));
    assert_eq!(call(host, &gui, NO_CTX, price), Err(status::WRONG_PHASE));

    sandbox.state(&gui, child_state::ENABLING);
    assert_eq!(call(host, &gui, NO_CTX, price), Ok(b"yes".to_vec()));
    assert!(sandbox.ask(&gui, "shop", "buy").is_err(), "no new right");
    assert_eq!(find(host, "gui", "run"), Err(status::DISABLED));
    assert!(host.inner.may_register(&gui));

    sandbox.state(&gui, child_state::ENABLED);
    assert_eq!(sandbox.ask(&native, "gui", "run"), Ok(Vec::new()));
    assert!(!host.inner.may_register(&gui));
    sandbox.state(&gui, child_state::DISABLED);
    assert_ne!(find(host, "gui", "run").err(), None);
}

#[test]
fn a_missing_right_is_named_with_the_command_that_gives_it() {
    let sandbox = Sandbox::new("require");
    let child = sandbox.child("my-gui");
    let ask = |plugin: &Plugin| {
        let inner = &sandbox.host.inner;
        let answer = inner.require_right(plugin, "network.login", "sending login packets");
        answer.map_err(|e| (e.code, e.message().to_owned()))
    };
    sandbox.rights(&child, &["network.packets"]);
    let Err((code, text)) = ask(&child) else {
        panic!("the child does not have the right");
    };
    assert_eq!(code, status::DENIED);
    assert!(text.contains("needs the right `network.login`"), "{text}");
    assert!(
        text.ends_with("run `/wasm grant my-gui network.login`"),
        "{text}"
    );
    sandbox.rights(&child, &["network.packets", "network.login"]);
    assert_eq!(ask(&child), Ok(()));
    assert_eq!(ask(&sandbox.layer), Ok(()), "a native plugin");
}
