//! `BLOCK_PHYSICS` in batches ([`On::batched`]): the server hands the events of one block change
//! over in one call, and the handler gets each of them as before.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

use soulshale_abi::events::{PhysicsBatchEvent, PhysicsEntry, SubscribeSpec, event};
use soulshale_abi::events::{PhysicsEvent as RawEvent, subscribe_flag as flag};
use soulshale_abi::{self as abi, EventHeader, Status, priority, status};

use super::{BlockPhysics, Event as _, Lent, PhysicsEvent};
use crate::ctx::Ctx;
use crate::entry::{Handover, Mode, drop_box, guard, report};
use crate::error::Result;
use crate::load::{On, Subscription, run_event};
use crate::raw;

impl<'l, P: Send + 'static, M: Mode<P>> On<'l, P, M, BlockPhysics> {
    /// Takes the events of one block change's neighbours in one call of the server instead of one
    /// call each. The handler stays the same and still runs once per event, in the same order.
    ///
    /// The server batches only while this is the only handler of the kind. With another one, of
    /// this plugin or of a different one, and in a WebAssembly plugin the events come one by one.
    ///
    /// A server before events 1.69 refuses such a handler.
    pub fn batched(self) -> Batched<'l, P, M> {
        Batched { on: self }
    }
}

/// A subscription to batches being built ([`On::batched`]).
#[derive(Debug)]
#[must_use = "a subscription does nothing until `handle` registers it"]
pub struct Batched<'l, P, M> {
    on: On<'l, P, M, BlockPhysics>,
}

/// Whether a handler of the plugin takes batches.
static TAKEN: AtomicBool = AtomicBool::new(false);

/// The right to take batches, for one handler at a time. With two, the second would get the whole
/// batch after the first: a write of the second would come after the first had decided about later
/// entries, on a world that was no longer the one they are about.
struct Claim;

impl Claim {
    fn take() -> Option<Claim> {
        (!TAKEN.swap(true, Ordering::AcqRel)).then(|| Claim)
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        TAKEN.store(false, Ordering::Release);
    }
}

/// A handler and what the server decides for single events, but not for the entries of a batch.
struct Entries<F> {
    handler: F,
    monitor: bool,
    _claim: Claim,
}

impl<P: Send + 'static, M: Mode<P>> Batched<'_, P, M> {
    /// [`On::handle`]: an error of the handler is logged, a panic cancels the event it was about.
    pub fn handle<F>(self, handler: F) -> Result<Subscription>
    where
        F: Fn(M::This<'_>, &Ctx<'_>, &mut PhysicsEvent<'_>) -> Result<()> + Send + Sync + 'static,
    {
        // A WebAssembly plugin does not see `PhysicsBatchEvent::changed`, so it could not end a
        // batch after a write.
        let claim = (!cfg!(target_family = "wasm")).then(Claim::take).flatten();
        let Some(claim) = claim else {
            return self.on.handle(handler);
        };
        let On {
            priority, flags, ..
        } = self.on;
        let user = Handover::new(Entries {
            handler,
            monitor: priority >= priority::MONITOR,
            _claim: claim,
        });
        let spec = SubscribeSpec {
            size: abi::size_of::<SubscribeSpec>(),
            kind: event::BLOCK_PHYSICS,
            priority,
            flags: flags | flag::BATCH | flag::BATCH_STOPS | flag::BATCH_OWN,
            run: run::<P, M, F>,
            drop: Some(drop_box::<Entries<F>>),
            user: user.user(),
        };
        // SAFETY: the functions match `user`, which stays valid until the host drops it.
        user.settle(unsafe { raw::events::subscribe(&spec) })
            .map(Subscription)
    }
}

unsafe extern "C" fn run<P, M, F>(
    user: *mut c_void,
    ctx: abi::Ctx,
    header: *mut EventHeader,
) -> Status
where
    P: Send + 'static,
    M: Mode<P>,
    F: Fn(M::This<'_>, &Ctx<'_>, &mut PhysicsEvent<'_>) -> Result<()> + Send + Sync + 'static,
{
    // SAFETY: the host passes the header of its record, valid for the call; `user` is the handler
    // leaked in `handle`.
    let (entries, head) = unsafe { (&*user.cast::<Entries<F>>(), header.as_ref()) };
    let Some((kind, size)) = head.map(|h| (h.kind, h.size)) else {
        return status::INVALID_ARGUMENT;
    };
    if kind != event::BLOCK_PHYSICS_BATCH {
        let handler = (&raw const entries.handler).cast_mut().cast();
        // SAFETY: a single event: its record and context are the host's, the handler lives on.
        return unsafe { run_event::<P, M, BlockPhysics, F>(handler, ctx, header) };
    }
    if (size as usize) < size_of::<PhysicsBatchEvent>() {
        return status::INVALID_ARGUMENT;
    }
    // SAFETY: checked: a whole batch record, exclusive for the call; the host lends what it
    // points to.
    let (batch, mut lent) = unsafe {
        (
            &mut *header.cast::<c_void>().cast::<PhysicsBatchEvent>(),
            Lent::new(),
        )
    };
    let ctx = Ctx::new(ctx);
    entries.deliver(batch, &mut lent, |raw| {
        // SAFETY: the record is made of the batch's, which the host lends.
        let mut event = PhysicsEvent::wrap(raw, unsafe { Lent::new() });
        guard(|| {
            report(
                "an event handler",
                M::with(|this| (entries.handler)(this, &ctx, &mut event)),
            )
        })
    })
}

impl<F> Entries<F> {
    /// Hands each entry of a batch to `call` as the event it stands for.
    fn deliver(
        &self,
        batch: &mut PhysicsBatchEvent,
        lent: &mut Lent,
        mut call: impl FnMut(&mut RawEvent) -> Status,
    ) -> Status {
        let entries: &mut [PhysicsEntry] = lent.items_mut(batch.entries);
        let own = (!batch.own.is_null()).then(|| entries.len().saturating_sub(1));
        let mut outcome = status::OK;
        for (i, entry) in entries.iter_mut().enumerate() {
            if own == Some(i) {
                lent.set_number(batch.own, 1);
            }
            let mut raw = RawEvent {
                header: EventHeader {
                    size: abi::size_of::<RawEvent>(),
                    kind: event::BLOCK_PHYSICS,
                    cancelled: entry.cancelled,
                },
                world: batch.world,
                pos: entry.pos,
                state: entry.state,
                source: entry.source,
                source_state: if own == Some(i) {
                    entry.state
                } else {
                    batch.source_state
                },
            };
            let status = call(&mut raw);
            if !self.monitor {
                entry.cancelled = if status == status::PANICKED {
                    1
                } else {
                    raw.header.cancelled
                };
            }
            if status != status::OK {
                outcome = status;
            }
            if lent.number(batch.changed) != 0 {
                batch.fired = u32::try_from(i + 1).unwrap_or(0);
                break;
            }
        }
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_monitor_changes_no_entry_of_a_batch() {
        let pos = abi::BlockPos { x: 0, y: 0, z: 0 };
        let entry = PhysicsEntry {
            pos,
            state: 1,
            source: pos,
            cancelled: 0,
        };
        for monitor in [false, true] {
            let mut entries = [entry; 2];
            let mut batch = PhysicsBatchEvent {
                header: EventHeader {
                    size: abi::size_of::<PhysicsBatchEvent>(),
                    kind: event::BLOCK_PHYSICS_BATCH,
                    cancelled: 0,
                },
                world: abi::WorldHandle {
                    index: 0,
                    generation: 0,
                },
                source_state: 2,
                entries: abi::ItemsMut {
                    ptr: entries.as_mut_ptr(),
                    len: entries.len(),
                },
                changed: std::ptr::null(),
                fired: 0,
                reserved: 0,
                own: std::ptr::null_mut(),
            };
            let handler = Entries {
                handler: (),
                monitor,
                _claim: Claim,
            };
            // SAFETY: the record and its entries live in this test.
            let mut lent = unsafe { Lent::new() };
            let mut calls = 0;
            handler.deliver(&mut batch, &mut lent, |raw| {
                calls += 1;
                raw.header.cancelled = 1;
                status::OK
            });
            assert_eq!(calls, 2);
            assert_eq!(entries.map(|e| e.cancelled != 0), [!monitor; 2]);
        }
    }
}
