//! The worlds that wait for their turn while one world ticks (sequential dimensions): the one
//! way to them during that tick, for the ticking world's own code (travel, command blocks,
//! data pack functions) and for the plugin calls of its thread (way H of plugin world access),
//! each for one use at a time.
//!
//! [`IdleWorlds`] takes the exclusive borrow of the other worlds for the tick and hands each
//! out for one use at a time ([`IdleWorlds::with`]); a world in use is not handed out again
//! until that use ends, so a plugin call from inside a use (an event of a world that a
//! command or a hand-off has) asks the world's owner instead (and is refused, as the owner is
//! this thread). The value lives on the ticking thread's stack ([`with_registered`]) and is not
//! `Sync`: only that thread uses it.

use std::cell::{Cell, RefCell, RefMut};

use soulshale_game::level::Level;

use super::ServerWorld;

/// The worlds other than the ticking one, by world index, while it ticks (sequential mode).
pub(crate) struct IdleWorlds<'a> {
    /// By world index; `None` at the ticking world's index and where no world is loaded.
    worlds: Vec<Option<RefCell<&'a mut ServerWorld>>>,
}

impl<'a> IdleWorlds<'a> {
    /// The worlds `before` the ticking one (lower indices) and `after` it (higher ones).
    pub(crate) fn new(
        before: &'a mut [Option<ServerWorld>],
        after: &'a mut [Option<ServerWorld>],
    ) -> Self {
        let before = before.iter_mut().map(Option::as_mut);
        let after = after.iter_mut().map(Option::as_mut);
        IdleWorlds::of(before.chain(std::iter::once(None)).chain(after))
    }

    /// The worlds `worlds` by world index (`None` where this thread has none to hand out).
    pub(crate) fn of(worlds: impl Iterator<Item = Option<&'a mut ServerWorld>>) -> Self {
        IdleWorlds {
            worlds: worlds.map(|w| w.map(RefCell::new)).collect(),
        }
    }

    /// Runs `f` on world `index` when it is loaded, one of these and not in use; `None`
    /// otherwise.
    pub(crate) fn with<R>(&self, index: usize, f: impl FnOnce(&mut ServerWorld) -> R) -> Option<R> {
        let mut world = self.worlds.get(index)?.as_ref()?.try_borrow_mut().ok()?;
        Some(f(&mut world))
    }

    /// Runs `f` on each of these worlds that is loaded and not in use.
    pub(crate) fn each(&self, mut f: impl FnMut(&mut ServerWorld)) {
        for index in 0..self.worlds.len() {
            self.with(index, &mut f);
        }
    }

    /// Runs `f` with these worlds by world index, `None` at the ticking world's index and
    /// for worlds not loaded or in use; the worlds are in use until `f` returns.
    pub(crate) fn with_all<R>(&self, f: impl FnOnce(Vec<Option<&mut ServerWorld>>) -> R) -> R {
        let mut taken: Vec<Option<RefMut<'_, &'a mut ServerWorld>>> = self
            .worlds
            .iter()
            .map(|w| w.as_ref()?.try_borrow_mut().ok())
            .collect();
        f(taken
            .iter_mut()
            .map(|w| w.as_deref_mut().map(|w| &mut **w))
            .collect())
    }

    /// Whether world `index` is one of these (in use or not).
    pub(crate) fn has(&self, index: usize) -> bool {
        self.worlds.get(index).is_some_and(Option::is_some)
    }

    /// The number of world indices.
    pub(crate) fn len(&self) -> usize {
        self.worlds.len()
    }

    /// The level of world `index` for one access, on the game time `time`
    /// (`DerivedLevelData`), when it is loaded, one of these and not in use: in use until the
    /// guard drops.
    pub(crate) fn level(&self, index: usize, time: i64) -> Option<RefMut<'_, Level>> {
        let world = self.worlds.get(index)?.as_ref()?.try_borrow_mut().ok()?;
        Some(RefMut::map(world, |w| {
            w.level.set_game_time(time);
            &mut w.level
        }))
    }
}

/// Runs `task` on world `index` of `worlds` (sequential mode, between or inside the ticks)
/// with this thread owning them all and the others waiting for their turn: the plugin calls of
/// the task's events reach those at once, and a call into a world in use is refused at once
/// instead of waiting for an owner. `None` when the world is not loaded.
pub(crate) fn run_on<R>(
    global: &crate::global::Global,
    worlds: &mut [Option<ServerWorld>],
    index: usize,
    task: impl FnOnce(&mut ServerWorld) -> R,
) -> Option<R> {
    let _owned = crate::plugins::own_worlds(global, worlds.iter().flatten());
    let (before, rest) = worlds.split_at_mut_checked(index)?;
    let (world, after) = rest.split_first_mut()?;
    let world = world.as_mut()?;
    let others = IdleWorlds::new(before, after);
    Some(with_registered(&others, || task(world)))
}

thread_local! {
    /// The idle worlds of the world this thread ticks now ([`with_registered`]).
    static REGISTERED: Cell<*const ()> = const { Cell::new(std::ptr::null()) };
}

/// Runs `f` (the tick of the world `idle` leaves out) with `idle` reachable from this
/// thread's plugin calls ([`with_idle_world`]).
pub(crate) fn with_registered<R>(idle: &IdleWorlds<'_>, f: impl FnOnce() -> R) -> R {
    struct Restore(*const ());
    impl Drop for Restore {
        fn drop(&mut self) {
            REGISTERED.set(self.0);
        }
    }
    let _restore = Restore(REGISTERED.replace(std::ptr::from_ref(idle).cast()));
    f()
}

/// The idle worlds registered on this thread ([`with_registered`]).
fn registered<R>(f: impl FnOnce(&IdleWorlds<'_>) -> R) -> Option<R> {
    let idle = REGISTERED.get();
    if idle.is_null() {
        return None;
    }
    // SAFETY: registered by `with_registered` on this thread for a value that outlives its
    // scope, and cleared when the scope ends; only this thread reads it.
    Some(f(unsafe { &*idle.cast::<IdleWorlds<'_>>() }))
}

/// Runs `f` on world `index` when this thread ticks another world now and `index` waits for
/// its turn, loaded and not in use ([`IdleWorlds::with`]); `None` otherwise.
pub(crate) fn with_idle_world<R>(index: usize, f: impl FnOnce(&mut ServerWorld) -> R) -> Option<R> {
    registered(|idle| idle.with(index, f)).flatten()
}

/// Runs `f` with the worlds that wait for their turn while this thread ticks another one,
/// loaded and not in use ([`IdleWorlds::with_all`]); `None` when this thread ticks no world
/// in sequential mode now.
pub(crate) fn with_idle_worlds<R>(f: impl FnOnce(Vec<&mut ServerWorld>) -> R) -> Option<R> {
    registered(|idle| idle.with_all(|worlds| f(worlds.into_iter().flatten().collect())))
}
