//! Join gates (`hosting.set_join_gate`): what a hosting plugin answers when the server asks
//! whether a child can take a join event now. A world asks before it places a player; on "no" only
//! that player waits, not the world.

use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};

use soulshale_abi::events::event;
use soulshale_abi::hosting::JoinGateFn;
use soulshale_abi::status;

use crate::events::bus::Slot;
use crate::lockcheck::CheckedMutex;
use crate::user::UserData;
use crate::{Plugin, PluginHost};

/// The events a plugin gets while a world places a joining player: the join itself, and that the
/// player arrives in the world.
const JOIN_EVENTS: [u32; 2] = [event::PLAYER_JOIN, event::ENTITY_WORLD_CHANGE];

/// The gate of a child.
struct Gate {
    child: Arc<Plugin>,
    ready: JoinGateFn,
    user: UserData,
}

/// The gates of a host's plugins, at most one per child.
pub(crate) struct JoinGates(CheckedMutex<Vec<Arc<Gate>>>);

impl Default for JoinGates {
    fn default() -> Self {
        JoinGates(CheckedMutex::new("host.join_gates", Vec::new()))
    }
}

impl JoinGates {
    /// Sets the gate of `child`, or clears it with `None`. Refused for a removed child.
    pub(crate) fn set(
        &self,
        child: &Arc<Plugin>,
        gate: Option<(JoinGateFn, UserData)>,
    ) -> crate::api::Result<()> {
        let old = {
            let mut gates = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            // Checked under the lock: `remove_plugin` after the flag is set finds what got in.
            if child.removed.load(Ordering::Acquire) {
                if let Some((_, user)) = gate {
                    user.refuse();
                }
                return Err(crate::api::Error::invalid("unknown plugin id"));
            }
            let old = gates
                .iter()
                .position(|g| g.child.local == child.local)
                .map(|i| gates.swap_remove(i));
            if let Some((ready, user)) = gate {
                gates.push(Arc::new(Gate {
                    child: Arc::clone(child),
                    ready,
                    user,
                }));
            }
            old
        };
        // Outside the lock: the last owner calls the plugin's drop.
        drop(old);
        Ok(())
    }

    /// Drops the gate of the plugin `local`.
    pub(crate) fn remove_plugin(&self, local: u32) {
        let old = {
            let mut gates = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            gates
                .iter()
                .position(|g| g.child.local == local)
                .map(|i| gates.swap_remove(i))
        };
        drop(old);
    }

    /// Drops every gate, while the plugins' code is still there.
    pub(crate) fn clear(&self) {
        let old = std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner));
        drop(old);
    }
}

impl PluginHost {
    /// Whether plugins hear when a player joins ([`JOIN_EVENTS`]).
    pub fn hears_joins(&self) -> bool {
        JOIN_EVENTS.iter().any(|kind| self.wants(*kind))
    }

    /// Whether every plugin with a join gate can take the events of a join now. All of them are
    /// asked, also after a "no": each keeps itself free from its question on, so they get free
    /// together.
    /// A child that is disabled or fails to answer holds nobody up, nor does one that no longer
    /// hears of joins, itself or through its hosting plugin.
    pub fn joins_ready(&self) -> bool {
        let lists = JOIN_EVENTS.map(|kind| self.inner.events.list(Slot::of(kind)?));
        if lists.iter().all(Option::is_none) {
            return true;
        }
        let mut gates = self
            .inner
            .join_gates
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        gates.retain(|gate| {
            let host = gate.child.parent.as_ref().map(|p| p.local);
            let mut handlers = lists.iter().flatten().flat_map(|list| list.iter());
            handlers.any(|h| h.plugin == gate.child.local || Some(h.plugin) == host)
        });
        let mut all = true;
        for gate in &gates {
            let mut ready = true;
            // Without the plugin's lock: whoever holds it may be what keeps the child busy.
            gate.child.call_unlocked("its join gate", || {
                // SAFETY: the plugin's function with its data, which `gate` keeps for the call.
                ready = unsafe { (gate.ready)(gate.user.ptr()) } != 0;
                status::OK
            });
            all &= ready;
        }
        all
    }
}
