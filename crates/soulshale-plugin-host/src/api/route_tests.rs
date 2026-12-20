//! The host gate's way H: contexts without a world of their own (the global owner's callbacks
//! without worlds, a thread's context) reach a world through the server's [`Handover`], and a
//! call a step's view cannot make runs once more on the whole world.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use soulshale_abi::{self as abi, BlockPos, WorldHandle, status};
use soulshale_platform::time::Duration;

use super::{SLOW_READ, Subject, on_owner, read_on_owner};
use crate::api::{self, Caller, Error, Owned, Result, World};
use crate::context::CallCtx;
use crate::lockcheck::CheckedMutex;
use crate::{Handover, Plugin, PluginHost, ServerHost, WorldTask, crash, entry, timing};

const WORLD: WorldHandle = WorldHandle {
    index: 1,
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

impl api::AdvancementsRead for Lent {}
impl api::AiRead for Lent {}
impl api::AiWrite for Lent {}
impl api::BlocksRead for Lent {}
impl api::BlocksWrite for Lent {}
impl api::BossBarsRead for Lent {}
impl api::BossBarsWrite for Lent {}
impl api::ChunksRead for Lent {}
impl api::ChunksWrite for Lent {}
impl api::CommandsWrite for Lent {}
impl api::EntitiesRead for Lent {}
impl api::EntitiesWrite for Lent {}
impl api::InventoriesRead for Lent {}
impl api::InventoriesWrite for Lent {}
impl api::MenuTargetsRead for Lent {}
impl api::MenuTargetsWrite for Lent {}
impl api::MenuStorageWrite for Lent {}
impl api::LootRead for Lent {}
impl api::PlayersRead for Lent {}
impl api::PlayersWrite for Lent {}
impl api::RaidsRead for Lent {}
impl api::RaidsWrite for Lent {}
impl api::RecipesRead for Lent {}
impl api::RecipesWrite for Lent {}
impl api::StructuresRead for Lent {}
impl api::StructuresWrite for Lent {}
impl api::WorldsRead for Lent {}
impl api::WorldsWrite for Lent {}

/// A server whose owners lend the view of a step first, then the whole world when asked for
/// it; it records each handover as (world index, whole asked).
#[derive(Default)]
struct Server {
    asked: CheckedMutex<Vec<(u32, bool)>>,
    /// How long each handover takes, in microseconds.
    micros: AtomicU64,
}

impl Handover for Server {
    fn with_world(
        &self,
        index: u32,
        whole: bool,
        f: &mut dyn FnMut(&mut dyn World, bool),
    ) -> std::result::Result<(), abi::Status> {
        self.asked.lock().expect("asked").push((index, whole));
        let micros = self.micros.load(Ordering::Relaxed);
        if micros > 0 {
            soulshale_platform::thread::sleep(Duration::from_micros(micros));
        }
        if index != WORLD.index {
            return Err(status::NOT_FOUND);
        }
        f(&mut Lent { whole }, whole);
        Ok(())
    }

    fn entity_world(&self, _entity: u128) -> Option<u32> {
        None
    }

    fn hold(&self, _world: &mut dyn World, f: &mut dyn FnMut()) {
        f();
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
        waited_reads: AtomicU64::new(0),
        keeps_awake: AtomicBool::new(false),
    });
    inner
        .plugins
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(Arc::clone(&plugin));
    let server = Arc::new(Server::default());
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
    assert!(read(CallCtx::new(None, &plugin)));
    assert_eq!(plugin.waited_reads.load(Ordering::Relaxed), 0);
    let slow = u64::try_from(SLOW_READ.as_micros() * 2).expect("micros");
    server.micros.store(slow, Ordering::Relaxed);
    assert!(read(CallCtx::thread(&plugin)));
    assert_eq!(plugin.waited_reads.load(Ordering::Relaxed), 0);
    assert!(read(CallCtx::new(None, &plugin)));
    assert_eq!(plugin.waited_reads.load(Ordering::Relaxed), 1);
}
