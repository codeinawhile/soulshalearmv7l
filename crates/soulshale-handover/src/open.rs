//! Open worlds (module docs of `lend`, point 6): worlds a thread holds at a safe point and
//! opens while it runs plugin code, which a thread that waits for one takes for its call.

use std::any::TypeId;
use std::marker::PhantomData;

use super::{
    Check, Core, Frame, IN_CALL, Lend, Local, Request, Slot, Wait, bell, held, lease_word, local,
    lock, registered, run,
};
use crate::bell::{Doorbell, Target};
use crate::sync::{Arc, AtomicBool, AtomicPtr, AtomicU8, Mutex, Once, Ordering, fence};

use super::handler::Handler;

/// [`Gate::state`]: the thread that opened worlds runs its own code (a host call, or before
/// or after [`away`]); nobody else may use them.
pub(super) const SHUT: u8 = 0;
/// It runs plugin code outside host calls ([`away`]): a thread that waits for one of its open
/// worlds may take it.
pub(super) const AWAY: u8 = 1;
/// A thread uses one of its open worlds for one call.
pub(super) const TAKEN: u8 = 2;

/// Whether the worlds a thread opened may be taken now (module docs, point 6). One per
/// thread, shared by the worlds it opens.
#[derive(Debug)]
pub(crate) struct Gate {
    state: AtomicU8,
    /// Whether the holder waits to shut it ([`shut`]): nobody takes a world then, or threads that
    /// take one after another would leave the holder no moment to.
    wanted: AtomicBool,
    /// Whether a thread took a world of an event handler since the holder's last host call
    /// ([`Back::was_taken`]).
    used: AtomicBool,
    /// The call that uses one of the worlds: whom the holder waits for while it shuts the gate.
    taker: Mutex<Option<Arc<Request>>>,
    /// The gate of plugin code inside a host call of the plugin code of this one, where that has
    /// every world of this one open that it did not open itself ([`Slot::others_open_too`]). Shut
    /// while no such code runs: at most one gate from here inwards is not.
    inner: Once<Arc<Gate>>,
    /// The world the plugin code of this gate has open itself where it keeps the entry of the
    /// scope around it ([`Slot::open`]): its slot's state (compared only), null for none, and its
    /// address, as [`OpenWorld::world`]. Only the holder writes them, while the gate is shut.
    own: AtomicPtr<Core>,
    own_world: AtomicPtr<()>,
    /// The thread that opened the worlds: a taker rings it when it gives a world back.
    holder: Arc<Doorbell>,
}

impl Gate {
    fn new() -> Arc<Gate> {
        Arc::new(Gate {
            state: AtomicU8::new(SHUT),
            wanted: AtomicBool::new(false),
            used: AtomicBool::new(false),
            taker: Mutex::new(None),
            inner: Once::new(),
            own: AtomicPtr::new(std::ptr::null_mut()),
            own_world: AtomicPtr::new(std::ptr::null_mut()),
            holder: bell::bell(),
        })
    }

    /// The gate of the worlds this thread opens in its scope, made at the first.
    fn of(l: &Local) -> Arc<Gate> {
        Arc::clone(l.gate.borrow_mut().get_or_insert_with(Gate::new))
    }

    /// The call that uses one of the worlds now.
    pub(crate) fn taker(&self) -> Option<Arc<Request>> {
        lock(&self.taker).clone()
    }

    /// Whether only the holder may use the worlds now.
    fn is_shut(&self) -> bool {
        self.state.load(Ordering::Acquire) == SHUT
    }

    /// Whether no thread may take a world through this gate or one that it leads to.
    fn is_shut_inwards(&self) -> bool {
        self.is_shut()
            && (self.inner).with(|inner| inner.is_none_or(|inner| inner.is_shut_inwards()))
    }

    /// The address of the world of `core`, opened with this gate at `world`: that of the
    /// innermost plugin code which has it open through a gate that this one leads to, if any.
    /// For the thread that may use the world only (its holder while the gates are shut, a taker).
    fn inwards(&self, core: &Core, world: Option<*mut ()>) -> Option<*mut ()> {
        self.inner.with(|inner| {
            let Some(inner) = inner else { return world };
            let own = std::ptr::eq(inner.own.load(Ordering::Relaxed), core)
                .then(|| inner.own_world.load(Ordering::Relaxed));
            inner.inwards(core, own.or(world))
        })
    }

    /// Takes the worlds for one call of the thread of `me`, if their holder runs plugin code now;
    /// `Some(true)` inside a call of that thread on another one of them: the holder waits until
    /// that call ends.
    fn take(&self, me: &Arc<Doorbell>) -> Option<bool> {
        if (self.taker()).is_some_and(|taker| Arc::ptr_eq(&taker.caller, me)) {
            return Some(true);
        }
        let taken = !self.wanted.load(Ordering::Relaxed)
            && self
                .state
                .compare_exchange(AWAY, TAKEN, Ordering::Acquire, Ordering::Relaxed)
                .is_ok();
        taken.then_some(false)
    }
}

/// A world a thread opened ([`Slot::open`]), in the slot's state while the scope lasts.
#[derive(Debug)]
pub(super) struct OpenWorld {
    /// The address of the scope's `&mut L::World` local, as [`Frame::world`].
    world: AtomicPtr<()>,
    /// Whether other threads get it as the whole world, not as a view of a step.
    whole: bool,
    /// The same for the calls of the thread that opened it.
    own_whole: bool,
    /// Whether an event handler opened it ([`super::as_event`]).
    event: bool,
    gate: Arc<Gate>,
}

impl OpenWorld {
    /// The thread that opened it.
    pub(super) fn holder(&self) -> &Arc<Doorbell> {
        &self.gate.holder
    }

    /// The address of the world of `core` for the calls of the thread that opened it, and
    /// whether they get it as the whole world.
    fn of_holder(&self, core: &Core) -> (*mut (), bool) {
        match self.gate.inwards(core, None) {
            Some(world) => (world, false),
            None => (self.world.load(Ordering::Relaxed), self.own_whole),
        }
    }
}

/// A world this thread has open now, in the order it opened them.
#[derive(Debug)]
pub(super) struct Opened {
    core: Arc<Core>,
    /// The gate it is open with (compared only; the entry in the slot's state keeps it).
    gate: *const Gate,
}

/// Whether this thread has worlds open now ([`Slot::open`]): without any it needs to ask no
/// slot for [`Slot::opened_here`].
pub fn opens_worlds() -> bool {
    local(|l| !l.opened.borrow().is_empty()) == Some(true)
}

impl<L: Lend> Slot<L> {
    /// Runs `f` with `world` open (module docs, point 6): while this thread runs plugin code
    /// inside `f` ([`away`]) outside host calls ([`back`]), a thread that waits for the world
    /// takes it for its call itself, so plugin code that blocks on such a thread (a Java
    /// plugin waiting for its own threads to end, or for a lock one of them holds) does not
    /// hang. `whole` as for [`Slot::serve`]; an event handler ([`super::as_event`]) and code
    /// inside a host call or a hold ([`nested`]) never open the whole world: what is around
    /// them is not over. The calls of this thread get it as it is.
    ///
    /// Inside a host call the worlds this thread opened around it are open to the others with it,
    /// as [`Slot::open_again`] opens one, if [`Slot::others_open_too`].
    pub fn open<R>(&self, world: &mut L::World<'_>, whole: bool, f: impl FnOnce() -> R) -> R {
        let event = nested() || local(|l| l.event.get()) == Some(true);
        let others = others_open_too(&self.core);
        if others && !whole && is_open_around(&self.core) {
            return open_inwards::<L, R>(&self.core, world, f);
        }
        let _level = Level::enter(others);
        let gate = local(Gate::of);
        let Some(gate) = gate else {
            return f();
        };
        let mut world = world;
        let address: *mut () = (&raw mut world).cast();
        let entry = Arc::as_ptr(&gate);
        lock(&self.core.state).open.push(OpenWorld {
            world: AtomicPtr::new(address),
            whole: whole && !event,
            own_whole: whole,
            event,
            gate,
        });
        local(|l| {
            l.opened.borrow_mut().push(Opened {
                core: Arc::clone(&self.core),
                gate: entry,
            });
        });
        let _opening = Opening {
            core: &self.core,
            address,
            around: Around::enter(&self.core),
        };
        f()
    }

    /// Whether [`Slot::open`] of this world, in the host call this thread is in, opens every other
    /// world too that the thread may open there: it opened them all around the call, and uses and
    /// holds none of them for one, nor does another thread. Else each needs its own
    /// [`Slot::open_again`].
    pub fn others_open_too(&self) -> bool {
        others_open_too(&self.core)
    }

    /// [`Slot::open`] for a world this thread opened around the host call it is in and does not
    /// use now ([`Slot::opened_here`]): it opens the same borrow again for the plugin code of
    /// `f`, as an event handler's and without a call on the world. Gives `f` back when there is
    /// no such world.
    pub fn open_again<R, F: FnOnce() -> R>(&self, f: F) -> Result<R, F> {
        if !self.is_unused() {
            return Err(f);
        }
        let _level = Level::enter(false);
        let Some(gate) = local(Gate::of) else {
            return Err(f);
        };
        let entry = Arc::as_ptr(&gate);
        let mut state = lock(&self.core.state);
        let Some(around) = state
            .open
            .iter()
            .rev()
            .find(|o| Arc::ptr_eq(&o.gate.holder, &gate.holder))
            .filter(|o| o.gate.is_shut_inwards())
        else {
            return Err(f);
        };
        // The gate around the host call stays shut, and that scope's borrow outlives this one.
        let (address, own_whole) = around.of_holder(&self.core);
        state.open.push(OpenWorld {
            world: AtomicPtr::new(address),
            whole: false,
            own_whole,
            event: true,
            gate,
        });
        drop(state);
        local(|l| {
            l.opened.borrow_mut().push(Opened {
                core: Arc::clone(&self.core),
                gate: entry,
            });
        });
        let _opening = Opening {
            core: &self.core,
            address,
            around: Around::default(),
        };
        Ok(f())
    }

    /// Takes a world another thread opened and runs plugin code with now ([`away`]) for one
    /// call of this thread (module docs, point 6). `queued`: this thread's request, taken out
    /// of the queue with it; `None` when the request is out of the queue already (an owner
    /// lends the world to it).
    pub(super) fn take_open(&self, whole: bool, queued: Option<&Arc<Request>>) -> Option<Took> {
        // Pairs with the fence of `reopen`: either the holder sees this thread's request and
        // rings it, or this thread sees the open gate.
        fence(Ordering::SeqCst);
        let mut state = lock(&self.core.state);
        if state.closed || state.open.is_empty() {
            return None;
        }
        let queued_at = match queued {
            Some(request) => Some(state.queue.iter().position(|r| Arc::ptr_eq(r, request))?),
            None => None,
        };
        let me = bell::bell();
        let (open, inner, nested) = (state.open.iter().enumerate().rev()).find_map(|(at, o)| {
            if Arc::ptr_eq(&o.gate.holder, &me) {
                return None;
            }
            if (!whole || o.whole)
                && let Some(nested) = o.gate.take(&me)
            {
                return Some((o, None, nested));
            }
            // Plugin code inside a host call of its holder may have it open: not as the whole
            // world, and only the borrow the holder opened last, which the others are around.
            let last = |later: &OpenWorld| !Arc::ptr_eq(&later.gate.holder, &o.gate.holder);
            if whole || !state.open[at + 1..].iter().all(last) {
                return None;
            }
            let mut gate = o.gate.inner.get()?;
            loop {
                if let Some(nested) = gate.take(&me) {
                    return Some((o, Some(gate), nested));
                }
                gate = gate.inner.get()?;
            }
        })?;
        // Read after the gate was taken: the holder wrote it before it opened that.
        let own = open.gate.inwards(&self.core, None);
        let (world, lent_whole, event) = (
            own.unwrap_or_else(|| open.world.load(Ordering::Relaxed)),
            open.whole && inner.is_none(),
            open.event || inner.is_some(),
        );
        let gate = inner.unwrap_or_else(|| Arc::clone(&open.gate));
        if let Some(at) = queued_at {
            state.queue.remove(at);
            if state.queue.is_empty() {
                self.core.pending.store(false, Ordering::Relaxed);
            }
        }
        drop(state);
        let mut took = self.took(world, lent_whole, gate, whole, false);
        took.nested = nested;
        took.request.event.store(event, Ordering::Relaxed);
        if !nested {
            *lock(&took.gate.taker) = Some(Arc::clone(&took.request));
        }
        if event {
            took.gate.used.store(true, Ordering::Relaxed);
        }
        Some(took)
    }
}

impl<L: Lend> Slot<L> {
    /// Whether another thread has the whole world open and runs plugin code outside host calls
    /// now ([`Slot::open`], [`away`]): a [`Slot::call`] gets the world, while what that thread was
    /// sent waits until the plugin code returns.
    pub fn is_away(&self) -> bool {
        let me = bell::bell();
        let state = lock(&self.core.state);
        !state.closed
            && (state.open.iter())
                .any(|o| o.whole && !Arc::ptr_eq(&o.gate.holder, &me) && !o.gate.is_shut())
    }

    /// The world this thread opened, for one of its own calls while its gate is shut (in a
    /// host call, [`back`]): no other thread uses it then (module docs, point 6). `None` when
    /// this thread has not opened it, it is not whole where `whole` asks so, the thread runs
    /// plugin code with it open, or another thread's call uses it still (this thread runs a call
    /// handed to it inside its wait for that one).
    pub(super) fn own_open(&self, whole: bool) -> Option<Took> {
        let shut = local(|l| l.back.get() > 0 || !l.away.get()) == Some(true);
        if !shut {
            return None;
        }
        let me = bell::bell();
        let state = lock(&self.core.state);
        let open = state
            .open
            .iter()
            .rev()
            .find(|o| Arc::ptr_eq(&o.gate.holder, &me))
            .filter(|o| o.gate.is_shut_inwards())?;
        let (world, lent_whole) = open.of_holder(&self.core);
        if whole && !lent_whole {
            return None;
        }
        let gate = Arc::clone(&open.gate);
        drop(state);
        Some(self.took(world, lent_whole, gate, whole, true))
    }

    /// Whether this thread neither holds the world in a frame (but one whose call opened it,
    /// [`Frame::opened`]) nor uses it as an open one.
    fn is_unused(&self) -> bool {
        held(&self.core).is_none_or(|frame| registered(frame).opened.get())
            && local(|l| l.took.borrow().iter().any(|c| Arc::ptr_eq(c, &self.core))) == Some(false)
    }

    /// Whether this thread opened the world and may use it now ([`Slot::own_open`]), not
    /// holding it in a frame or using it already: a hold inside its host call holds it
    /// through such a call.
    pub fn opened_here(&self) -> bool {
        if !self.is_unused() {
            return false;
        }
        let me = bell::bell();
        lock(&self.core.state)
            .open
            .iter()
            .rev()
            .find(|o| Arc::ptr_eq(&o.gate.holder, &me))
            .is_some_and(|o| o.gate.is_shut_inwards())
    }

    /// Whether a call of this thread on the world ([`Slot::call`]) uses it at once: it holds it
    /// and lends it to nobody now, or opened it ([`Slot::opened_here`]).
    pub fn is_free_here(&self) -> bool {
        match held(&self.core).map(registered) {
            Some(frame) if !frame.opened.get() => !frame.busy.get() && !frame.generators,
            _ => self.opened_here(),
        }
    }

    /// A call of this thread on an open world at `world`, its lease in the call from the start;
    /// `own`: a world this thread opened itself ([`Slot::own_open`]).
    fn took(
        &self,
        world: *mut (),
        lent_whole: bool,
        gate: Arc<Gate>,
        whole: bool,
        own: bool,
    ) -> Took {
        local(|l| l.took.borrow_mut().push(Arc::clone(&self.core)));
        // The call runs as on a lent world (`run`), its lease in the call from the start.
        let request = self.request(whole);
        request.world.store(world, Ordering::Relaxed);
        request.lent_whole.store(lent_whole, Ordering::Relaxed);
        request
            .lease
            .store(lease_word(0, IN_CALL), Ordering::Relaxed);
        if !own {
            *lock(&request.lender) = Some(Arc::clone(&gate.holder));
        }
        Took {
            core: Arc::clone(&self.core),
            request,
            gate,
            own,
            nested: false,
        }
    }
}

/// An open world this thread took for one call ([`Slot::take_open`]).
pub(super) struct Took {
    core: Arc<Core>,
    /// The call's lease, `IN_CALL`, with the world's address.
    request: Arc<Request>,
    gate: Arc<Gate>,
    /// A world this thread opened itself: its gate stays shut ([`Slot::own_open`]).
    own: bool,
    /// Taken inside a call on another world of the same gate, which gives the gate back.
    nested: bool,
}

impl Took {
    /// Runs `f` on the taken world, then gives it back, also on unwind.
    pub(super) fn run<L: Lend, R>(
        self,
        f: impl for<'x> FnOnce(&'x mut L::World<'x>, bool) -> R,
    ) -> R {
        let _back = GiveBack(&self);
        run::<L, R>(&self.request, f)
    }
}

/// Gives a taken open world back to its holder when the call ends (module docs, point 6).
struct GiveBack<'a>(&'a Took);

impl Drop for GiveBack<'_> {
    fn drop(&mut self) {
        let took = self.0;
        local(|l| {
            remove_last(&mut l.took.borrow_mut(), &took.core);
        });
        if took.own || took.nested {
            return;
        }
        lock(&took.gate.taker).take();
        took.gate.state.store(AWAY, Ordering::Release);
        took.gate.holder.ring();
        // Another thread that waits for the world takes it now.
        if took.core.pending.load(Ordering::Relaxed) {
            ring_queued(&took.core);
        }
    }
}

/// [`Slot::open`], not as the whole world, for the world of the slot with `key`
/// ([`Slot::with_key`]), without that slot: inside a host call that leaves every world this
/// thread opened around it open to `f`, that one with them. Gives `f` back for any other.
pub fn open_inside<L: Lend, R, F: FnOnce() -> R>(
    key: u64,
    world: &mut L::World<'_>,
    f: F,
) -> Result<R, F> {
    let key = Some((TypeId::of::<L>(), key));
    let core = local(|l| {
        let opened = l.opened.borrow();
        let found = opened.iter().rev().find(|o| o.core.key == key);
        found.map(|o| Arc::clone(&o.core))
    });
    match core.flatten() {
        Some(core) if others_open_too(&core) && is_open_around(&core) => {
            Ok(open_inwards::<L, R>(&core, world, f))
        }
        _ => Err(f),
    }
}

/// [`Slot::others_open_too`] for the world of `core`.
fn others_open_too(core: &Arc<Core>) -> bool {
    let own = |other: &Arc<Core>| Arc::ptr_eq(other, core);
    local(|l| {
        (l.away.get() || l.back.get() > 0)
            && l.gate.borrow().as_ref().is_some_and(|gate| gate.is_shut())
            && l.took.borrow().iter().all(own)
            && (l.holds.borrow().iter())
                .map(|&frame| registered(frame))
                .all(|frame| own(&frame.core) || frame.opened.get())
    }) == Some(true)
}

/// Whether this thread opened the world of `core` with the others around the host call it is in,
/// and its entry is still in the slot's state ([`withdraw`]).
fn is_open_around(core: &Arc<Core>) -> bool {
    local(|l| {
        let (opened, gate) = (l.opened.borrow(), l.gate.borrow());
        let at = opened.iter().rposition(|o| Arc::ptr_eq(&o.core, core));
        at.is_some_and(|at| {
            at >= l.withdrawn.get()
                && (gate.as_ref())
                    .is_some_and(|gate| std::ptr::eq(opened[at].gate, &raw const **gate))
        })
    }) == Some(true)
}

/// [`Slot::open`], not as the whole world, inside a host call that leaves every world open around
/// it to the plugin code of `f` ([`others_open_too`], [`is_open_around`]): the entry of the scope
/// around it stays the world's in the slot's state, and its gate leads to the address of this
/// borrow ([`Gate::own`]). Most events a plugin's call fires open their world this way, without
/// the slot's mutex.
fn open_inwards<L: Lend, R>(
    core: &Arc<Core>,
    world: &mut L::World<'_>,
    f: impl FnOnce() -> R,
) -> R {
    let _level = Level::enter(true);
    let mut world = world;
    let address: *mut () = (&raw mut world).cast();
    local(|l| {
        if let Some(gate) = l.gate.borrow().as_ref() {
            gate.own_world.store(address, Ordering::Relaxed);
            gate.own.store(
                std::ptr::from_ref::<Core>(core).cast_mut(),
                Ordering::Relaxed,
            );
        }
    });
    let _inwards = Inwards(Around::enter(core));
    f()
}

/// Ends [`open_inwards`].
struct Inwards<'a>(Around<'a>);

impl Drop for Inwards<'_> {
    fn drop(&mut self) {
        let taken = local(|l| {
            let gate = l.gate.borrow();
            gate.as_ref().filter(|gate| !gate.is_shut()).map(Arc::clone)
        });
        // As in `Opening`.
        if let Some(gate) = taken.flatten() {
            shut(&gate);
        }
        local(|l| {
            if let Some(gate) = l.gate.borrow().as_ref() {
                gate.own.store(std::ptr::null_mut(), Ordering::Relaxed);
            }
        });
        self.0.leave();
    }
}

/// What the calls of this thread around an open world do with it: they use it no more until the
/// scope ends, its own calls inside get the opened one.
#[derive(Default)]
struct Around<'a> {
    /// The entry of the call that uses the world (`Local::took`).
    used: Option<Arc<Core>>,
    /// The frame whose call opened it ([`Frame::opened`]).
    over: Option<&'a Frame>,
}

impl Around<'_> {
    fn enter(core: &Arc<Core>) -> Self {
        // The call around it on a frame of this thread (point 2): this thread's calls use the
        // open world while the scope lasts.
        let over = held(core).map(registered);
        Around {
            used: local(|l| remove_last(&mut l.took.borrow_mut(), core)).flatten(),
            over: over.filter(|frame| frame.busy.get() && !frame.opened.replace(true)),
        }
    }

    fn leave(&mut self) {
        if let Some(frame) = self.over.take() {
            frame.opened.set(false);
        }
        local(|l| l.took.borrow_mut().extend(self.used.take()));
    }
}

/// Takes a world this thread opened ([`Slot::open`]) off its slot when the scope ends.
struct Opening<'a> {
    core: &'a Arc<Core>,
    address: *mut (),
    around: Around<'a>,
}

/// Takes the last `core` off `list`, if it is there.
fn remove_last(list: &mut Vec<Arc<Core>>, core: &Arc<Core>) -> Option<Arc<Core>> {
    let at = list.iter().rposition(|c| Arc::ptr_eq(c, core))?;
    Some(list.remove(at))
}

impl Drop for Opening<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.core.state);
        let at = state
            .open
            .iter()
            .rposition(|o| o.world.load(Ordering::Relaxed) == self.address);
        let open = at.map(|at| state.open.remove(at));
        drop(state);
        // `away` shut the gate when it ended; off the slot, no thread takes the world again.
        if let Some(open) = open {
            shut(&open.gate);
        }
        local(|l| {
            let mut opened = l.opened.borrow_mut();
            let at = opened.iter().rposition(|o| Arc::ptr_eq(&o.core, self.core));
            drop(at.map(|at| opened.remove(at)));
            l.withdrawn.set(l.withdrawn.get().min(opened.len()));
        });
        self.around.leave();
    }
}

/// Whether this thread is inside a host call of plugin code, or holds a world: what plugin code
/// opens there is the world of a step that is not over ([`Slot::open`]).
pub fn nested() -> bool {
    local(|l| l.away.get() || l.back.get() > 0 || !l.holds.borrow().is_empty()) == Some(true)
}

/// Plugin code inside a host call of other plugin code has a gate of its own (module docs,
/// point 6): the one around the host call stays shut until that call returns. The thread's own
/// state comes back when the inner scope ends, also on unwind.
struct Level(Option<(bool, u32, Option<Arc<Gate>>)>);

impl Level {
    /// `others`: the worlds around the scope are open with its own ([`Slot::others_open_too`]).
    fn enter(others: bool) -> Level {
        Level(
            local(|l| {
                (l.away.get() || l.back.get() > 0).then(|| {
                    let around = l.gate.borrow_mut().take();
                    if let Some(around) = around.as_ref().filter(|_| others) {
                        let gate = around.inner.get_or_init(Gate::new);
                        gate.used.store(false, Ordering::Relaxed);
                        *l.gate.borrow_mut() = Some(gate);
                    }
                    (l.away.replace(false), l.back.replace(0), around)
                })
            })
            .flatten(),
        )
    }
}

impl Drop for Level {
    fn drop(&mut self) {
        if let Some((away, back, gate)) = self.0.take() {
            local(|l| {
                l.away.set(away);
                l.back.set(back);
                *l.gate.borrow_mut() = gate;
            });
        }
    }
}

/// Runs `f`, plugin code, with the worlds this thread opened ([`Slot::open`]) open to the
/// threads that wait for them: they take them for their calls while `f` runs outside host
/// calls, and each host call takes them back first ([`back`]). Only `f()` when this thread
/// has none open, or inside a host call or another `away`.
pub fn away<R>(f: impl FnOnce() -> R) -> R {
    let _code = Handler::enter();
    let opens = local(|l| {
        if l.away.get() || l.back.get() > 0 || l.opened.borrow().is_empty() {
            return false;
        }
        let gate = l.gate.borrow();
        let Some(gate) = gate.as_ref() else {
            return false;
        };
        l.away.set(true);
        reopen(gate, l);
        true
    });
    let _away = (opens == Some(true)).then_some(Away);
    f()
}

/// Shuts the gate when plugin code with open worlds ends, also on unwind.
struct Away;

impl Drop for Away {
    fn drop(&mut self) {
        // As in `back`: only a wait keeps a handle.
        let taken = local(|l| {
            let gate = l.gate.borrow();
            gate.as_ref().filter(|gate| !try_shut(gate)).map(Arc::clone)
        });
        if let Some(gate) = taken.flatten() {
            shut(&gate);
        }
        local(|l| l.away.set(false));
    }
}

/// Takes the worlds this thread opened back for a host call ([`away`]): until the guard drops
/// they are this thread's alone, waiting for a thread that uses one now; then they are open
/// again. A thread with none open only counts its host calls.
pub fn back() -> Back {
    // Every host call passes here: the gate is used in place, and only a wait keeps a handle.
    let handler = Handler::pause();
    let (shuts, taken) = local(|l| {
        let depth = l.back.get();
        l.back.set(depth + 1);
        if depth > 0 || !l.away.get() {
            return (false, None);
        }
        let gate = l.gate.borrow();
        let taken = gate.as_ref().filter(|gate| !try_shut(gate));
        (gate.is_some(), taken.map(Arc::clone))
    })
    .unwrap_or_default();
    if let Some(gate) = taken {
        shut(&gate);
    }
    let was_taken = shuts
        && local(|l| {
            let gate = l.gate.borrow();
            gate.as_ref().is_some_and(|g| {
                g.used.load(Ordering::Relaxed) && g.used.swap(false, Ordering::Relaxed)
            })
        }) == Some(true);
    Back {
        shuts,
        was_taken,
        _handler: handler,
        thread: PhantomData,
    }
}

/// A host call of this thread ([`back`]); it stays on the thread.
#[derive(Debug)]
#[must_use = "the worlds are back only while the guard lives"]
pub struct Back {
    /// Whether this host call shut the thread's gate and opens it again.
    shuts: bool,
    was_taken: bool,
    /// Dropped after the gate is open again.
    _handler: Handler,
    thread: PhantomData<*const ()>,
}

impl Back {
    /// Whether another thread used the event's world this thread runs a handler with since its
    /// last host call: what that thread wrote waits in the world's queue.
    pub fn was_taken(&self) -> bool {
        self.was_taken
    }
}

impl Drop for Back {
    fn drop(&mut self) {
        local(|l| {
            l.back.set(l.back.get().saturating_sub(1));
            if self.shuts
                && let Some(gate) = l.gate.borrow().as_ref()
            {
                reopen(gate, l);
            }
        });
    }
}

/// Takes every world this thread opened off its slot for the rest of its scope, in a host
/// call ([`back`]) that is about to move or drop worlds it holds (it loads or unloads one):
/// no thread takes them from then on (module docs, point 6).
pub fn withdraw() {
    local(|l| {
        debug_assert!(
            !l.away.get() || l.back.get() > 0,
            "withdraw outside a host call"
        );
        let me = bell::bell();
        let opened = l.opened.borrow();
        for world in opened.iter() {
            lock(&world.core.state)
                .open
                .retain(|o| !Arc::ptr_eq(&o.gate.holder, &me));
        }
        l.withdrawn.set(opened.len());
    });
}

/// Opens the gate of this thread's open worlds and rings the threads that wait for them; `l`
/// is this thread's state.
fn reopen(gate: &Gate, l: &Local) {
    gate.state.store(AWAY, Ordering::Release);
    // Pairs with the fence of `take_open`: either this thread sees a request posted meanwhile
    // and rings its caller, or that caller sees the open gate.
    fence(Ordering::SeqCst);
    for world in l.opened.borrow().iter() {
        if world.core.pending.load(Ordering::Relaxed) {
            ring_queued(&world.core);
        }
    }
}

/// Shuts the gate of this thread's open worlds unless a thread uses one now.
fn try_shut(gate: &Gate) -> bool {
    gate.is_shut()
        || matches!(
            gate.state
                .compare_exchange(AWAY, SHUT, Ordering::Acquire, Ordering::Relaxed),
            Ok(_) | Err(SHUT)
        )
}

/// Shuts the gate of this thread's open worlds, after the thread that uses one gave it back.
fn shut(gate: &Arc<Gate>) {
    if try_shut(gate) {
        return;
    }
    gate.wanted.store(true, Ordering::Relaxed);
    // The call that uses the world may wait for a lock this thread holds: the wait chains lead
    // from here to it, so that wait hands its own call to this one (module docs, help).
    let taker = Target::Taken(Arc::clone(gate));
    bell::wait_for(Wait::Lent, Some(taker), None, || {
        if try_shut(gate) {
            Check::Done(())
        } else {
            Check::Sleep(crate::REPORT_AFTER)
        }
    });
    // A thread that found it wanted waits for the ring of `reopen`.
    gate.wanted.store(false, Ordering::Relaxed);
}

/// Rings the callers that wait for the world of `core`.
fn ring_queued(core: &Core) {
    for request in &lock(&core.state).queue {
        request.caller.ring();
    }
}
