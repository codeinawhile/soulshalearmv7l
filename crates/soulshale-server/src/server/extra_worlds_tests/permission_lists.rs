//! `commands.grant_many`: a list of nodes is one grant with one command tree and one event, and
//! nothing is granted when one of them is invalid.

use soulshale_abi::commands::permission_flag::WITHOUT_OWN_GRANTS;
use soulshale_abi::events::permission_change::{ANNOUNCED, EXPIRED, GRANTED, REVOKED};
use soulshale_plugin::raw::commands::{grant, has_permission, revoke};
use soulshale_plugin::slots::Permission;
use soulshale_plugin::{ErrorCode, Load, Player, Plugin, event, grant_many};

use super::permission_provider::Trees;
use super::*;

/// An event: the node, the change and all nodes.
type Heard = (String, u32, Vec<String>);

/// The events since the last look.
static CHANGED: Mutex<Vec<Heard>> = Mutex::new(Vec::new());

struct Presets;

impl Plugin for Presets {
    fn load(load: &mut Load<Self>) -> soulshale_plugin::Result<Self> {
        load.on::<event::PermissionsChanged>().handle(|_, _, e| {
            let nodes = e.nodes().into_iter().map(str::to_owned).collect();
            let heard = (e.node().to_owned(), e.change(), nodes);
            CHANGED.lock().unwrap().push(heard);
            Ok(())
        })?;
        Ok(Self)
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Presets>>()
}

#[test]
fn a_list_of_nodes_is_granted_with_one_tree_and_one_event() {
    if !own_process::is_own(
        module_path!(),
        "a_list_of_nodes_is_granted_with_one_tree_and_one_event",
    ) {
        return;
    }
    let (dir, mut server) = start("permission-lists", "");
    let host = server.global.plugin.plugins.clone();
    let manifest = "id = \"presets\"\nname = \"presets\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"presets\"\n";
    host.load_linked(manifest, entry).expect("the plugin loads");
    host.reload_linked("presets", entry, &mut lent::LentWorlds::new(&mut server))
        .expect("the plugin runs");
    // The SDK's hook logs panics in the plugin's name: this test's own would not be seen.
    drop(std::panic::take_hook());
    let sink = Arc::new(Trees::default());
    let _inbound = server.join_unread("Alice", 1, Some(sink.clone()), 2);
    server.step_until_held(WorldId(0), 1);
    // What came within some ticks: the events and the number of command trees.
    let look = |server: &mut Server| {
        for _ in 0..4 {
            server.step_once();
        }
        let trees = std::mem::take(&mut *sink.0.lock().unwrap());
        (std::mem::take(&mut *CHANGED.lock().unwrap()), trees)
    };
    look(&mut server);
    let alice = Uuid::from_u128(1);
    let names: Vec<String> = (100..270).map(|n| format!("build.n{n}")).collect();
    let nodes: Vec<&str> = names.iter().map(String::as_str).collect();
    let has = |node: &str| has_permission(alice, node).unwrap();
    let all = || (vec![(String::new(), ANNOUNCED, names.clone())], 1);
    let nothing = (Vec::new(), 0);

    let list = grant_many(alice, &nodes, true, 0).unwrap();
    assert!(nodes.iter().all(|n| has(n)));
    assert_eq!(look(&mut server), all(), "granted");
    let states = |flags| Player::new(alice).permission_states(&nodes, flags).unwrap();
    assert_eq!(states(0), vec![Permission::Allow; 170]);
    assert_eq!(states(WITHOUT_OWN_GRANTS), [Permission::Undefined; 170]);
    revoke(list).unwrap();
    assert!(!nodes.iter().any(|n| has(n)));
    assert_eq!(look(&mut server), all(), "revoked");
    assert_eq!(revoke(list).unwrap_err().code(), ErrorCode::NotFound);

    grant_many(alice, &nodes, true, 6).unwrap();
    assert_eq!(look(&mut server), all(), "granted for a while");
    assert_eq!(look(&mut server), all(), "ran out");
    assert!(!nodes.iter().any(|n| has(n)));

    // A list of one node is an ordinary grant.
    let single = |change| (vec![("a.b".into(), change, vec!["a.b".into()])], 1);
    for list in [true, false] {
        let id = if list {
            grant_many(alice, &["a.b", "a.b"], true, 0).unwrap()
        } else {
            grant(alice, "a.b", true, 0).unwrap()
        };
        assert_eq!(look(&mut server), single(GRANTED));
        revoke(id).unwrap();
        assert_eq!(look(&mut server), single(REVOKED));
    }
    grant(alice, "a.b", true, 1).unwrap();
    let (events, trees) = look(&mut server);
    let changes: Vec<u32> = events.iter().map(|e| e.1).collect();
    assert_eq!((changes, trees), (vec![GRANTED, EXPIRED], 2));

    // One bad entry and nothing is granted.
    let long = "n".repeat(257);
    let many = vec!["build.n1"; 4097];
    for bad in [&["build.ok", ""][..], &["build.ok", &long], &[], &many] {
        let error = grant_many(alice, bad, true, 0).unwrap_err();
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
    }
    let offline = grant_many(Uuid::from_u128(99), &nodes, true, 0).unwrap_err();
    assert_eq!(offline.code(), ErrorCode::NotFound);
    assert!(!has("build.ok") && !has("build.n1"));
    assert_eq!(look(&mut server), nothing);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
