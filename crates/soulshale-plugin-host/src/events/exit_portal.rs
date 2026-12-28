//! `PORTAL_CREATE` of the End's exit portal (`portal_kind::END`, events 1.77): who hears it, and
//! that a handler that failed does not take the way out of the End away.

use std::sync::Arc;

use super::bus::Subscriber;

/// The minor version of `soulshale.events` that brought `PortalCreateEvent::kind`.
const SINCE: u16 = 77;

/// Those of `list` that know the exit portal: an older plugin would take it for a nether portal,
/// and one that refuses those would leave the End without a way out. For the same reason a
/// handler that fails does not cancel it.
pub(super) fn hearing(list: &[Subscriber]) -> Arc<[Subscriber]> {
    list.iter()
        .filter(|s| s.knows >= SINCE)
        .cloned()
        .map(|mut s| {
            s.spares = true;
            s
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use soulshale_abi::events::{Events, SubscribeSpec, event, portal_kind};
    use soulshale_abi::{Ctx, EventHeader, Status, priority, size_of, status};

    use super::*;
    use crate::api::route::tests::plugin_named;
    use crate::children::tests::Hosted;
    use crate::{Plugin, Settings};

    /// How often each handler ran.
    static HEARD: [AtomicU32; 4] = [const { AtomicU32::new(0) }; 4];

    /// Counts its calls (`user` is its place in [`HEARD`]) and fails, which cancels an event.
    extern "C" fn fail(user: *mut std::ffi::c_void, _: Ctx, _: *mut EventHeader) -> Status {
        HEARD[user.addr()].fetch_add(1, Ordering::Relaxed);
        status::PANICKED
    }

    fn listen(test: &Hosted, plugin: &Arc<Plugin>, at: usize) {
        let spec = SubscribeSpec {
            size: size_of::<SubscribeSpec>(),
            kind: event::PORTAL_CREATE,
            priority: priority::NORMAL,
            flags: 0,
            run: fail,
            drop: None,
            user: std::ptr::without_provenance_mut(at),
        };
        assert!(test.host.inner.events.add(plugin, &spec).is_ok());
    }

    /// Whether a portal of `kind` is cancelled, and how often each handler ran for it.
    fn create(test: &Hosted, kind: u32) -> (bool, [u32; 4]) {
        let mut event = crate::GameEvent {
            kind: event::PORTAL_CREATE,
            cause: kind,
            ..crate::GameEvent::default()
        };
        test.host.game_event(None, &mut event);
        let heard = HEARD.each_ref().map(|n| n.swap(0, Ordering::Relaxed));
        (event.cancelled, heard)
    }

    #[test]
    fn only_plugins_that_know_the_exit_portal_hear_of_it_and_a_failed_one_leaves_it() {
        let test = Hosted::with("exit-portal", Settings::default());
        let ask = |id, minor| {
            let plugin = plugin_named(&test.host, id, None);
            assert!(crate::api::root::find(&plugin, Events::NAME, 1, minor).is_ok());
            plugin
        };
        // Built before it, one that takes any version (the Java layer), and a hosted plugin
        // its layer did not ask for (a WASM guest asks through its layer, with its own id).
        let old = [ask("old", SINCE - 1), ask("any", 0), test.child("guest")];
        for (at, plugin) in old.iter().enumerate() {
            listen(&test, plugin, at);
        }
        assert_eq!(create(&test, portal_kind::END), (false, [0; 4]));
        let (cancelled, heard) = create(&test, portal_kind::NETHER);
        assert!(cancelled);
        assert_eq!(heard, [1, 1, 1, 0]);

        listen(&test, &ask("new", SINCE), 3);
        assert_eq!(create(&test, portal_kind::END), (false, [0, 0, 0, 1]));
    }
}
