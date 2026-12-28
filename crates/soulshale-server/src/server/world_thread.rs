//! The thread of a world in parallel mode: ticks on command, runs the world's tasks in between,
//! and keeps a world whose tick panicked until the server stops.

use soulshale_platform::thread::mailbox::{self, Receiver, Sender};
use std::panic::{self, AssertUnwindSafe};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use super::{Server, ServerMsg, StartError, crash, lent};
use crate::budget::Budget;
use crate::compute::Compute;
use crate::global::Global;
use crate::watchdog::Heartbeat;
use crate::world::{ServerWorld, TickContext, WorldId, WorldTask};

/// What the server sends a world thread.
pub(super) enum WorldMsg {
    /// The input of the tick that follows, ahead of the data pack functions.
    Input(TickTimes),
    Tick(TickTimes),
    Task(WorldTask),
    /// Lends the world to the server thread for global plugin callbacks and waits until it is
    /// given back ([`lent`]).
    Lend(std::sync::mpsc::Sender<lent::LentWorld>),
    /// Saves the world and ends the thread; without `save` nothing of it is saved.
    Stop {
        save: bool,
    },
}

/// What all worlds share of a tick.
#[derive(Clone, Copy)]
pub(super) struct TickTimes {
    pub(super) tick: u64,
    /// The game time when the tick began ([`TickContext::packet_time`]).
    pub(super) packet_time: i64,
    pub(super) runs_normally: bool,
    /// When the tick should end (clock nanoseconds).
    pub(super) deadline: u64,
}

impl TickTimes {
    /// The context of `world` for this tick.
    pub(super) fn context<'a>(
        self,
        world: WorldId,
        (compute, global, frame): (&'a Compute, &'a Global, &'a Arc<crate::frame::Frame>),
        outbox: &'a mut Vec<(WorldId, WorldTask)>,
    ) -> TickContext<'a> {
        TickContext::new(
            world,
            self.tick,
            self.packet_time,
            self.runs_normally,
            self.deadline,
            compute,
            global,
            frame,
            outbox,
        )
    }
}

/// Where the thread of a world at rest leaves it while it waits for the next message, so that the
/// server thread takes its short ticks ([`ServerWorld::tick_at_rest`]) without waking a thread for
/// each. The thread takes the world back before it handles a message.
#[derive(Default)]
struct Parked {
    world: Option<Box<ServerWorld>>,
    /// The messages the thread had handled when it left the world here.
    handled: u64,
}

impl Parked {
    fn take(parked: &Mutex<Parked>) -> Option<Box<ServerWorld>> {
        let mut parked = parked.lock().unwrap_or_else(PoisonError::into_inner);
        parked.world.take()
    }
}

pub(super) struct WorldThread {
    pub(super) sender: Sender<WorldMsg>,
    parked: Arc<Mutex<Parked>>,
    /// Ends with an error when the world crashed: it is not saved then.
    pub(super) handle: JoinHandle<()>,
}

impl WorldThread {
    /// Runs `tick` on the world when its thread left it here and has handled every message this
    /// thread sent it; whether it ran and took the tick.
    fn with_parked(&self, tick: impl FnOnce(&mut ServerWorld) -> bool) -> bool {
        // Held only while the thread leaves or takes the world: it is awake then.
        let Ok(mut parked) = self.parked.try_lock() else {
            return false;
        };
        parked.handled == self.sender.sent() && parked.world.as_deref_mut().is_some_and(tick)
    }

    /// Whether the thread left its world at rest here.
    pub(super) fn is_parked(&self) -> bool {
        self.with_parked(|_| true)
    }

    /// The short tick of a world at rest; `false` when its thread has to take the tick.
    pub(super) fn tick_at_rest(&self, ctx: &mut TickContext<'_>) -> bool {
        self.with_parked(|world| {
            // The level works with the server's current game data (a reload replaces it).
            world
                .level_mut()
                .set_game_data(Some(ctx.global.world.game()));
            world.tick_at_rest(ctx)
        })
    }
}

/// The worlds whose threads still have to end their tick. A world counts once: one that crashes
/// before or after its tick may tell of both.
#[derive(Default)]
pub(super) struct Ticking {
    /// By world index.
    worlds: Vec<bool>,
    left: usize,
}

impl Ticking {
    fn start(&mut self, index: usize, thread: &WorldThread, times: TickTimes) {
        // A thread that is gone answers nothing.
        if thread.sender.send(WorldMsg::Tick(times)).is_ok() {
            if self.worlds.len() <= index {
                self.worlds.resize(index + 1, false);
            }
            self.worlds[index] = true;
            self.left += 1;
        }
    }

    /// The world ticked or crashed.
    pub(super) fn ended(&mut self, id: WorldId) {
        if let Some(ticking) = self.worlds.get_mut(id.index())
            && std::mem::take(ticking)
        {
            self.left -= 1;
        }
    }

    pub(super) fn any(&self) -> bool {
        self.left > 0
    }
}

/// Starts the tick of every world: on its thread, or here at once when the thread left the world
/// at rest. Each thread returned answers with [`ServerMsg::WorldTicked`] or
/// [`ServerMsg::WorldCrashed`]; those of the worlds `crashed`, whose crash the server knows of,
/// would not answer any more.
pub(super) fn start_ticks(
    threads: &[Option<WorldThread>],
    crashed: &[WorldId],
    times: TickTimes,
    shared: (&Compute, &Global, &Arc<crate::frame::Frame>),
) -> Ticking {
    let mut ticking = Ticking::default();
    let mut parked = Vec::new();
    for (index, thread) in threads.iter().enumerate() {
        let Some(thread) = thread else {
            continue;
        };
        if crashed.iter().any(|id| id.index() == index) {
            continue;
        }
        if thread.is_parked() {
            parked.push((index, thread));
        } else {
            ticking.start(index, thread, times);
        }
    }
    // While the others tick. One context serves every world: a short tick queues no work for
    // other worlds and does not ask the context for its world.
    let mut outbox = Vec::new();
    let mut ctx = times.context(WorldId(0), shared, &mut outbox);
    for (index, thread) in parked {
        if !thread.tick_at_rest(&mut ctx) {
            ticking.start(index, thread, times);
        }
    }
    ticking
}

pub(super) fn spawn_world_thread(
    mut world: ServerWorld,
    compute: &Compute,
    budget: &Arc<Budget>,
    global: &Arc<Global>,
    server: Sender<ServerMsg>,
    heartbeat: Arc<Heartbeat>,
) -> Result<WorldThread, StartError> {
    let (sender, receiver) = mailbox::channel::<WorldMsg>();
    let wake = sender.clone();
    world.set_chunk_waker(Arc::new(move || {
        let _ = wake.send(WorldMsg::Task(Box::new(ServerWorld::pump_chunks)));
    }));
    // A paused world gets no ticks: a no-op task lets its thread hand back memory.
    let idle = sender.clone();
    budget.add_idle_waker(Box::new(move || {
        let _ = idle.send(WorldMsg::Task(Box::new(|_| {})));
    }));
    let name = format!("World {}", world.dimension());
    let crash_context = format!("Ticking world {}", world.dimension());
    let id = world.id();
    let frame = Arc::clone(world.frame());
    // Boxed and in an `Option`, so a lend can move it to the server thread and back cheaply.
    let mut world = Some(Box::new(world));
    let parked = Arc::<Mutex<Parked>>::default();
    let cell = Arc::clone(&parked);
    let thread_compute = compute.clone();
    let global = Arc::clone(global);
    let budget = Arc::clone(budget);
    let body = move || {
        let result = panic::catch_unwind(AssertUnwindSafe(|| {
            world_loop(
                &mut world,
                &cell,
                &receiver,
                &server,
                &thread_compute,
                &budget,
                &global,
                &frame,
                &heartbeat,
            );
            // The last sender is gone.
            drop(Parked::take(&cell));
        }));
        if let Err(payload) = result {
            heartbeat.leave();
            crash::report(
                frame.operator.dir(),
                &global.edge.version,
                &crash_context,
                payload.as_ref(),
            );
            let _ = server.send(ServerMsg::WorldCrashed(id));
            if let Some(world) = world.as_deref_mut() {
                crashed_loop(world, &receiver, &global);
            }
        }
    };
    let handle = compute
        .scheduler()
        .spawn_thread(name, Box::new(body))
        .map_err(|e| StartError::Io(format!("cannot start a world thread: {e}")))?;
    Ok(WorldThread {
        sender,
        parked,
        handle,
    })
}

/// The loop of a world thread: ticks on command and runs the world's tasks in between. Ends
/// when the world does not come back from a lend (the server unloaded it).
#[allow(
    clippy::too_many_arguments,
    reason = "shared state and frame are separate parameters"
)]
fn world_loop(
    slot: &mut Option<Box<ServerWorld>>,
    parked: &Mutex<Parked>,
    receiver: &Receiver<WorldMsg>,
    server: &Sender<ServerMsg>,
    compute: &Compute,
    budget: &Budget,
    global: &Global,
    frame: &std::sync::Arc<crate::frame::Frame>,
    heartbeat: &Heartbeat,
) {
    // The thread owns its world outside of holds: its own calls on it are refused instead of
    // waiting for itself, and its synchronous chunk loads decline the generators they wait for.
    let mut owned = crate::plugins::own_worlds(global, slot.as_deref().into_iter());
    // The work for other worlds of the input ahead of the tick.
    let mut queued = Vec::new();
    for (handled, msg) in (1..).zip(receiver) {
        if slot.is_none() {
            *slot = Parked::take(parked);
        }
        heartbeat.enter(&global.ticking.clock);
        let Some(world) = slot.as_deref_mut() else {
            return;
        };
        // The level works with the server's current game data (a reload replaces it).
        world.level_mut().set_game_data(Some(global.world.game()));
        match msg {
            WorldMsg::Input(times) => {
                let shared = (compute, global, frame);
                world.input_ahead(&mut times.context(world.id(), shared, &mut queued));
            }
            WorldMsg::Tick(times) => {
                let mut outbox = std::mem::take(&mut queued);
                let shared = (compute, global, frame);
                world.tick(&mut times.context(world.id(), shared, &mut outbox));
                let _ = server.send(ServerMsg::WorldTicked(world.id(), outbox));
            }
            WorldMsg::Task(task) => task(world),
            WorldMsg::Lend(reply) => {
                if let Some(lent) = slot.take() {
                    *slot = lent::lend(lent, reply, || heartbeat.leave());
                    if slot.is_none() {
                        return;
                    }
                    // The first plugin was turned on meanwhile: the world has its slot now.
                    if owned.is_empty() {
                        owned = crate::plugins::own_worlds(global, slot.as_deref().into_iter());
                    }
                }
            }
            WorldMsg::Stop { save } => {
                if save {
                    world.stop(global, frame);
                } else {
                    world.abandon(global);
                }
                heartbeat.leave();
                return;
            }
        }
        heartbeat.leave();
        budget.release_thread_memory();
        if slot.as_deref().is_some_and(ServerWorld::is_resting) {
            *parked.lock().unwrap_or_else(PoisonError::into_inner) = Parked {
                world: slot.take(),
                handled,
            };
        }
    }
}

/// After a panic the world neither ticks nor runs tasks any more, and it is not saved: what a
/// phase had taken out of it (its entities, its players) went with the unwind, so it keeps its
/// last save. The server stops, and the thread ends with an error, so the shutdown can say the
/// world was not saved. [`ServerMsg::WorldCrashed`] was the answer to a tick the server sent
/// before it knew ([`Ticking`]).
fn crashed_loop(world: &mut ServerWorld, receiver: &Receiver<WorldMsg>, global: &Global) {
    for msg in receiver {
        match msg {
            // A dropped reply tells the server the world is not lent.
            WorldMsg::Input(_) | WorldMsg::Tick(_) | WorldMsg::Task(_) | WorldMsg::Lend(_) => {}
            WorldMsg::Stop { .. } => {
                world.abandon(global);
                panic::resume_unwind(Box::new("a crashed world is not saved"));
            }
        }
    }
}

impl Server {
    /// Stops the server after a world's thread told of its crash.
    pub(super) fn world_crashed(&mut self, id: WorldId) {
        log::error!(
            "The thread of world {} crashed; stopping the server",
            self.global.world.dimensions.name(id).unwrap_or("?")
        );
        self.running = false;
        self.crashed.push(id);
    }
}
