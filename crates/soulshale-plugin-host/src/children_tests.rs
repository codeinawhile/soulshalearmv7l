//! Child plugin tests: their ids, their config file and the permission nodes they may set.

#![allow(clippy::expect_used, reason = "a test: a failed step fails it")]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use soulshale_abi::commands::{self as cmd, permission, permission_default, permission_flag};
use soulshale_abi::events::{SubscribeSpec, event};
use soulshale_abi::hosting::{ChildPlugin, HostedPlugin, JoinGate, child_flag, child_state};
use soulshale_abi::slots::{self, GeneratorSpec};
use soulshale_abi::{Ctx, EventHeader, Items, PluginId, Str, Uuid, size_of, status};
use soulshale_platform::fs;

use crate::api::commands::CommandsHost as _;
use crate::api::data::DataHost as _;
use crate::api::events::EventsHost as _;
use crate::api::hosting::HostingHost as _;
use crate::api::route::tests::{Server, plugin_named};
use crate::api::{Caller, HostCall};
use crate::{Nodes, Plugin, PluginHost, Settings, permissions};

fn spec(id: &'static str) -> ChildPlugin {
    ChildPlugin {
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
    }
}

/// A host with the plugin `layer`, whose children live in a folder of their own per test.
pub(crate) struct Hosted {
    pub(crate) host: PluginHost,
    layer: Arc<Plugin>,
    dir: PathBuf,
}

impl Hosted {
    fn new(name: &str) -> Hosted {
        Hosted::with(name, Settings::default())
    }

    pub(crate) fn with(name: &str, settings: Settings) -> Hosted {
        let dir = soulshale_platform::env::temp_dir().join(format!(
            "soulshale-children-{name}-{}",
            soulshale_platform::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        assert!(fs::create_dir_all(&dir).is_ok());
        let host = PluginHost::new(PathBuf::new(), settings);
        let mut layer = plugin_named(&host, "layer", None);
        let mut plugins = host.inner.plugins.write().expect("the plugins");
        plugins.clear();
        Arc::get_mut(&mut layer)
            .expect("the only one")
            .data_dir
            .clone_from(&dir);
        plugins.push(Arc::clone(&layer));
        drop(plugins);
        Hosted { host, layer, dir }
    }

    fn add(&self, id: &'static str) -> Result<PluginId, String> {
        self.host
            .inner
            .add_child(&self.layer, &spec(id))
            .map_err(|e| e.message().to_owned())
    }

    pub(crate) fn child(&self, id: &'static str) -> Arc<Plugin> {
        let child = self.add(id).expect("the child is added");
        self.host.inner.plugin(child & 0xffff).expect("the child")
    }

    pub(crate) fn call<'a>(&'a self, plugin: &'a Arc<Plugin>) -> HostCall<'a> {
        HostCall {
            inner: &self.host.inner,
            plugin,
        }
    }

    fn register(&self, plugin: &Arc<Plugin>, node: &str, default: u32) -> i32 {
        self.call(plugin)
            .register_permission(node, default)
            .map_or_else(|e| e.code, |()| status::OK)
    }

    /// Adds the command `/<name>` for `plugin`.
    pub(crate) fn command(&self, plugin: &Plugin, name: &'static str) {
        let inner = &self.host.inner;
        let nodes = [cmd::CommandNode {
            parent: cmd::node_index::ROOT,
            kind: cmd::node::LITERAL,
            name: Str::new(name),
            arg_type: 0,
            has_min: 0,
            min: 0.0,
            has_max: 0,
            max: 0.0,
            level: 0,
            permission: Str::EMPTY,
            executes: 1,
            suggests: 0,
        }];
        let spec = cmd::CommandSpec {
            size: size_of::<cmd::CommandSpec>(),
            nodes: Items::new(&nodes),
            execute,
            suggest: None,
            user: std::ptr::null_mut(),
            flags: 0,
            registries: Items::new(&[]),
        };
        let added = inner.commands.register(inner, plugin, &spec);
        added.expect("the command is added");
    }

    fn everyone_has(&self, node: &str) -> bool {
        permissions::has_permission(&self.host.inner, 1, node, false, None)
    }
}

impl Drop for Hosted {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn a_child_asks_for_values_per_world() {
    let hosted = Hosted::new("values");
    assert!(hosted.add("plain").is_ok());
    assert!(!hosted.host.wants_separate_values());
    let asks = ChildPlugin {
        flags: child_flag::SEPARATE_VALUES,
        ..spec("worlds")
    };
    let added = hosted.host.inner.add_child(&hosted.layer, &asks);
    assert!(added.is_ok());
    assert!(hosted.host.wants_separate_values());
}

#[test]
fn a_child_does_not_get_a_folder_of_the_package() {
    let hosted = Hosted::new("ids");
    for id in ["native", "lang", "data", "assets", "con", "com1"] {
        let refused = hosted.add(id);
        assert!(
            refused.as_ref().is_err_and(|e| e.contains("reserved")),
            "{id}: {refused:?}"
        );
        assert!(!hosted.dir.join(id).exists(), "{id}");
    }
    assert!(hosted.add("natives").is_ok());
    assert!(hosted.dir.join("natives").is_dir());
}

#[test]
fn a_child_sets_defaults_only_of_nodes_nobody_else_has() {
    let hosted = Hosted::new("nodes");
    let guest = hosted.child("my-shop");
    let other = hosted.child("warps");
    let native = plugin_named(&hosted.host, "claims", None);
    let bukkit = HostedPlugin {
        size: size_of::<HostedPlugin>(),
        enabled: 1,
        group: Str::new("Bukkit"),
        name: Str::new("LuckPerms"),
        version: Str::new("5"),
        description: Str::EMPTY,
        authors: Str::EMPTY,
        website: Str::EMPTY,
    };
    assert!(hosted.call(&native).set_hosted(&[bukkit]).is_ok());
    let everyone = permission_default::TRUE;
    for node in [
        "minecraft.command.op",
        "Minecraft.Command.op",
        "bukkit.command.plugins",
        "soulshale.command.restart",
        "vanillite.command.restart",
        "*",
        "claims.admin",
        "warps.set",
        "luckperms.user.permission.set",
    ] {
        assert_eq!(
            hosted.register(&guest, node, everyone),
            status::DENIED,
            "{node}"
        );
        assert!(!hosted.everyone_has(node) || node == "bukkit.command.plugins");
    }
    for node in ["my-shop.use", "myshop.use", "my_shop.sell", "shop.buy"] {
        assert_eq!(
            hosted.register(&guest, node, everyone),
            status::OK,
            "{node}"
        );
        assert!(hosted.everyone_has(node), "{node}");
    }
    // A node another plugin registered stays as that one registered it.
    assert_eq!(
        hosted.register(&other, "shop.buy", permission_default::FALSE),
        status::DENIED
    );
    assert!(hosted.everyone_has("shop.buy"));
    // The server's own nodes stay free to native plugins.
    assert_eq!(
        hosted.register(&native, "minecraft.command.help", everyone),
        status::OK
    );
    assert!(hosted.everyone_has("minecraft.command.help"));
    // What a child registered goes with it.
    assert!(
        hosted
            .host
            .inner
            .remove_child(&hosted.layer, guest.abi_id)
            .is_ok()
    );
    assert!(!hosted.everyone_has("my-shop.use"));
    assert_eq!(hosted.register(&other, "shop.buy", everyone), status::OK);
}

#[test]
fn a_child_grants_a_list_only_with_its_own_nodes_and_within_its_limit() {
    let hosted = Hosted::new("grants");
    let guest = hosted.child("my-shop");
    let _other = hosted.child("warps");
    let native = plugin_named(&hosted.host, "claims", None);
    let host = &hosted.host;
    let grant_to = |player, plugin: &Plugin, list: &[&str]| {
        let nodes = Nodes::new(list).map_err(|e| e.code)?;
        host.grant_permissions(&Caller::new(plugin), player, nodes, true, None)
            .map_err(|e| e.code)
    };
    let grant = |plugin: &Plugin, list: &[&str]| grant_to(1, plugin, list);
    // The foreign node is first, in the middle or last of the sorted list.
    for foreign in [
        "*",
        "bukkit.command.op",
        "claims.admin",
        "minecraft.command.op",
        "warps.set",
        "my-shop*.use",
    ] {
        let list = ["my-shop.use", foreign, "my-shop.sell"];
        assert_eq!(grant(&guest, &list), Err(status::DENIED), "{foreign}");
        assert!(!hosted.everyone_has("my-shop.use") && !hosted.everyone_has(foreign));
    }
    assert!(grant(&native, &["claims.admin", "minecraft.command.op"]).is_ok());

    let names: Vec<String> = (0..4096).map(|n| format!("my-shop.n{n}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let most = grant(&guest, &names[..1022]).expect("1022 nodes");
    assert_eq!(grant(&guest, &names[1021..1024]), Err(status::LIMIT));
    assert!(!hosted.everyone_has("my-shop.n1022"));
    // A node listed twice counts once.
    let two = grant(&guest, &["my-shop.a", "my-shop.b", "my-shop.a"]);
    assert!(two.is_ok());
    assert_eq!(grant(&guest, &["my-shop.c"]), Err(status::LIMIT));
    assert!(grant(&native, &names).is_ok(), "no limit without a sandbox");
    // Each player has a share of its own.
    let full = &names[..1024];
    assert!(grant_to(2, &guest, full).is_ok());
    assert_eq!(grant_to(2, &guest, &["my-shop.c"]), Err(status::LIMIT));
    assert!(host.revoke_permission("my-shop", most).is_some());
    assert!(grant(&guest, &names[..1022]).is_ok());
    host.drop_player_grants(2);
    assert_eq!(grant(&guest, &["my-shop.c"]), Err(status::LIMIT));
    assert!(grant_to(2, &guest, full).is_ok(), "free after leaving");
}

#[test]
fn only_a_childs_own_grants_are_left_out_of_its_answers() {
    use permission::{ALLOW, UNDEFINED};
    let hosted = Hosted::new("own-grants");
    let (guest, other) = (hosted.child("my-shop"), hosted.child("warps"));
    let layer = &hosted.layer;
    let ask = |plugin: &Arc<Plugin>, nodes: &[&str], flags, room| {
        let nodes: Vec<Str> = nodes.iter().map(|n| Str::new(n)).collect();
        let mut out = vec![9; room];
        let asked =
            hosted
                .call(plugin)
                .permission_states(Uuid::from_u128(1), &nodes, flags, &mut out);
        asked.map(|()| out.clone()).map_err(|e| {
            assert_eq!(out, vec![9; room], "nothing is written");
            e.code
        })
    };
    let list = ["my-shop.use", "warps.use", "layer.use"];
    let own = permission_flag::WITHOUT_OWN_GRANTS;
    assert_eq!(ask(&guest, &list, own, 3), Err(status::WRONG_PHASE));
    hosted.host.set_server(Arc::new(Server::default()));
    for (plugin, node) in [&guest, &other, layer].into_iter().zip(list) {
        let nodes = Nodes::new(&[node]).expect("a valid node");
        let caller = Caller::new(plugin);
        let granted = hosted.host.grant_permissions(&caller, 1, nodes, true, None);
        assert!(granted.is_ok(), "{node}");
    }
    for (plugin, states) in [
        (&guest, [UNDEFINED, ALLOW, ALLOW]),
        (&other, [ALLOW, UNDEFINED, ALLOW]),
        (layer, [ALLOW, ALLOW, UNDEFINED]),
    ] {
        assert_eq!(ask(plugin, &list, own, 3), Ok(states.to_vec()));
        assert_eq!(ask(plugin, &list, 0, 3), Ok(vec![ALLOW; 3]));
    }

    // Refused as a whole: a bad list, room for more or fewer answers, an unknown flag.
    let (long, many) = ("n".repeat(257), vec!["a.b"; 4097]);
    assert_eq!(
        ask(&guest, &many[1..], own, 4096),
        Ok(vec![UNDEFINED; 4096])
    );
    for (nodes, flags, room) in [
        (&[][..], own, 0),
        (&many, own, 4097),
        (&["a.b", ""], own, 2),
        (&["a.b", &long], own, 2),
        (&list, own, 2),
        (&list, own, 4),
        (&list, 4, 3),
    ] {
        assert_eq!(
            ask(&guest, nodes, flags, room),
            Err(status::INVALID_ARGUMENT)
        );
    }
}

#[test]
fn saving_a_config_keeps_the_owners_comments() {
    let hosted = Hosted::new("comments");
    let config = hosted.dir.join("config.toml");
    let text = "# Careful!\nopen = false # closed\n\n[prices]\napple = 1\n";
    assert!(hosted.layer.config_load(text).is_ok());
    let changed = fs::write(&config, text.replace("closed", "closed until May"));
    assert!(changed.is_ok(), "the owner edits the file meanwhile");
    assert!(hosted.layer.config_set("open", "true").is_ok());
    assert!(hosted.layer.config_set("prices.pear", "2").is_ok());
    assert!(hosted.layer.config_save().is_ok());
    let saved = "# Careful!\nopen = true # closed until May\n\n[prices]\napple = 1\npear = 2\n";
    let read = || fs::read_to_string(&config).unwrap_or_default();
    assert_eq!(read(), saved);
    assert_eq!(files(&hosted.dir), ["config.toml"]);
    // A file that is gone comes back.
    assert!(fs::remove_file(&config).is_ok());
    assert!(hosted.layer.config_save().is_ok());
    assert_eq!(read(), saved);
}

#[test]
fn a_child_config_is_a_file_of_its_folder() {
    let hosted = Hosted::new("config");
    let guest = hosted.child("notes");
    assert!(guest.config_load("greeting = \"hi\"\n").is_ok());
    assert!(guest.config_set("greeting", "\"hello\"").is_ok());
    assert!(guest.config_save().is_ok());
    let config = hosted.dir.join("notes").join("config.toml");
    let saved = fs::read_to_string(&config).unwrap_or_default();
    assert_eq!(saved.trim(), "greeting = \"hello\"");
    assert_eq!(files(&hosted.dir.join("notes")), ["config.toml"]);

    // Neither a typo in a line nor a value of another type shows what the file holds.
    assert!(fs::write(&config, "api-key = hunter2\n").is_ok());
    let error = format!("{:?}", guest.config_load("").expect_err("no TOML"));
    assert!(error.contains("line 1, column 11"), "{error}");
    assert!(!error.contains("hunter2"), "{error}");
    assert!(fs::write(&config, "port = \"hunter2\"\n").is_ok());
    assert!(guest.config_load("").is_ok());
    let error = guest
        .config_value("port", |v| crate::api::data::float_value("port", v))
        .expect_err("no number");
    let error = format!("{error:?}");
    assert!(!error.contains("hunter2"), "{error}");

    // A link in its place leads nowhere, whether its target exists or not.
    let outside = hosted.dir.join("outside.toml");
    let link = |to: &str| {
        let _ = fs::remove_file(&config);
        fs::symlink(Path::new(to), &config, false).is_ok()
    };
    if !link("../new.toml") {
        return; // no links on this system
    }
    assert!(guest.config_load("written = true\n").is_err());
    assert!(!hosted.dir.join("new.toml").exists());
    assert!(fs::write(&outside, "secret = 1\n").is_ok());
    assert!(link("../outside.toml"));
    assert!(guest.config_load("").is_err());
    assert!(guest.config_save().is_ok());
    let kept = fs::read_to_string(&outside).unwrap_or_default();
    assert_eq!(kept, "secret = 1\n");
}

#[test]
#[cfg_attr(miri, ignore = "fills tables of thousands of entries")]
fn a_child_has_a_share_of_the_tables() {
    let hosted = Hosted::new("quota");
    let guest = hosted.child("many");
    let native = plugin_named(&hosted.host, "native-many", None);
    let count = |plugin: &Arc<Plugin>, name: &str| {
        let add = |i: &u32| hosted.register(plugin, &format!("{name}.n{i}"), 0) == status::OK;
        (0..5000).take_while(add).count()
    };
    assert_eq!(count(&guest, "many"), 4096);
    assert_eq!(hosted.register(&guest, "many.n1", 1), status::OK);
    assert_eq!(count(&native, "native"), 5000);

    let call = hosted.call(&guest);
    let key = |i: &u32| call.key(&format!("many:quota_{i}")).is_ok();
    assert_eq!((0..20_000).take_while(key).count(), 16_384);
    assert!(
        call.key("many:quota_1").is_ok(),
        "a key there is stays free"
    );
    assert!(hosted.call(&native).key("many:quota_20000").is_ok());
}

#[test]
fn a_child_loaded_while_the_server_runs_adds_its_commands() {
    let hosted = Hosted::new("commands");
    let inner = &hosted.host.inner;
    let add = |plugin: &Arc<Plugin>, name| hosted.command(plugin, name);
    let names = |trees: Vec<crate::CommandTree>| -> Vec<String> {
        trees.into_iter().map(|t| t.root.name).collect()
    };
    add(&hosted.child("early"), "early");
    assert!(!hosted.host.late_commands_pending());
    assert_eq!(names(hosted.host.command_trees()), ["early"]);
    inner.phase.store(crate::RUNNING, Ordering::Release);

    // Its first load removes nothing, so no rebuild brings its commands.
    add(&hosted.child("granted"), "shop");
    assert!(hosted.host.late_commands_pending());
    assert!(!hosted.host.take_commands_rebuild());
    let late = hosted.host.late_command_trees().expect("a late tree");
    assert_eq!(names(late), ["shop"]);
}

extern "C" fn execute(
    _user: *mut std::ffi::c_void,
    _ctx: soulshale_abi::Ctx,
    _invocation: *const cmd::CommandInvocation,
    _result: *mut i32,
) -> soulshale_abi::Status {
    status::OK
}

fn files(dir: &Path) -> Vec<String> {
    let entries = fs::read_dir(dir).expect("the folder");
    let names = entries.flatten().map(|e| e.file_name());
    names.map(|n| n.to_string_lossy().into_owned()).collect()
}

#[test]
fn a_child_that_is_turned_off_does_not_load_until_it_is_turned_on() {
    let hosted = Hosted::new("off");
    let child = hosted.child("chat");
    let inner = &hosted.host.inner;
    assert_eq!(inner.off.set("wasm:chat", true), Ok(()));
    assert!(inner.remove_child(&hosted.layer, child.abi_id).is_ok());
    let refused = hosted.add("chat");
    assert!(
        refused.is_err_and(|e| e.contains("/soulshale plugins enable wasm:chat")),
        "the answer names the way back"
    );
    let found = hosted.host.find_targets("Chat");
    assert_eq!(found.len(), 1);
    assert!(!found[0].running && found[0].key == "wasm:chat");
    assert_eq!(inner.off.set("wasm:chat", false), Ok(()));
    let again = hosted.child("chat");
    let found = hosted.host.find_targets("wasm:chat");
    assert!(found.len() == 1 && found[0].running);

    // A crashed one stays known after its layer removed it.
    let crashed = soulshale_abi::hosting::child_state::CRASHED;
    for state in [crashed, soulshale_abi::hosting::child_state::DISABLED] {
        assert!(
            inner
                .set_child_state(&hosted.layer, again.abi_id, state)
                .is_ok()
        );
    }
    assert!(inner.remove_child(&hosted.layer, again.abi_id).is_ok());
    assert!(hosted.host.find_targets("chat").iter().any(|t| !t.running));
}

extern "C" fn no_generator(
    _: *mut std::ffi::c_void,
    _: *const slots::GenWorld,
    _: *mut *mut std::ffi::c_void,
) -> soulshale_abi::Status {
    status::OK
}

extern "C" fn destroy(_: *mut std::ffi::c_void) {}

extern "C" fn steps(_: *mut std::ffi::c_void, _: *mut slots::GenStepMask) -> soulshale_abi::Status {
    status::OK
}

extern "C" fn run_step(
    _: *mut std::ffi::c_void,
    _: u32,
    _: Items<slots::GenChunk>,
) -> soulshale_abi::Status {
    status::OK
}

/// The generator of a removed child makes no chunks: a child that takes its id does not own it.
#[test]
fn a_generator_goes_with_its_child() {
    let hosted = Hosted::new("generator");
    let child = hosted.child("plots");
    let inner = &hosted.host.inner;
    let spec = GeneratorSpec {
        size: size_of::<GeneratorSpec>(),
        name: Str::new("plots"),
        flags: 0,
        user: std::ptr::null_mut(),
        create: no_generator,
        destroy,
        steps,
        run_step,
        biomes: None,
        populate: None,
        populate_with_data: None,
        densities: None,
        features: None,
        spawn: None,
        feature_factors: None,
        carvers: None,
        populates: None,
    };
    assert!(inner.add_generator(&child, "plots", &spec).is_ok());
    let owner = || {
        let named = hosted.host.named_generator("plots");
        named.map(|g| g.plugin().to_owned())
    };
    assert_eq!(owner().as_deref(), Some("plots"));
    // The list leaves a disabled one out, whose worlds keep their generator.
    let listed = || {
        let generators = hosted.host.generators().into_iter();
        generators
            .map(|(name, g)| [name, g.plugin().to_owned()])
            .collect::<Vec<_>>()
    };
    assert_eq!(listed(), [["plots", "plots"]]);
    let disabled = soulshale_abi::hosting::child_state::DISABLED;
    let set = inner.set_child_state(&hosted.layer, child.abi_id, disabled);
    assert!(set.is_ok() && listed().is_empty());
    assert!(inner.remove_child(&hosted.layer, child.abi_id).is_ok());
    let _again = hosted.child("plots");
    assert_eq!(owner(), None);
}

extern "C" fn never(_: *mut std::ffi::c_void) -> soulshale_abi::Bool {
    0
}

extern "C" fn ignore(_: *mut std::ffi::c_void, _: Ctx, _: *mut EventHeader) -> i32 {
    status::OK
}

/// A join gate holds joins while its child runs and hears of them, and goes with the child.
#[test]
fn a_join_gate_ends_with_its_child() {
    static DROPS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    extern "C" fn count(_: *mut std::ffi::c_void) {
        DROPS.fetch_add(1, Ordering::SeqCst);
    }
    let hosted = Hosted::new("join-gate");
    let on = HostCall {
        inner: &hosted.host.inner,
        plugin: &hosted.layer,
    };
    let gate = JoinGate {
        size: size_of::<JoinGate>(),
        ready: never,
        drop: Some(count),
        user: std::ptr::null_mut(),
    };
    let guest = hosted.child("guest");
    let child = guest.abi_id;
    assert!(hosted.host.joins_ready());
    assert!(on.set_join_gate(child, Some(&gate)).is_ok());
    // Only while it hears of joins.
    assert!(hosted.host.joins_ready());
    let hears = |plugin, kind| {
        let added = hosted.call(plugin).subscribe(&SubscribeSpec {
            size: size_of::<SubscribeSpec>(),
            kind,
            priority: 0,
            flags: 0,
            run: ignore,
            drop: None,
            user: std::ptr::null_mut(),
        });
        added.expect("the handler is added")
    };
    // Of the join, or that the player arrives in the world.
    for kind in [event::PLAYER_JOIN, event::ENTITY_WORLD_CHANGE] {
        let handler = hears(&guest, kind);
        assert!(!hosted.host.joins_ready());
        assert!(hosted.call(&guest).unsubscribe(handler).is_ok());
        assert!(hosted.host.joins_ready());
    }
    // Its hosting plugin may pass the event on.
    hears(&hosted.layer, event::PLAYER_JOIN);
    assert!(!hosted.host.joins_ready());
    // A new one replaces it.
    assert!(on.set_join_gate(child, Some(&gate)).is_ok());
    assert_eq!(DROPS.load(Ordering::SeqCst), 1);
    assert!(on.set_child_state(child, child_state::DISABLED).is_ok());
    assert!(hosted.host.joins_ready());
    assert!(on.set_child_state(child, child_state::ENABLED).is_ok());
    assert!(!hosted.host.joins_ready());
    assert!(on.remove_child(child).is_ok());
    assert_eq!(DROPS.load(Ordering::SeqCst), 2);
    assert!(hosted.host.joins_ready());
    assert!(on.set_join_gate(child, Some(&gate)).is_err());
    assert_eq!(DROPS.load(Ordering::SeqCst), 2);
}

/// A child's lifecycle runs in its hosting plugin's context: what either gets a handle of, both may
/// use, but no other child and no other plugin.
#[test]
fn handles_are_shared_with_the_hosting_plugin_only() {
    use crate::api::may_use_handle;
    let hosted = Hosted::new("handles");
    let [one, other] = ["one", "other"].map(|id| Some(hosted.child(id).abi_id));
    let layer = Some(hosted.layer.abi_id);
    let stranger =
        Some(crate::api::route::tests::plugin_named(&hosted.host, "stranger", None).abi_id);
    assert!(may_use_handle(one, one) && may_use_handle(None, None));
    assert!(may_use_handle(one, layer) && may_use_handle(layer, one));
    for (caller, owner) in [
        (one, other),
        (stranger, layer),
        (one, stranger),
        (one, None),
    ] {
        assert!(!may_use_handle(caller, owner), "{caller:?} {owner:?}");
    }
}

/// Whatever thread runs a child's code, its hosting plugin holds a lock for it.
#[test]
fn a_childs_calls_never_wait_for_a_world() {
    let hosted = Hosted::new("world-waits");
    let guest = hosted.child("guest");
    assert!(!Caller::new(&guest).may_wait_for_world());
    assert!(Caller::new(&hosted.layer).may_wait_for_world());
    let inside = guest.call("a task", || {
        // Also of what another plugin does for it.
        i32::from(Caller::new(&hosted.layer).may_wait_for_world())
    });
    assert_eq!(inside, 0);
}
