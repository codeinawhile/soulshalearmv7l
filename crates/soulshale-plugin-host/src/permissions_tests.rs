//! Permission checks with a native provider: what counts as set, as a default and as failed.

#![allow(clippy::expect_used, reason = "a test: a failed step fails it")]

use std::ffi::c_void;

use soulshale_abi::commands::{permission, permission_default};
use soulshale_abi::events::{PermissionsEvent, SubscribeSpec, event, permission_change};
use soulshale_abi::{Ctx, EventHeader, Status, Str, Uuid, priority, status};

use crate::api::route::tests::plugin_named;
use crate::lockcheck::CheckedMutex;
use crate::permissions::{has_permission, permission_answer, permission_state, permission_states};
use crate::{Nodes, PermissionCheck, PermissionProvider, PluginHost, Shared};

const PLAYER: u128 = 1;

fn nodes(list: &[&str]) -> Nodes {
    Nodes::new(list).expect("valid nodes")
}

/// A provider with the wildcard `shop.*`, the denied node `shop.admin`, defaults of its own
/// and nodes it fails for.
unsafe extern "C" fn provide(
    _user: *mut c_void,
    _player: Uuid,
    node: Str,
    out: *mut u32,
) -> Status {
    // SAFETY: the host passes a valid node and output.
    let (node, out) = unsafe { (node.to_str().expect("a node"), &mut *out) };
    *out = match node {
        "shop.admin" => permission::DENY,
        "kit.on" => permission::ALLOW_BY_DEFAULT,
        "kit.off" | "soulshale.command.kept" => permission::DENY_BY_DEFAULT,
        "vanillite.command.old" | "vanillite.command.kept" => permission::ALLOW,
        "away.node" | "soulshale.command.away" | "soulshale.command.old_set" => permission::UNKNOWN,
        "vanillite.command.old_set" => permission::DENY,
        "broken.answer" => 99,
        "broken.call" => return status::ERROR,
        _ if node.starts_with("shop.") => permission::ALLOW,
        _ => permission::UNDEFINED,
    };
    status::OK
}

fn host_with_provider() -> PluginHost {
    let host = PluginHost::empty();
    let plugin = plugin_named(&host, "perms", None);
    *host.inner.permission.write().expect("the slot") = Some(PermissionProvider {
        plugin: plugin.local,
        check: PermissionCheck::Plain(provide),
        user: Shared(std::ptr::null_mut()),
    });
    host
}

fn state(host: &PluginHost, node: &str) -> Result<u32, Status> {
    permission_state(&host.inner, PLAYER, node).map_err(|e| e.code)
}

/// `has_permission` for a player who is no operator and for an operator.
fn has(host: &PluginHost, node: &str) -> (bool, bool) {
    let has = |operator| has_permission(&host.inner, PLAYER, node, operator, None);
    (has(false), has(true))
}

#[test]
fn only_what_somebody_set_is_allowed_or_denied() {
    let host = host_with_provider();
    for (node, expected, granted) in [
        ("shop.buy", permission::ALLOW, (true, true)),
        ("shop.admin", permission::DENY, (false, false)),
        ("other.node", permission::UNDEFINED, (false, true)),
        (
            "bukkit.command.plugins",
            permission::UNDEFINED,
            (true, true),
        ),
        // A provider that cannot tell leaves it to the default as well.
        ("away.node", permission::UNDEFINED, (false, true)),
        ("kit.on", permission::UNDEFINED, (true, true)),
        ("kit.off", permission::UNDEFINED, (false, false)),
        // The node's old name counts only where the provider does not know the new one.
        ("soulshale.command.old", permission::ALLOW, (true, true)),
        (
            "soulshale.command.kept",
            permission::UNDEFINED,
            (false, false),
        ),
    ] {
        assert_eq!(state(&host, node), Ok(expected), "{node}");
        assert_eq!(has(&host, node), granted, "{node}");
    }
    let answer = |node| permission_answer(&host.inner, PLAYER, node, true, None);
    assert_eq!(answer("kit.off"), Some(false));
    assert_eq!(answer("other.node"), None);
}

#[test]
fn a_failed_provider_is_an_error_and_denies() {
    let host = host_with_provider();
    for node in ["broken.answer", "broken.call"] {
        assert_eq!(state(&host, node), Err(status::ERROR), "{node}");
        assert_eq!(has(&host, node), (false, false), "{node}");
    }
}

#[test]
fn defaults_and_operators_are_not_set_but_grants_are() {
    let host = PluginHost::empty();
    let plugin = plugin_named(&host, "kits", None);
    for (node, default, granted) in [
        ("kits.true", permission_default::TRUE, (true, true)),
        ("kits.false", permission_default::FALSE, (false, false)),
        ("kits.op", permission_default::OP, (false, true)),
        ("kits.not_op", permission_default::NOT_OP, (true, false)),
    ] {
        let registered = host.inner.register_permission(&plugin, node, default);
        assert!(registered.is_ok(), "{node}");
        assert_eq!(state(&host, node), Ok(permission::UNDEFINED), "{node}");
        assert_eq!(has(&host, node), granted, "{node}");
    }
    let grants = &host.inner.grants;
    grants.add("kits", PLAYER, nodes(&["kits.true"]), false, None);
    grants.add("kits", PLAYER, nodes(&["kits.false"]), true, None);
    assert_eq!(state(&host, "kits.true"), Ok(permission::DENY));
    assert_eq!(state(&host, "kits.false"), Ok(permission::ALLOW));
}

#[test]
fn a_plugin_may_ask_for_a_list_without_its_own_grants() {
    use permission::{ALLOW, DENY, UNDEFINED};
    let host = host_with_provider();
    let grants = &host.inner.grants;
    let list = [
        "shop.admin",
        "other.node",
        "shop.buy",
        "kit.on",
        "soulshale.command.old",
        "shop.admin",
    ];
    let ask = |list: &[&str], without| {
        permission_states(&host.inner, PLAYER, list, without, false).map_err(|e| e.code)
    };
    let set = [DENY, UNDEFINED, ALLOW, UNDEFINED, ALLOW, DENY];
    assert_eq!(ask(&list, None), Ok(set.to_vec()));
    assert_eq!(ask(&list, Some("kits")), Ok(set.to_vec()));

    // The plugin's own grant hides the provider's denial, unless it is left out.
    grants.add("kits", PLAYER, nodes(&list), true, None);
    assert_eq!(ask(&list, None), Ok(vec![ALLOW; 6]));
    assert_eq!(ask(&list, Some("kits")), Ok(set.to_vec()));

    // The newest grant of another plugin still answers, whether it is older or newer.
    for value in [true, false] {
        grants.add("events", PLAYER, nodes(&["other.node"]), value, None);
        grants.add("kits", PLAYER, nodes(&["other.node"]), true, None);
        let other = if value { ALLOW } else { DENY };
        assert_eq!(ask(&["other.node"], Some("kits")), Ok(vec![other]));
        assert_eq!(ask(&["other.node"], None), Ok(vec![ALLOW]));
    }
    assert_eq!(ask(&["other.node"], Some("events")), Ok(vec![ALLOW]));

    // No answer at all when the provider fails for one node, but only if it is asked for it.
    for broken in ["broken.answer", "broken.call"] {
        let list = ["shop.buy", broken, "shop.admin"];
        grants.add("kits", PLAYER, nodes(&[broken]), true, None);
        assert_eq!(ask(&list, Some("kits")), Err(status::ERROR), "{broken}");
        assert_eq!(ask(&list, None), Ok(vec![ALLOW; 3]), "{broken}");
    }
}

#[test]
fn what_the_provider_cannot_tell_is_unknown_for_who_asks_for_it() {
    use permission::{ALLOW, DENY, UNDEFINED, UNKNOWN};
    let list = [
        "away.node",
        "other.node",
        "kit.on",
        "shop.buy",
        "soulshale.command.away",
        "soulshale.command.old_set",
    ];
    let ask = |host: &PluginHost, list: &[&str], known| {
        let states = permission_states(&host.inner, PLAYER, list, Some("kits"), known);
        states.map_err(|e| e.code)
    };
    let host = host_with_provider();
    let states = [UNKNOWN, UNDEFINED, UNDEFINED, ALLOW, UNKNOWN, DENY];
    assert_eq!(ask(&host, &list, true), Ok(states.to_vec()));
    let states = [UNDEFINED, UNDEFINED, UNDEFINED, ALLOW, UNDEFINED, DENY];
    assert_eq!(ask(&host, &list, false), Ok(states.to_vec()));
    let failed = ask(&host, &["away.node", "broken.call"], true);
    assert_eq!(failed, Err(status::ERROR));

    // What the server knows itself still counts, but not a grant that is left out.
    let grants = &host.inner.grants;
    for value in [true, false] {
        grants.add("events", PLAYER, nodes(&["away.node"]), value, None);
        let known = if value { ALLOW } else { DENY };
        assert_eq!(ask(&host, &["away.node"], true), Ok(vec![known]));
        assert_eq!(has(&host, "away.node"), (value, value));
    }
    grants.add(
        "kits",
        PLAYER,
        nodes(&["soulshale.command.away"]),
        true,
        None,
    );
    let left_out = ask(&host, &["soulshale.command.away"], true);
    assert_eq!(left_out, Ok(vec![UNKNOWN]));

    // Nobody to ask: nobody set it.
    let empty = PluginHost::empty();
    assert_eq!(ask(&empty, &["away.node"], true), Ok(vec![UNDEFINED]));
}

#[test]
fn only_the_provider_announces_and_a_tick_joins_its_announcements() {
    let host = host_with_provider();
    let provider = host.inner.permission.read().expect("the slot");
    let provider = provider.as_ref().expect("a provider").plugin;
    let other = plugin_named(&host, "other", None).local;
    let announce = |plugin, player, commands| {
        let announced = host.inner.announce_permissions(plugin, player, commands);
        announced.map_err(|e| e.code)
    };
    assert_eq!(announce(other, None, true), Err(status::DENIED));
    assert!(host.take_announced_permissions().is_none());

    for (player, commands) in [(1, true), (1, false), (2, false)] {
        assert_eq!(announce(provider, Some(player), commands), Ok(()));
    }
    let announced = host.take_announced_permissions().expect("announcements");
    let concerns = [1, 2, 3].map(|player| announced.concerns(player));
    assert_eq!(concerns, [Some(true), Some(false), None]);
    assert!(host.take_announced_permissions().is_none());

    assert_eq!(announce(provider, Some(1), true), Ok(()));
    assert_eq!(announce(provider, None, false), Ok(()));
    let announced = host.take_announced_permissions().expect("announcements");
    let concerns = [1, 2].map(|player| announced.concerns(player));
    assert_eq!(concerns, [Some(true), Some(false)]);
}

#[test]
fn a_list_of_nodes_is_one_grant() {
    let host = PluginHost::empty();
    let grants = &host.inner.grants;
    let list = nodes(&["kit.c", "kit.a", "kit.b", "kit.a"]);
    assert_eq!(list.as_slice(), ["kit.a", "kit.b", "kit.c"]);
    let many = grants.add("kits", PLAYER, list.clone(), true, None);
    let one = grants.add("kits", PLAYER, nodes(&["kit.b"]), false, Some(5));
    assert_eq!(grants.count("kits", PLAYER), 4);
    let answers = || ["kit.a", "kit.b", "kit.c", "kit"].map(|n| grants.answer(PLAYER, n));
    let yes = Some(true);
    assert_eq!(answers(), [yes, Some(false), yes, None], "the newest wins");
    assert_eq!(grants.answer(2, "kit.a"), None, "another player");

    assert_eq!(grants.revoke("other", many), None);
    assert_eq!(grants.expire(5), [(PLAYER, nodes(&["kit.b"]))]);
    assert_eq!(answers(), [yes, yes, yes, None]);
    assert_eq!(grants.revoke("kits", one), None, "it ran out");
    assert_eq!(grants.revoke("kits", many), Some((PLAYER, list)));
    assert_eq!(answers(), [None; 4]);
}

#[test]
fn lists_and_single_grants_that_share_a_node_end_in_any_order() {
    // Each grant alone and the same nodes in lists: the answers agree after every step. A
    // wildcard and a node with a minus are names like any other.
    let names = ["kit.a", "kit.b", "kit.*", "-kit.a", "*"];
    let steps = [
        (&names[..3], true),
        (&names[1..], false),
        (&names[1..2], true),
        (&names[..], false),
    ];
    for order in [[0, 1, 2, 3], [3, 2, 1, 0], [1, 3, 0, 2], [2, 0, 3, 1]] {
        let (lists, singles) = (PluginHost::empty(), PluginHost::empty());
        let (lists, singles) = (&lists.inner.grants, &singles.inner.grants);
        let same = || {
            for node in names.iter().chain(&["kit.c", "kit", "kit.a.b"]) {
                let answer = lists.answer(PLAYER, node);
                assert_eq!(answer, singles.answer(PLAYER, node), "{node}");
            }
        };
        let handles = steps.map(|(list, value)| {
            let many = lists.add("kits", PLAYER, nodes(list), value, None);
            let one = |n: &&str| singles.add("kits", PLAYER, nodes(&[*n]), value, None);
            let single: Vec<u64> = list.iter().map(one).collect();
            same();
            (many, single)
        });
        for step in order {
            let (many, single) = &handles[step];
            assert!(lists.revoke("kits", *many).is_some());
            for one in single {
                assert!(singles.revoke("kits", *one).is_some());
            }
            same();
        }
        assert_eq!(lists.count("kits", PLAYER), 0);
        assert!(names.iter().all(|n| lists.answer(PLAYER, n).is_none()));
    }
}

#[test]
fn lists_end_with_their_plugin_and_their_player() {
    let host = PluginHost::empty();
    let grants = &host.inner.grants;
    let list = nodes(&["kit.a", "kit.b"]);
    for plugin in ["kits", "kits", "shop"] {
        grants.add(plugin, PLAYER, list.clone(), plugin == "kits", None);
    }
    grants.add("shop", 2, list.clone(), true, None);
    let ended = [(PLAYER, list.clone()), (PLAYER, list)];
    assert_eq!(host.drop_plugin_grants("kits"), ended);
    let answers = |player| ["kit.a", "kit.b"].map(|n| grants.answer(player, n));
    assert_eq!(answers(PLAYER), [Some(false); 2], "the other plugin's");
    host.drop_player_grants(PLAYER);
    assert_eq!((answers(PLAYER), answers(2)), ([None; 2], [Some(true); 2]));
}

/// The record as plugins built before events 1.83 know it.
#[repr(C)]
struct OldEvent {
    header: EventHeader,
    player: Uuid,
    node: Str,
    change: u32,
}

/// What a listener sees of an event: node, change and the names in `nodes`.
type Seen = (String, u32, Vec<String>);

/// Each event as an old listener sees it and as a new one does.
static HEARD: CheckedMutex<Vec<[Seen; 2]>> = CheckedMutex::new("test.heard", Vec::new());

#[allow(
    clippy::cast_ptr_alignment,
    reason = "the header is the first field of the host's aligned record"
)]
extern "C" fn hear(_: *mut c_void, _: Ctx, event: *mut EventHeader) -> Status {
    let text = |s: Option<&str>| s.expect("a node").to_owned();
    // SAFETY: the host passes the whole record of the subscribed kind, which begins with the old
    // one, and its strings and list are valid during the call.
    let seen = unsafe {
        let (old, new) = (
            &*event.cast::<OldEvent>(),
            &*event.cast::<PermissionsEvent>(),
        );
        let names = new.nodes.as_slice().iter();
        let names = names.map(|n| text(n.to_str())).collect();
        [
            (text(old.node.to_str()), old.change, Vec::new()),
            (text(new.node.to_str()), new.change, names),
        ]
    };
    HEARD.lock().expect("the list").push(seen);
    status::OK
}

#[test]
fn a_list_is_any_node_for_an_old_listener_and_named_for_a_new_one() {
    use permission_change::{ANNOUNCED, GRANTED};
    let host = PluginHost::empty();
    let plugin = plugin_named(&host, "listener", None);
    let spec = SubscribeSpec {
        size: soulshale_abi::size_of::<SubscribeSpec>(),
        kind: event::PERMISSIONS_CHANGED,
        priority: priority::NORMAL,
        flags: 0,
        run: hear,
        drop: None,
        user: std::ptr::null_mut(),
    };
    assert!(host.inner.events.add(&plugin, &spec).is_ok());
    let (one, two) = (nodes(&["kit.a"]), nodes(&["kit.a", "kit.b"]));
    for (names, change, node, seen) in [
        (one.as_slice(), GRANTED, "kit.a", GRANTED),
        (two.as_slice(), GRANTED, "", ANNOUNCED),
        (&[], ANNOUNCED, "", ANNOUNCED),
    ] {
        host.permissions_changed(PLAYER, names, change);
        let old = (node.to_owned(), seen, Vec::new());
        let new = (node.to_owned(), seen, names.to_vec());
        let heard = std::mem::take(&mut *HEARD.lock().expect("the list"));
        assert_eq!(heard, [[old, new]]);
    }
}
