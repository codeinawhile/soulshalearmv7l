//! `may` with the block and the kind of entity a question names.

#![allow(clippy::unwrap_used, reason = "a test: a failed step fails it")]

use std::ffi::c_void;

use soulshale_abi::services::{
    ProtectionQuery, ProtectionSpec, protection_action::INTERACT, protection_answer::ABSTAIN,
    protection_answer::DENY, service_priority,
};
use soulshale_abi::{BlockPos, Status, Uuid, WorldHandle, block_state, size_of, status};

use crate::PluginHost;
use crate::api::HostCall;
use crate::api::route::tests::plugin_named;
use crate::api::services::ServicesHost as _;
use crate::lockcheck::CheckedMutex;

/// The record of plugins built before 1.3.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct OldQuery {
    size: u32,
    action: u32,
    player: Uuid,
    world: WorldHandle,
    pos: BlockPos,
    target: Uuid,
}

const OLD: OldQuery = OldQuery {
    size: size_of::<OldQuery>(),
    action: INTERACT,
    player: Uuid::from_u128(7),
    world: WorldHandle {
        index: 1,
        generation: 1,
    },
    pos: BlockPos { x: 1, y: 2, z: 3 },
    target: Uuid::from_u128(5),
};

fn query(state: u32, entity_type: u32) -> ProtectionQuery {
    ProtectionQuery {
        size: size_of::<ProtectionQuery>(),
        action: OLD.action,
        player: OLD.player,
        world: OLD.world,
        pos: OLD.pos,
        target: OLD.target,
        state,
        entity_type,
    }
}

/// A provider that answers always the same and keeps what it was asked.
struct Recorder<Q> {
    answer: u32,
    asked: CheckedMutex<Vec<Q>>,
}

impl<Q> Recorder<Q> {
    fn new(answer: u32) -> Recorder<Q> {
        Recorder {
            answer,
            asked: CheckedMutex::new("test.asked", Vec::new()),
        }
    }

    fn asked(&self) -> Vec<Q> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }
}

/// `Q`: the record as the provider knows it.
unsafe extern "C" fn check<Q: Copy>(
    user: *mut c_void,
    query: *const ProtectionQuery,
    out: *mut u32,
) -> Status {
    // SAFETY: the test's recorder; the host's arguments are valid for the call, and `Q` is the
    // query's record or its beginning.
    let (recorder, query, out) =
        unsafe { (&*user.cast::<Recorder<Q>>(), *query.cast::<Q>(), &mut *out) };
    recorder.asked.lock().unwrap().push(query);
    *out = recorder.answer;
    status::OK
}

fn register<Q: Copy>(host: &PluginHost, id: &'static str, priority: u32, recorder: &Recorder<Q>) {
    let plugin = plugin_named(host, id, None);
    let call = HostCall {
        inner: &host.inner,
        plugin: &plugin,
    };
    call.protection_register(&ProtectionSpec {
        size: size_of::<ProtectionSpec>(),
        priority,
        user: std::ptr::from_ref(recorder).cast_mut().cast(),
        drop: None,
        check: check::<Q>,
    })
    .unwrap();
}

/// Providers in a row, the last built before 1.3: each gets what the caller names in a
/// full record, and what it does not name, or cannot, as `NONE` and 0.
#[test]
fn providers_get_the_block_and_the_kind_of_entity() {
    let host = PluginHost::empty();
    let first = Recorder::<ProtectionQuery>::new(ABSTAIN);
    let second = Recorder::<ProtectionQuery>::new(ABSTAIN);
    let old = Recorder::<OldQuery>::new(DENY);
    register(&host, "first", service_priority::HIGHEST, &first);
    register(&host, "second", service_priority::HIGH, &second);
    register(&host, "old", service_priority::LOW, &old);
    let asker = plugin_named(&host, "asker", None);
    let call = HostCall {
        inner: &host.inner,
        plugin: &asker,
    };
    // The records have no equality of their own: their texts are compared.
    let full = OldQuery {
        size: size_of::<ProtectionQuery>(),
        ..OLD
    };
    let expect = |state: u32, entity_type: u32, what: &str| {
        let named = format!("{:?}", [query(state, entity_type)]);
        for provider in [&first, &second] {
            assert_eq!(format!("{:?}", provider.asked()), named, "{what}");
        }
        assert_eq!(
            format!("{:?}", old.asked()),
            format!("{:?}", [full]),
            "{what}"
        );
    };

    assert!(!call.may(&query(70, 9)).unwrap());
    expect(70, 9, "both named");
    assert!(!call.may(&query(block_state::NONE, 0)).unwrap());
    expect(block_state::NONE, 0, "nothing named");
    assert!(!call.may(&query(0, 9)).unwrap());
    expect(block_state::NONE, 9, "air names no block");

    // A caller built before 1.3; what lies behind its record is not read.
    let mut short = query(70, 9);
    short.size = size_of::<OldQuery>();
    assert!(!call.may(&short).unwrap());
    expect(block_state::NONE, 0, "an old caller");
    short.size -= 1;
    let refused = call.may(&short).map_err(|e| e.code);
    assert_eq!(refused, Err(status::INVALID_ARGUMENT));
    assert!(first.asked().is_empty());
}
