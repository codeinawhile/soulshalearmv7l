//! The host gate's way H: contexts without a world of their own (the global owner's callbacks
//! without worlds, a thread's context) reach a world through the server's [`Handover`], and a
//! call a step's view cannot make runs once more on the whole world.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use soulshale_abi::{self as abi, BlockPos, WorldHandle, status};
use soulshale_platform::time::Duration;

use soulshale_handover::{Slot, Wait, owner_wait_for, thread_token, waker};

use super::{SLOW_READ, Subject, on_owner, on_owner_or_queue, read_on_owner};
use crate::api::write_behind::{self, QueuedWrite, WriteBehind, keep::CallArgs};
use crate::api::{self, Caller, Error, Owned, Result, World};
use crate::context::CallCtx;
use crate::lockcheck::CheckedMutex;
use crate::serial_lock::SerialLock;
use crate::{Handover, Plugin, PluginHost, ServerHost, WorldTask, crash, entry, timing};

const WORLD: WorldHandle = WorldHandle {
    index: 1,
    generation: 1,
};
/// Worlds of their own threads ([`Server::slots`]).
const OTHER: WorldHandle = WorldHandle {
    index: 3,
    generation: 1,
};
const THIRD: WorldHandle = WorldHandle {
    index: 4,
    generation: 1,
};

/// A world the handover lends: the view of a step (which cannot make writes that need the
/// world's ports) or the whole world.
struct Lent {
    whole: bool,
}

impl Owned for Lent {
    fn handle(&self) -> WorldHandle {
        WORLD
    }

    fn owns(&self, subject: &Subject) -> bool {
        matches!(*subject, Subject::World(w) | Subject::Block(w, _) if w.index == WORLD.index)
    }

    fn missing_write(&self) -> Error {
        if self.whole {
            Error::unsupported()
        } else {
            Error::wrong_owner()
        }
    }
}

/// The plugin API of a mock world: every function answers as the world does not implement it.
macro_rules! no_functions {
    ($t:ty) => {
        impl api::AdvancementsRead for $t {}
        impl api::AiRead for $t {}
        impl api::AiWrite for $t {}
        impl api::BlocksRead for $t {}
        impl api::BlocksWrite for $t {}
        impl api::BossBarsRead for $t {}
        impl api::BossBarsWrite for $t {}
        impl api::ChunksRead for $t {}
        impl api::ChunksWrite for $t {}
        impl api::CommandsWrite for $t {}
        impl api::EntitiesRead for $t {}
        impl api::EntitiesWrite for $t {}
        impl api::InventoriesRead for $t {}
        impl api::InventoriesWrite for $t {}
        impl api::MenuTargetsRead for $t {}
        impl api::MenuTargetsWrite for $t {}
        impl api::MenuStorageWrite for $t {}
        impl api::LootRead for $t {}
        impl api::PlayersRead for $t {}
        impl api::PlayersWrite for $t {}
        impl api::RaidsRead for $t {}
        impl api::RaidsWrite for $t {}
        impl api::RecipesRead for $t {}
        impl api::RecipesWrite for $t {}
        impl api::StructuresRead for $t {}
        impl api::StructuresWrite for $t {}
        impl api::WorldsRead for $t {}
        impl api::WorldsWrite for $t {}
    };
}

no_functions!(Lent);

/// The view of the step another world's owner is in while it waits for a plugin's lock: it
/// keeps that world's writes, and makes no write or read that needs the whole world.
struct Step<'a> {
    handle: WorldHandle,
    behind: &'a WriteBehind,
}

impl Owned for Step<'_> {
    fn handle(&self) -> WorldHandle {
        self.handle
    }

    fn owns(&self, subject: &Subject) -> bool {
        let index = self.handle.index;
        matches!(*subject, Subject::World(w) | Subject::Block(w, _) if w.index == index)
    }

    fn missing_write(&self) -> Error {
        Error::wrong_owner()
    }

    fn write_behind(&self) -> Option<&WriteBehind> {
        Some(self.behind)
    }
}

no_functions!(Step<'_>);

/// What the slots of the server's own worlds lend.
struct Views;

impl soulshale_handover::Lend for Views {
    type World<'a> = dyn World + 'a;
}

/// A server whose owners lend the view of a step first, then the whole world when asked for
/// it; it records each handover as (world index, whole asked).
#[derive(Default)]
struct Server {
    asked: CheckedMutex<Vec<(u32, bool)>>,
    /// How long each handover takes, in microseconds.
    micros: AtomicU64,
    /// Worlds of their own threads, by index; the others are lent by the mock owners.
    slots: Vec<(u32, Slot<Views>)>,
}

impl Handover for Server {
    fn with_world(
        &self,
        index: u32,
        whole: bool,
        f: &mut dyn FnMut(&mut dyn World, bool),
    ) -> std::result::Result<(), soulshale_handover::Refused> {
        self.asked.lock().expect("asked").push((index, whole));
        if let Some((_, slot)) = self.slots.iter().find(|(i, _)| *i == index) {
            return slot.call(whole, |world, lent_whole| f(world, lent_whole));
        }
        let micros = self.micros.load(Ordering::Relaxed);
        if micros > 0 {
            soulshale_platform::thread::sleep(Duration::from_micros(micros));
        }
        if index != WORLD.index {
            return Err(soulshale_handover::Refused::Closed);
        }
        f(&mut Lent { whole }, whole);
        Ok(())
    }

    fn entity_world(&self, _entity: u128) -> Option<u32> {
        None
    }

    fn hold(&self, world: &mut dyn World, f: &mut dyn FnMut()) {
        match self.slots.iter().find(|(i, _)| *i == world.handle().index) {
            Some((_, slot)) => slot.hold(world, false, f),
            None => f(),
        }
    }
}

impl Server {
    /// The slot of `world`, one of [`Server::slots`].
    fn slot(&self, world: WorldHandle) -> &Slot<Views> {
        let found = self.slots.iter().find(|(i, _)| *i == world.index);
        &found.expect("a world of its own thread").1
    }
}

impl ServerHost for Server {
    fn spawn_background(&self, _job: Box<dyn FnOnce() + Send>) {}

    fn shutdown(&self, _reason: &str) {}

    fn run_on_world(&self, _world: u32, _task: WorldTask) -> bool {
        false
    }

    fn plugin_disabled(&self, _plugin: &str) {}

    fn is_operator(&self, _player: u128) -> bool {
        false
    }

    fn player_world(&self, _player: u128) -> Option<u32> {
        None
    }

    fn handover(&self) -> Option<&dyn Handover> {
        Some(self)
    }
}

impl api::WorldsGlobal for Server {
    fn list(&self, _: &Caller<'_>, out: &mut dyn FnMut(&WorldHandle)) -> Result<()> {
        out(&WORLD);
        Ok(())
    }
}

impl api::WorldHandles for Server {
    fn current_handle(&self, index: u32) -> Option<WorldHandle> {
        (index == WORLD.index).then_some(WORLD)
    }
}

impl api::AdvancementsGlobal for Server {}
impl api::BedrockGlobal for Server {}
impl api::BlocksGlobal for Server {}
impl api::BossBarsGlobal for Server {}
impl api::ChunksGlobal for Server {}
impl api::ClientGlobal for Server {}
impl api::CommandsGlobal for Server {}
impl api::DataGlobal for Server {}
impl api::HostingGlobal for Server {}
impl api::InventoriesGlobal for Server {}
impl api::MenuStorageGlobal for Server {}
impl api::ItemsGlobal for Server {}
impl api::MapsGlobal for Server {}
impl api::NetworkGlobal for Server {}
impl api::PlayersGlobal for Server {}
impl api::RecipesGlobal for Server {}
impl api::SchedulerGlobal for Server {}
impl api::ScoreboardGlobal for Server {}
impl api::ServerGlobal for Server {}
impl api::EntitiesGlobal for Server {}
impl api::StructuresGlobal for Server {}
impl api::TrimGlobal for Server {}

/// A host with one plugin (a child entry: nothing to load) and the test server.
fn host() -> (PluginHost, Arc<Plugin>, Arc<Server>) {
    host_with(Server::default())
}

/// [`host`] with `server`.
fn host_with(server: Server) -> (PluginHost, Arc<Plugin>, Arc<Server>) {
    let host = PluginHost::empty();
    let inner = &host.inner;
    let plugin = Arc::new(Plugin {
        manifest: crate::loader::Manifest {
            id: "gate".to_owned(),
            name: "gate".to_owned(),
            version: "0".to_owned(),
            api: (abi::ABI_MAJOR, abi::ABI_MINOR),
            library: String::new(),
            depends: Vec::new(),
            soft_depends: Vec::new(),
            threading: crate::loader::Threading::Concurrent,
            uses: Vec::new(),
            provides: Vec::new(),
            description: String::new(),
            authors: Vec::new(),
            website: String::new(),
            sleep_safe: false,
        },
        local: 0,
        abi_id: u32::from(inner.index) << 16,
        data_dir: std::path::PathBuf::new(),
        sha256: String::new(),
        info: entry::Entry::child(0),
        tag: crash::Tag::new("gate", "0"),
        serialized: None,
        enabled: AtomicBool::new(true),
        config: CheckedMutex::new("host.config", None),
        refused: CheckedMutex::new("host.refused", std::collections::HashSet::new()),
        timing: timing::Timing::default(),
        parent: None,
        group: None,
        child_loading: AtomicBool::new(false),
        removed: AtomicBool::new(false),
        writes: AtomicU64::new(0),
        gate: super::Counts::default(),
        keeps_awake: AtomicBool::new(false),
    });
    inner
        .plugins
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(Arc::clone(&plugin));
    let server = Arc::new(server);
    host.set_server(Arc::clone(&server) as Arc<dyn ServerHost>);
    (host, plugin, server)
}

/// A write that needs the world's ports: a step's view answers `WRONG_OWNER`.
fn port_write(world: &mut dyn World) -> Result<()> {
    Err(world.missing_write())
}

#[test]
fn contexts_without_a_world_are_served_by_the_handover() {
    let (_host, plugin, server) = host();
    let block = Subject::Block(WORLD, BlockPos { x: 1, y: 2, z: 3 });
    // A callback of the global owner without worlds, and a thread's context (background).
    for mut ctx in [CallCtx::new(None, &plugin), CallCtx::thread(&plugin)] {
        assert!(on_owner(&mut ctx, &block, |_| Ok(())).is_ok());
        assert!(read_on_owner(&mut ctx, &block, |_| Ok(())).is_ok());
    }
    assert_eq!(*server.asked.lock().expect("asked"), [(1, false); 4]);
}

#[test]
fn a_call_a_step_cannot_make_runs_once_more_on_the_whole_world() {
    let (_host, plugin, server) = host();
    let world = Subject::World(WORLD);
    let mut ctx = CallCtx::thread(&plugin);
    // On the whole world the write gets its own answer, which is not retried.
    let answer = on_owner(&mut ctx, &world, port_write).map_err(|e| e.code);
    assert_eq!(answer, Err(status::UNSUPPORTED));
    assert_eq!(
        *server.asked.lock().expect("asked"),
        [(1, false), (1, true)]
    );
    // A world that is not loaded is not found, without a retry.
    server.asked.lock().expect("asked").clear();
    let other = Subject::World(WorldHandle {
        index: 2,
        generation: 1,
    });
    let answer = on_owner(&mut ctx, &other, port_write).map_err(|e| e.code);
    assert_eq!(answer, Err(status::NOT_FOUND));
    assert_eq!(*server.asked.lock().expect("asked"), [(2, false)]);
}

/// A callback's read that waits long for another world's owner is counted (made as a critical
/// call it could stop the JVM's safepoints); a read through a thread's context is not.
#[test]
fn a_callback_read_that_waits_long_for_another_world_is_counted() {
    let (_host, plugin, server) = host();
    let block = Subject::Block(WORLD, BlockPos { x: 1, y: 2, z: 3 });
    let read = |mut ctx: CallCtx<'_, '_>| read_on_owner(&mut ctx, &block, |_| Ok(())).is_ok();
    // A read the busy test machine made slow is counted by right: only a fast one checks.
    let started = std::time::Instant::now();
    assert!(read(CallCtx::new(None, &plugin)));
    if started.elapsed() < SLOW_READ {
        assert_eq!(plugin.gate.waited_reads.load(Ordering::Relaxed), 0);
    }
    plugin.gate.waited_reads.store(0, Ordering::Relaxed);
    let slow = u64::try_from(SLOW_READ.as_micros() * 2).expect("micros");
    server.micros.store(slow, Ordering::Relaxed);
    assert!(read(CallCtx::thread(&plugin)));
    assert_eq!(plugin.gate.waited_reads.load(Ordering::Relaxed), 0);
    assert!(read(CallCtx::new(None, &plugin)));
    assert_eq!(plugin.gate.waited_reads.load(Ordering::Relaxed), 1);
}

/// A callback that holds the plugin's lock writes into and reads from a world whose owner
/// waits for that lock with the view of its step: the write waits in that world's queue (W),
/// answered at once; a read the view cannot make would need the whole world, which the owner
/// cannot lend before the lock is free, so it is refused and counted instead of hanging.
#[test]
fn a_world_waiting_for_the_lock_queues_writes_and_counts_what_it_cannot_serve() {
    let mut server = Server::default();
    server.slots.push((OTHER.index, Slot::new("other")));
    let (_host, plugin, server) = host_with(server);
    let behind = WriteBehind::new(Arc::new(AtomicBool::new(false)));
    let holder = thread_token();
    let free = AtomicBool::new(false);
    let (wakers, waker_of_b) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let owner = scope.spawn(|| {
            let slot = &server.slots[0].1;
            let _owned = slot.own();
            let mut step = Step {
                handle: OTHER,
                behind: &behind,
            };
            let world: &mut dyn World = &mut step;
            slot.hold(world, false, || {
                wakers.send(waker()).expect("send");
                owner_wait_for(Wait::PluginLock, Some(holder), || {
                    free.load(Ordering::Acquire).then_some(())
                });
            });
        });
        let waker = waker_of_b.recv().expect("waker");
        let mut ctx = CallCtx::new(None, &plugin);
        let block = Subject::Block(OTHER, BlockPos { x: 1, y: 2, z: 3 });
        let queued = on_owner_or_queue(&mut ctx, &block, port_write, |_, _| {
            let write: QueuedWrite = Box::new(|_| Ok(()));
            Ok(((), (None, Vec::new(), write)))
        });
        assert!(queued.is_ok());
        assert!(behind.is_pending());
        let read = read_on_owner(&mut ctx, &Subject::World(OTHER), |w| Err(w.missing_write()));
        assert_eq!(read.map_err(|e| e.code), Err(status::WRONG_OWNER));
        assert_eq!(plugin.gate.lock_holder.load(Ordering::Relaxed), 1);
        free.store(true, Ordering::Release);
        waker.wake();
        owner.join().expect("owner");
    });
}

/// A write that waits in a world's queue and changes nothing when it applies.
#[allow(
    clippy::unnecessary_wraps,
    reason = "the shape of the function that queues a write"
)]
fn queue_nothing(_: &CallArgs, _: &dyn World) -> Result<((), write_behind::Queued)> {
    let write: QueuedWrite = Box::new(|_| Ok(()));
    Ok(((), (None, Vec::new(), write)))
}

/// Two worlds of their own threads fire events in turn at a serialized plugin whose handlers
/// write into and read from the other world (the listener probe of the behaviour comparison):
/// whichever world holds the plugin's lock, the other one waits for it holding the view of its
/// step and serves it, so every write waits in that world's queue, every read is answered, no
/// call is refused and nothing hangs.
#[test]
fn two_worlds_firing_in_turn_at_a_serialized_plugin_reach_each_other() {
    const ROUNDS: usize = 64;
    let mut server = Server::default();
    for world in [OTHER, THIRD] {
        server.slots.push((world.index, Slot::new("world")));
    }
    let (_host, plugin, server) = host_with(server);
    let lock = SerialLock::default();
    let done = [AtomicBool::new(false), AtomicBool::new(false)];
    let behinds = [OTHER, THIRD].map(|_| WriteBehind::new(Arc::new(AtomicBool::new(false))));
    std::thread::scope(|scope| {
        for (me, (own, other)) in [(OTHER, THIRD), (THIRD, OTHER)].into_iter().enumerate() {
            let (server, plugin, lock, done, behind) =
                (&server, &plugin, &lock, &done, &behinds[me]);
            scope.spawn(move || {
                let slot = server.slot(own);
                let _owned = slot.own();
                let block = Subject::Block(other, BlockPos { x: 1, y: 2, z: 3 });
                for _ in 0..ROUNDS {
                    let mut step = Step {
                        handle: own,
                        behind,
                    };
                    let mut ctx = CallCtx::new(Some(&mut step), plugin);
                    #[allow(clippy::mut_mut, reason = "the lock holds the context it gets")]
                    let guard = lock.lock(&mut &mut ctx);
                    assert!(guard.is_some());
                    let write = on_owner_or_queue(&mut ctx, &block, port_write, queue_nothing);
                    assert!(write.is_ok());
                    let read = read_on_owner(&mut ctx, &Subject::World(other), |_| Ok(()));
                    assert!(read.is_ok());
                    drop(guard);
                }
                done[me].store(true, Ordering::Release);
                // The world ticks on: its safe points serve the other one until it is done.
                let mut step = Step {
                    handle: own,
                    behind,
                };
                while !done[1 - me].load(Ordering::Acquire) {
                    slot.serve(&mut step, false);
                    std::thread::yield_now();
                }
            });
        }
    });
    assert!(behinds.iter().all(WriteBehind::is_pending));
    assert_eq!(plugin.gate.lock_holder.load(Ordering::Relaxed), 0);
}
