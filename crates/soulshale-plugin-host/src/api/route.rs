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
//!   the owner (H, [`crate::Handover`]).

use soulshale_abi::status;

use super::write_behind::{self, keep::CallArgs};
use super::{Error, Result, Subject, World};
use crate::context::CallCtx;

/// Runs the `[write]` call `f` on the world that owns `subject`, reached from `ctx`.
pub(crate) fn on_owner<R>(
    ctx: &mut CallCtx<'_, '_>,
    subject: &Subject,
    mut f: impl FnMut(&mut dyn World) -> Result<R>,
) -> Result<R> {
    if let Some(world) = ctx.world.as_deref_mut() {
        if world.owns(subject) {
            return f(world);
        }
        return match peer(subject, f) {
            Ok(result) => result,
            Err(f) => handover(ctx, subject, true, f),
        };
    }
    if ctx.worlds.is_some() {
        return lent(ctx, subject, f);
    }
    handover(ctx, subject, true, f)
}

/// Runs the `[write]` call `f` on the world that owns `subject`, reached from `ctx`. The
/// context's own world tries it at once (L); when its view cannot make it now (`WRONG_OWNER`:
/// the step lends the world read-only), the write waits for the world's next apply point (W):
/// `queue` copies its arguments and answers from the view and the queued writes as the write
/// will. Writes to an entity a queued spawn adds wait for it without trying.
pub(crate) fn on_owner_or_queue<R>(
    ctx: &mut CallCtx<'_, '_>,
    subject: &Subject,
    mut f: impl FnMut(&mut dyn World) -> Result<R>,
    queue: impl FnOnce(&CallArgs, &dyn World) -> Result<(R, write_behind::Queued)>,
) -> Result<R> {
    let draft = ctx
        .world
        .as_deref()
        .and_then(|w| w.write_behind())
        .is_some_and(|b| b.is_draft(subject));
    let Some(world) = ctx
        .world
        .as_deref_mut()
        .filter(|w| draft || (w.write_behind().is_some() && w.owns(subject)))
    else {
        return on_owner(ctx, subject, f);
    };
    if !draft {
        match f(world) {
            Err(e) if e.code == status::WRONG_OWNER => {}
            done => return done,
        }
    }
    let inner = crate::Inner::resolve(ctx.plugin.abi_id)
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
        return match result {
            Some(Err(e)) if e.code == status::UNSUPPORTED => handover(ctx, subject, false, f),
            Some(result) => result,
            None => handover(ctx, subject, false, f),
        };
    }
    if ctx.worlds.is_some() {
        return lent(ctx, subject, f);
    }
    handover(ctx, subject, false, f)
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
    mut f: impl FnMut(&mut dyn World) -> Result<R>,
) -> Result<R> {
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
                        f(world)
                    } else {
                        Err(Error::not_found("the world does not hold the subject"))
                    };
                })
                .map_err(Error::code)?;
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
