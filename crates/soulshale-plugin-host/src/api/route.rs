//! The host gate of owner-bound calls: how a `[read]` or `[write]` call reaches the world that
//! owns its subject ([plugin world access](../../../../docs/architecture/plugin-world-access.md)).
//! The owning world answers every call; the gate only finds the way to it:
//!
//! - the context's own world owns the subject: it answers, lending the subject at once (L) or
//!   queueing the write to the end of its step (W), as its view decides;
//! - the context holds every world (global, exclusive and joint input callbacks): the subject's
//!   world answers at once;
//! - another world owns it: a world lent for the input phase answers at once, a read of a
//!   player of a ticking world answers from its last tick, everything else is handed over by
//!   the owner (H, [`crate::Handover`]); a write the handed view of the owner's step cannot
//!   make waits in that world's queue (W there). Calls the owner refuses are counted by reason
//!   ([`Counts`]).

use std::sync::atomic::{AtomicU64, Ordering};

use soulshale_abi::{self as abi, status};
use soulshale_handover::Refused;
use soulshale_platform::time::{Duration, Instant, now};

use super::write_behind::{self, keep::CallArgs};
use super::{Error, Result, Subject, World};
use crate::Plugin;
use crate::context::CallCtx;

/// Runs the `[write]` call `f` on the world that owns `subject`, reached from `ctx`.
pub(crate) fn on_owner<R>(
    ctx: &mut CallCtx<'_, '_>,
    subject: &Subject,
    f: impl FnMut(&mut dyn World) -> Result<R>,
) -> Result<R> {
    reach(ctx, subject, f, None)
}

/// How a write that a view cannot make now waits for its world's next apply point (W): it
/// copies the write's arguments and answers as the write will ([`on_owner_or_queue`]).
type Queue<'q, R> = dyn FnMut(&CallArgs, &dyn World) -> Result<(R, write_behind::Queued)> + 'q;

/// [`on_owner`] for a subject the context's own world does not own; a write `queue` can wait
/// in the queue of the other world's step view it is handed (H).
fn reach<R>(
    ctx: &mut CallCtx<'_, '_>,
    subject: &Subject,
    mut f: impl FnMut(&mut dyn World) -> Result<R>,
    mut queue: Option<&mut Queue<'_, R>>,
) -> Result<R> {
    let plugin = ctx.plugin.abi_id;
    if let Some(world) = ctx.world.as_deref_mut() {
        if world.owns(subject) {
            return f(world);
        }
        return match peer(subject, f) {
            Ok(result) => result,
            Err(mut f) => handover(ctx, subject, true, |w, step| {
                try_on(w, step, subject, plugin, &mut f, queue.as_deref_mut())
            }),
        };
    }
    if ctx.worlds.is_some() {
        return lent(ctx, subject, f);
    }
    handover(ctx, subject, true, |w, step| {
        try_on(w, step, subject, plugin, &mut f, queue.as_deref_mut())
    })
}

/// Runs `f` on a world handed over; on the view of a step that cannot make it now but keeps
/// the world's writes, a write with a `queue` waits there (W of that world) instead of asking
/// for the whole world, which its owner may not be able to lend (it waits for this thread).
fn try_on<R>(
    world: &mut dyn World,
    step: bool,
    subject: &Subject,
    plugin: abi::PluginId,
    f: &mut impl FnMut(&mut dyn World) -> Result<R>,
    queue: Option<&mut Queue<'_, R>>,
) -> Result<R> {
    match queue {
        Some(queue) if step && world.write_behind().is_some() => {
            try_or_queue(world, subject, plugin, f, queue)
        }
        _ => f(world),
    }
}

/// Runs the `[write]` call `f` on the world that owns `subject`, reached from `ctx`. The
/// context's own world tries it at once (L); when its view cannot make it now (`WRONG_OWNER`:
/// the step lends the world read-only), the write waits for the world's next apply point (W):
/// `queue` copies its arguments and answers from the view and the queued writes as the write
/// will. Writes to an entity a queued spawn adds wait for it without trying. A write to another
/// world waits the same way in the queue of that world's step view it is handed (H).
pub(crate) fn on_owner_or_queue<R>(
    ctx: &mut CallCtx<'_, '_>,
    subject: &Subject,
    mut f: impl FnMut(&mut dyn World) -> Result<R>,
    queue: impl FnOnce(&CallArgs, &dyn World) -> Result<(R, write_behind::Queued)>,
) -> Result<R> {
    let mut queue = Some(queue);
    let mut queue = |args: &CallArgs, world: &dyn World| match queue.take() {
        Some(queue) => queue(args, world),
        None => Err(Error::wrong_owner()),
    };
    let plugin = ctx.plugin.abi_id;
    match ctx.world.as_deref_mut().filter(|w| {
        w.write_behind()
            .is_some_and(|b| b.is_draft(subject) || w.owns(subject))
    }) {
        Some(world) => try_or_queue(world, subject, plugin, &mut f, &mut queue),
        None => reach(ctx, subject, f, Some(&mut queue)),
    }
}

/// Tries the write `f` on a view that keeps its world's writes, which owns `subject` or drafts
/// it; when the view cannot make it now (`WRONG_OWNER`), or the subject is a draft, `queue`
/// queues it to the world's next apply point and answers as it will.
fn try_or_queue<R>(
    world: &mut dyn World,
    subject: &Subject,
    plugin: abi::PluginId,
    f: &mut impl FnMut(&mut dyn World) -> Result<R>,
    queue: &mut Queue<'_, R>,
) -> Result<R> {
    let draft = world.write_behind().is_some_and(|b| b.is_draft(subject));
    if !draft {
        match f(world) {
            Err(e) if e.code == status::WRONG_OWNER => {}
            done => return done,
        }
    }
    let inner = crate::Inner::resolve(plugin)
        .map(|(inner, _)| inner)
        .ok_or_else(Error::wrong_phase)?;
    let server = std::sync::Arc::clone(inner.server().ok_or_else(Error::wrong_phase)?);
    // Inside the host function whose arguments `queue` copies.
    let args = CallArgs::new(server);
    let (answer, queued) = queue(&args, &*world)?;
    let behind = world.write_behind().ok_or_else(Error::wrong_owner)?;
    write_behind::queue(&*world, behind, *subject, queued)?;
    Ok(answer)
}

/// Runs the `[read]` call `f` on the world that owns `subject`, reached from `ctx`. A read of
/// a player of a ticking world answers from that world's last tick when it can, unless this
/// callback wrote into another world: then it reads its own writes through the owner.
pub(crate) fn read_on_owner(
    ctx: &mut CallCtx<'_, '_>,
    subject: &Subject,
    mut f: impl FnMut(&mut dyn World) -> Result<()>,
) -> Result<()> {
    if let Some(world) = ctx.world.as_deref_mut() {
        if world.owns(subject) {
            return f(world);
        }
        let mut result = None;
        crate::context::visit_peer(subject, &mut |other| {
            if result.is_none() && other.owns(subject) {
                result = Some(f(other));
            }
        });
        if result.is_none() && !ctx.handed {
            world.last_tick(subject, &mut |other| result = Some(f(other)));
        }
        match result {
            Some(Err(e)) if e.code == status::UNSUPPORTED => {}
            Some(result) => return result,
            None => {}
        }
    }
    let since = now();
    let result = if ctx.world.is_none() && ctx.worlds.is_some() {
        lent(ctx, subject, f)
    } else {
        handover(ctx, subject, false, |w, _| f(w))
    };
    waited(ctx, subject, since);
    result
}

/// What the gate counts of one plugin's calls ([`crate::Plugin::gate`]); each count is
/// reported at every power of two.
#[derive(Debug, Default)]
pub(crate) struct Counts {
    /// Reads of its callbacks that waited [`SLOW_READ`] or longer for another world's owner.
    pub(crate) waited_reads: AtomicU64,
    /// Calls another world's owner refused because it waits for this plugin's lock.
    lock_holder: AtomicU64,
    /// Calls of its generators a world refused because it waits for the chunk they make.
    generator: AtomicU64,
    /// Calls on a world this thread holds in a use it cannot lend.
    reentrant: AtomicU64,
}

/// How long a read of a callback may wait for another thread before it is reported.
pub(crate) const SLOW_READ: Duration = Duration::from_millis(1);

/// Reports a read of a callback that waited [`SLOW_READ`] or longer for another world's owner.
/// A plugin may make reads that never call back as calls the JVM's safepoints do not wait for
/// (FFM `critical` downcalls): such a read must not wait for a thread that may itself wait for
/// a safepoint (a Java provider, or a world owner waiting for one), or both stop. Calls through
/// a thread's context are not reported: no callback is running there.
fn waited(ctx: &CallCtx<'_, '_>, subject: &Subject, since: Instant) {
    let waited = now().saturating_duration_since(since);
    if ctx.thread || waited < SLOW_READ {
        return;
    }
    let count = ctx.plugin.gate.waited_reads.fetch_add(1, Ordering::Relaxed) + 1;
    if count.is_power_of_two() {
        log::warn!(
            "plugin {}: a read of a callback waited {waited:?} for the owner of {subject:?} \
             ({count} such reads so far); a read made as a critical call must not wait",
            ctx.plugin.id()
        );
    }
}

/// Runs `f` on a world lent to the input phase that owns `subject`; `f` back when none does.
fn peer<R, F: FnOnce(&mut dyn World) -> Result<R>>(
    subject: &Subject,
    f: F,
) -> std::result::Result<Result<R>, F> {
    let mut call = Some(f);
    let mut result = None;
    crate::context::visit_peer(subject, &mut |other| {
        if other.owns(subject)
            && let Some(call) = call.take()
        {
            result = Some(call(other));
        }
    });
    match call {
        Some(f) => Err(f),
        None => Ok(result.unwrap_or_else(|| Err(Error::wrong_owner()))),
    }
}

/// A subject reached through the worlds a global, exclusive or joint input context holds.
fn lent<R>(
    ctx: &mut CallCtx<'_, '_>,
    subject: &Subject,
    f: impl FnOnce(&mut dyn World) -> Result<R>,
) -> Result<R> {
    let worlds = ctx.worlds.as_deref_mut().ok_or_else(Error::wrong_owner)?;
    let index = match *subject {
        Subject::World(world) | Subject::Block(world, _) => world.index,
        Subject::Any => 0,
        Subject::Entity(entity) => worlds
            .entity_world(entity.to_u128())
            .ok_or_else(|| Error::not_found("no loaded world holds the entity"))?,
    };
    let mut f = Some(f);
    let mut result = Err(Error::not_found("the world is not loaded"));
    worlds.with_world(index, &mut |world| {
        if let Some(f) = f.take() {
            result = if world.owns(subject) {
                f(world)
            } else {
                Err(Error::not_found("the world does not hold the subject"))
            };
        }
        status::OK
    });
    result
}

/// A subject whose world this thread does not hold: its owner hands the world over (H). A
/// call the view of a step cannot make (`WRONG_OWNER`: it needs the world's ports, and the
/// view wrote nothing) runs once more on the whole world. `WRONG_OWNER` while the server
/// offers no handover.
fn handover<R>(
    ctx: &mut CallCtx<'_, '_>,
    subject: &Subject,
    write: bool,
    mut f: impl FnMut(&mut dyn World, bool) -> Result<R>,
) -> Result<R> {
    let plugin = ctx.plugin;
    let inner = crate::Inner::resolve(ctx.plugin.abi_id)
        .map(|(inner, _)| inner)
        .ok_or_else(Error::wrong_phase)?;
    // No server yet (plugins load) or any more (stop): no world exists, as on Paper.
    let server = inner
        .server()
        .ok_or_else(|| Error::not_found("no world is loaded"))?;
    let handover = server.handover().ok_or_else(Error::wrong_owner)?;
    let mut result = Err(Error::not_found("the world is not loaded"));
    let mut whole = false;
    // Finding an entity's world asks the worlds too, so it waits inside the hold below.
    let mut call = || -> Result<()> {
        let index = match *subject {
            Subject::Entity(entity) => handover
                .entity_world(entity.to_u128())
                .ok_or_else(|| Error::not_found("no loaded world holds the entity"))?,
            _ => index_of(subject).unwrap_or(0),
        };
        loop {
            let mut step = false;
            handover
                .with_world(index, whole, &mut |world, lent_whole| {
                    step = !lent_whole;
                    result = if world.owns(subject) {
                        f(world, step)
                    } else {
                        Err(Error::not_found("the world does not hold the subject"))
                    };
                })
                .map_err(|why| refused(plugin, subject, why))?;
            match &result {
                Err(e) if step && e.code == status::WRONG_OWNER => whole = true,
                _ => return Ok(()),
            }
        }
    };
    // While it waits, this thread lends its own world to whoever waits for it: the other
    // world's owner may be one of them.
    let handed = match ctx.world.as_deref_mut() {
        Some(own) => {
            let mut handed = Ok(());
            handover.hold(own, &mut || handed = call());
            handed
        }
        None => call(),
    };
    handed?;
    ctx.handed |= write;
    result
}

/// The error of a call another world's owner did not serve, counted and reported at every
/// power of two by reason (the plugin gets `WRONG_OWNER`, which Paper never answers there).
fn refused(plugin: &Plugin, subject: &Subject, why: Refused) -> Error {
    let counts = &plugin.gate;
    let (count, what) = match why {
        Refused::Closed => return Error::code(status::NOT_FOUND),
        Refused::LockHolder => (
            &counts.lock_holder,
            "its owner waits for this plugin's lock and has no view that can make the call",
        ),
        Refused::Generator => (
            &counts.generator,
            "its owner waits for a chunk this generator makes",
        ),
        Refused::Reentrant => (
            &counts.reentrant,
            "this thread holds the world in a use it cannot lend",
        ),
    };
    let count = count.fetch_add(1, Ordering::Relaxed) + 1;
    if count.is_power_of_two() {
        log::warn!(
            "plugin {}: a call on {subject:?} was refused ({count} for this reason so far): {what}",
            plugin.id()
        );
    }
    Error::new(status::WRONG_OWNER, what)
}

/// The world index a subject names; `None` for entities (they move) and [`Subject::Any`].
fn index_of(subject: &Subject) -> Option<u32> {
    match *subject {
        Subject::World(world) | Subject::Block(world, _) => Some(world.index),
        Subject::Entity(_) | Subject::Any => None,
    }
}

#[cfg(test)]
#[path = "route_tests.rs"]
mod tests;
