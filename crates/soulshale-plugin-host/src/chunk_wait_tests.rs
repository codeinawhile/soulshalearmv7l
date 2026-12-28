//! Structure events of a chunk job for a serialized plugin whose lock's holder waits for that
//! chunk: the holder runs them nested; what cannot run there gives the step up.

#![allow(clippy::expect_used, reason = "a test: a failed step fails it")]

use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;

use soulshale_abi::events::{SubscribeSpec, event};
use soulshale_abi::worldgen::StructureTransformer;
use soulshale_abi::{self as abi, BlockPos, EventHeader, Status, size_of, status};
use soulshale_handover::{Lend, Refused, Slot, Wait, as_job, end_leases, owner_wait, refused};

use crate::api::events::EventsHost as _;
use crate::api::worldgen::WorldgenHost as _;
use crate::api::{StructureDecision, StructureHook, StructurePart};
use crate::entry::Entry;
use crate::interop::tests::{on, running, serialized};
use crate::serial_lock::SerialLock;
use crate::{GlobalWorlds, Plugin, PluginHost};

/// What the handler does.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Handler {
    /// Leaves the structure out.
    Cancels,
    /// Adds a transformer.
    Transforms,
    /// Cannot run nested in the plugin's own call (the state of an SDK plugin).
    InUse,
}

struct Listener {
    host: PluginHost,
    plugin: Arc<Plugin>,
    handler: Handler,
    /// Whether the plugin is in a call.
    busy: AtomicBool,
    /// The events the handler decided about.
    asked: AtomicU32,
}

extern "C" fn structure(user: *mut c_void, _: abi::Ctx, header: *mut EventHeader) -> Status {
    // SAFETY: the listener of the test, and the record of the running event.
    let (this, header) = unsafe { (&*user.cast::<Listener>(), &mut *header) };
    if this.handler == Handler::InUse && this.busy.load(Ordering::SeqCst) {
        return status::WRONG_PHASE;
    }
    assert!(soulshale_handover::generating());
    this.asked.fetch_add(1, Ordering::SeqCst);
    if this.handler == Handler::Transforms {
        let spec = StructureTransformer {
            size: size_of::<StructureTransformer>(),
            user: std::ptr::null_mut(),
            drop: None,
            block: None,
            entity: None,
        };
        assert!(on(&this.host, &this.plugin).transform(&spec).is_ok());
    } else {
        header.cancelled = 1;
    }
    status::OK
}

fn listener(handler: Handler) -> Arc<Listener> {
    let host = running();
    let plugin = serialized(&host, "towns");
    let this = Arc::new(Listener {
        host,
        plugin,
        handler,
        busy: AtomicBool::new(false),
        asked: AtomicU32::new(0),
    });
    let spec = SubscribeSpec {
        size: size_of::<SubscribeSpec>(),
        kind: event::STRUCTURE_GENERATE,
        priority: 0,
        flags: 0,
        run: structure,
        drop: None,
        user: Arc::as_ptr(&this).cast_mut().cast(),
    };
    assert!(on(&this.host, &this.plugin).subscribe(&spec).is_ok());
    this
}

/// A [`StructureDecision`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Made {
    Place,
    Skip,
    Transform,
    GiveUp,
}

fn place(hook: &StructureHook) -> Made {
    let pos = BlockPos { x: 0, y: 0, z: 0 };
    let decision = hook.placing(&StructurePart {
        structure: "minecraft:village_plains",
        chunk: [0, 0],
        bounds: (pos, pos),
    });
    match decision {
        StructureDecision::Place => Made::Place,
        StructureDecision::Skip => Made::Skip,
        StructureDecision::Transform(_) => Made::Transform,
        StructureDecision::GiveUp => Made::GiveUp,
    }
}

impl Listener {
    /// Runs `waits` in a call of the plugin.
    fn call(&self, waits: impl FnOnce()) {
        let ran = self.plugin.call("a handler", || {
            self.busy.store(true, Ordering::SeqCst);
            waits();
            self.busy.store(false, Ordering::SeqCst);
            status::OK
        });
        assert_eq!(ran, status::OK);
    }

    /// The decision of the chunk job, whose event a call of the plugin held up.
    fn check(&self, decision: Made) {
        let nests = self.handler != Handler::InUse;
        assert_eq!(self.asked.load(Ordering::SeqCst), u32::from(nests));
        match self.handler {
            Handler::Cancels => assert_eq!(decision, Made::Skip),
            Handler::Transforms => assert_eq!(decision, Made::Transform),
            Handler::InUse => {
                assert_eq!(decision, Made::GiveUp);
                // The step runs again after the call: then the plugin decides.
                let again = as_job(1, || place(&self.host.structure_hook(0)));
                assert_eq!(again, Made::Skip);
            }
        }
    }
}

const HANDLERS: [Handler; 3] = [Handler::Cancels, Handler::Transforms, Handler::InUse];

/// The plugin's call loads the chunk itself; a worker or its own thread runs the job.
#[test]
fn a_structure_event_reaches_the_plugin_that_waits_for_its_chunk() {
    for handler in HANDLERS {
        for own_thread in [false, true] {
            let this = listener(handler);
            let hook = this.host.structure_hook(0);
            let job = || as_job(1, || place(&hook));
            let mut decision = None;
            this.call(|| {
                if own_thread {
                    refused();
                    decision = Some(job());
                } else {
                    let (send, done) = mpsc::channel();
                    std::thread::scope(|scope| {
                        scope.spawn(move || send.send(job()));
                        let made = owner_wait(Wait::ChunkLoad, || done.try_recv().ok());
                        decision = Some(made);
                    });
                }
                assert_eq!(refused(), handler == Handler::InUse);
            });
            this.check(decision.expect("the job ended"));
        }
    }
}

/// What the world of the next test is lent as.
struct Loading;

impl Lend for Loading {
    type World<'a> = u32;
}

/// The plugin's call waits for a world whose thread waits for the chunk: a plugin that cannot be
/// asked meanwhile gets no world instead of waiting for ever.
#[test]
fn a_structure_event_reaches_the_plugin_that_waits_for_the_loading_world() {
    for handler in HANDLERS {
        let this = listener(handler);
        let hook = this.host.structure_hook(0);
        let world = Slot::<Loading>::new("loading");
        let (send, done) = mpsc::channel();
        let (loads, loading) = mpsc::channel();
        let (end, ended) = mpsc::channel();
        let decision = std::thread::scope(|scope| {
            let world = &world;
            // Dropped here when an assertion below fails, so the owner ends too.
            let end = end;
            let over = move || ended.try_recv() != Err(mpsc::TryRecvError::Empty);
            let owner = scope.spawn(move || {
                let owned = world.own();
                loads.send(()).expect("the call waits for it");
                let decision = owner_wait(Wait::ChunkLoad, || done.try_recv().ok());
                if decision == Made::GiveUp {
                    // The load tries the step again as long as the call goes on.
                    owner_wait(Wait::ChunkLoad, || over().then_some(()));
                    return decision;
                }
                drop(owned);
                // More than once: a call that still ends the event it ran gets no world yet. A
                // server's owner is woken for it (`Slot::wake_with`).
                while !over() {
                    world.serve(&mut 0, true);
                    std::thread::yield_now();
                }
                decision
            });
            loading.recv().expect("the world loads");
            this.call(|| {
                scope.spawn(move || send.send(as_job(1, || place(&hook))));
                let got = world.call(true, |_, _| ());
                end_leases();
                let refused = (handler == Handler::InUse).then_some(Refused::Cycle);
                assert_eq!(got.err(), refused);
            });
            let _ = end.send(());
            owner.join().expect("the world goes on")
        });
        this.check(decision);
    }
}

/// The one world of a server that turns a plugin on or off.
struct Started<'a>(&'a Slot<Loading>, u32);

impl GlobalWorlds for Started<'_> {
    fn lend(&mut self) {}

    fn with_world(
        &mut self,
        _: u32,
        _: &mut dyn FnMut(&mut dyn crate::api::World) -> Status,
    ) -> Status {
        status::NOT_FOUND
    }

    fn open_world(&mut self, _: &crate::WorldCreator<'_>, _: bool) -> crate::api::Result<u32> {
        Err(crate::api::Error::unsupported())
    }

    fn entity_world(&mut self, _: u128) -> Option<u32> {
        None
    }

    fn hold(&mut self, f: &mut dyn FnMut()) {
        self.0.hold(&mut self.1, true, f);
    }

    fn open(&mut self, f: &mut dyn FnMut()) {
        self.0.open(&mut self.1, true, f);
    }
}

/// Whether a handler of the plugin of the next test runs, and how often its `enable` or
/// `disable` ran.
static IN_HANDLER: AtomicBool = AtomicBool::new(false);
static RAN: AtomicU32 = AtomicU32::new(0);

/// As the state of an SDK plugin: in use while a handler runs.
extern "C" fn lifecycle(_: abi::Ctx) -> Status {
    if IN_HANDLER.load(Ordering::SeqCst) {
        return status::WRONG_PHASE;
    }
    RAN.fetch_add(1, Ordering::SeqCst);
    status::OK
}

/// What the thread with the worlds does with the plugin.
#[derive(Clone, Copy, Debug)]
enum Turns {
    On,
    Off,
    /// A development reload: the old build's `disable`, then the new one's `enable`.
    Anew,
}

/// A handler on a worker reads the world of the thread that turns its plugin on or off or reloads
/// it: it gets the world, and `enable` and `disable` run after it instead of failing nested in it.
#[test]
fn a_plugin_is_turned_on_and_off_while_its_handler_waits_for_the_world() {
    let host = running();
    let listed = serialized(&host, "guard");
    let plugin = Plugin {
        serialized: Some(SerialLock::default()),
        ..Plugin::new(
            listed.manifest.clone(),
            (listed.local, listed.abi_id),
            std::path::PathBuf::new(),
            "0".to_owned(),
            Entry::with_lifecycle(lifecycle),
        )
    };
    for (turns, runs) in [(Turns::On, 1), (Turns::Off, 1), (Turns::Anew, 2)] {
        let world = Slot::<Loading>::new("starting");
        let (send, handling) = mpsc::channel();
        std::thread::scope(|scope| {
            let _owned = world.own();
            let (world, plugin) = (&world, &plugin);
            let handler = scope.spawn(move || {
                let ran = plugin.call("a handler", || {
                    IN_HANDLER.store(true, Ordering::SeqCst);
                    let _ = send.send(());
                    let got = world.call(false, |_, _| ());
                    IN_HANDLER.store(false, Ordering::SeqCst);
                    assert_eq!(got.err(), None);
                    status::OK
                });
                end_leases();
                assert_eq!(ran, status::OK);
            });
            handling.recv().expect("the handler runs");
            let mut worlds = Started(world, 0);
            match turns {
                Turns::On => {
                    let _ = host.inner.call_enable(plugin, &mut worlds);
                }
                Turns::Off => plugin.call_disable(&mut worlds),
                Turns::Anew => {
                    let package = crate::loader::Package {
                        path: std::path::PathBuf::new(),
                        manifest: plugin.manifest.clone(),
                        library: std::path::PathBuf::new(),
                        sha256: String::new(),
                    };
                    let new = Entry::with_lifecycle(lifecycle);
                    let replaced = host.replace(plugin, &package, new, &mut worlds);
                    assert_eq!(replaced, Ok(()));
                }
            }
            // Lets the handler end when the call did not wait for it.
            while !handler.is_finished() {
                world.serve(&mut 0, true);
                std::thread::yield_now();
            }
        });
        assert_eq!(RAN.swap(0, Ordering::SeqCst), runs, "{turns:?}");
    }
}

/// Whether the handler of the next test got the world.
static GOT: AtomicU32 = AtomicU32::new(0);

extern "C" fn reads(user: *mut c_void, _: abi::Ctx, _: *mut EventHeader) -> Status {
    // SAFETY: the slot of the test, which outlives its events.
    let world = unsafe { &*user.cast::<Slot<Loading>>() };
    if world.call(true, |_, _| ()).is_ok() {
        GOT.fetch_add(1, Ordering::SeqCst);
    }
    status::OK
}

/// The handlers of what the global owner tells of plugins reach its worlds.
#[test]
fn handlers_of_changed_plugins_and_handlers_reach_the_worlds() {
    let host = running();
    let (guard, shop) = (serialized(&host, "guard"), serialized(&host, "shop"));
    let world = Slot::<Loading>::new("told");
    let _owned = world.own();
    let subscribe = |plugin: &Arc<Plugin>, kind| {
        let spec = SubscribeSpec {
            size: size_of::<SubscribeSpec>(),
            kind,
            priority: 0,
            flags: 0,
            run: reads,
            drop: None,
            user: std::ptr::from_ref(&world).cast_mut().cast(),
        };
        assert!(on(&host, plugin).subscribe(&spec).is_ok());
    };
    for kind in [
        event::HANDLERS_CHANGED,
        event::PLUGIN_ENABLE,
        event::PLUGIN_DISABLE,
    ] {
        subscribe(&guard, kind);
    }
    let sold = on(&host, &shop).kind_of("shop:sold");
    subscribe(&shop, sold.map_err(|e| e.code).expect("a kind"));
    let mut worlds = Started(&world, 0);
    host.run_global_tasks(1, &mut worlds);
    assert_eq!(GOT.swap(0, Ordering::SeqCst), 1, "handlers changed");
    assert_eq!(host.inner.call_enable(&shop, &mut worlds), status::OK);
    assert_eq!(GOT.swap(0, Ordering::SeqCst), 1, "enabled");
    host.disable_all(&mut worlds);
    assert_eq!(GOT.swap(0, Ordering::SeqCst), 1, "disabled");
}
