//! Native plugin host: loading and validation, event bus, handle tables, lifecycle, crash attribution and slot provider adapters.
//!
//! The server owns one [`PluginHost`]. It
//!
//! 1. discovers and validates the packages in `plugins/` and calls their `load` before the
//!    worlds exist ([`PluginHost::load`]), so plugins can register commands, events and slot
//!    providers;
//! 2. hands the plugins' command trees to the server ([`PluginHost::command_trees`]) and
//!    hands their generators to the server ([`PluginHost::chunk_generator`]);
//! 3. enables them once the server runs ([`PluginHost::enable_all`]), fires events at the
//!    server's hook points, runs scheduled tasks on their owners, and disables them at
//!    shutdown.
//!
//! The server implements the traits generated from the ABI definition ([`api::Server`]
//! server-wide, [`api::World`] per world, borrowed by its owner for a call) and the few things
//! the host itself needs ([`ServerHost`]). Everything that crosses into plugin code goes through one guard: the plugin
//! is recorded for crash reports, serialized plugins are locked, re-entrant calls are refused unless
//! the handler allows nesting (to a limited depth),
//! and a contained panic disables the plugin, except in an event handler: that cancels the event.

pub mod api;
pub mod areas;
mod audio;
mod blocks;
mod change;
mod children;
mod click;
mod commands;
mod console;
mod context;
mod density;
pub use context::{PlayerWorlds, with_player_worlds};
pub mod crash;
mod enter;
mod entity_views;
mod entry;
mod events;
mod generator;
mod global_worlds;
mod goals;
pub mod hang_report;
mod held;
mod hosted_lock;
pub mod http;
mod interop;
mod join_gates;
mod list;
pub mod loader;
pub mod lockcheck;
mod manager;
mod no_wait;
mod off;
mod owned;
mod packets;
mod permissions;
mod pins;
mod player_data;
mod programs;
mod quota;
mod registry;
mod required;
mod restart;
mod scheduler;
mod searches;
mod serial_lock;
mod server;
pub mod server_log;
mod services;
mod settings;
mod sink;
pub mod snapshot;
pub mod stamp;
mod stop;
mod switch;
mod timing;
mod user;

pub use timing::PluginTime;

use crate::lockcheck::{CheckedMutex, CheckedRwLock};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, PoisonError, Weak};

use soulshale_abi::{self as abi, Status, status};

pub use api::fakeplayers::FakePlayer;
pub use blocks::{BlockBox, SetMode};
pub use change::{Change, ChangeEnd, ChangeReply};
pub use click::CLICK_CALLBACK_PREFIX;
pub use commands::{
    Arg, ArgValue, CommandNode, CommandTree, SUGGEST_PREFIX, Sender, Suggested, TypedArg,
};
pub use density::PluginDensity;
pub use entity_views::EntityView;
pub use events::{
    BatchTaker, ChatLine, ChatRenderer, ChatSignature, ConfiguringPlayer, DamageReductions,
    DamagedBy, DeathSound, EditSource, EditedChunk, EntityDying, EventWorlds, GameEvent,
    InteractTarget, LoginOutcome, NewText, OfferedPack, PingStatus, PlaceFacts, PlannedBlocks,
    PlayerDeath, RespawnPlace, SpawnPoint, TextDecision, Victim, check_resource_pack,
};
pub use generator::{
    ForArea, GeneratorFailure, GeneratorInstance, GeneratorProvider, GeneratorWorld, Marks,
    MissingGeneratorGuard, PluginPopulator,
};
pub use global_worlds::GlobalWorlds;
pub use goals::PluginGoal;
pub use list::{PluginEntry, PluginState};
pub use loader::{Manifest, Threading};
pub use manager::{
    CHILD_MANAGER_SERVICE, MANAGER_SERVICE, ManagedPlugin, ManagerEnd, ManagerRequest,
    ManagerTable, PushManaged, manager_end, manager_op,
};
pub use packets::{
    Around, PacketInterest, PacketProtocol, PacketStage, Peer, Protocol, Sent, Verdict, packet_id,
};
pub use permissions::{EndedGrant, Nodes};
pub use player_data::{PlayerDataProvider, PlayerRecord};
pub use programs::{ProgramLine, is_program};
pub use required::{Admission, MissingPlugin};
pub use restart::RestartDone;
pub use scheduler::{ChunkRequest, ChunkRequestDone};
use serial_lock::SerialLock;
pub use server::{Handover, ServerHost};
pub use settings::{Constants, Game, ServerJar, Settings};
pub use snapshot::{GlobalSnapshot, GlobalWrite, Snapshot, SnapshotPlayer, SnapshotWorld, TextBuf};
pub use stop::{HeldUp, StopLimits, StuckDisable};
pub use switch::{SwitchReply, Switched, Target, TargetKind};

/// A message for players.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Text<'a> {
    /// Plain text.
    Plain(&'a str),
    /// A JSON text component.
    Json(&'a str),
}

impl<'a> Text<'a> {
    /// The text as given (plain or JSON).
    pub fn as_str(&self) -> &'a str {
        match *self {
            Text::Plain(s) | Text::Json(s) => s,
        }
    }
}

/// A new extra world (`world_create`, Bukkit's `WorldCreator`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldCreator<'a> {
    /// Name and folder.
    pub name: &'a str,
    /// One of [`soulshale_abi::worlds::environment`].
    pub environment: u32,
    /// The generator name or dimension key; empty for `normal`.
    pub generator: &'a str,
    /// `None`: random.
    pub seed: Option<i64>,
    /// Whether structures are generated.
    pub structures: bool,
    /// Whether a new world gets a bonus chest near its searched spawn.
    pub bonus_chest: bool,
    /// The settings of a new world's generator (JSON); empty for its preset's.
    pub generator_settings: &'a str,
    /// The dimension type key of a new world (a data pack's); empty for the environment's.
    pub dimension_type: &'a str,
    /// The spawn of a new world instead of the search (position, yaw and pitch).
    pub spawn: Option<([f64; 3], [f32; 2])>,
    /// The world type a plugin generator's built-in parts are (`flat`, `amplified`,
    /// `large_biomes`); empty for `normal`.
    pub base: &'a str,
    /// The generator `generator` takes an existing world over from; empty for a missing one.
    /// `None`: the world keeps its own.
    pub replaces: Option<&'a str>,
    /// Whether it is refused when there is anything under its name.
    pub only_new: bool,
}

/// Where an entity is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Location {
    /// The world.
    pub world: u32,
    /// The position.
    pub pos: [f64; 3],
    /// Yaw in degrees.
    pub yaw: f32,
    /// Pitch in degrees.
    pub pitch: f32,
}

/// Work for a world's owner ([`ServerHost::run_on_world`]).
pub type WorldTask = Box<dyn FnOnce(&mut dyn crate::api::World) + Send>;

/// No worlds: a host without a game (tests, tools).
#[derive(Debug, Default)]
pub struct NoWorlds;

impl GlobalWorlds for NoWorlds {
    fn lend(&mut self) {}

    fn with_world(
        &mut self,
        _world: u32,
        _f: &mut dyn FnMut(&mut dyn crate::api::World) -> Status,
    ) -> Status {
        soulshale_abi::status::NOT_FOUND
    }

    fn open_world(
        &mut self,
        _creator: &WorldCreator<'_>,
        _create: bool,
    ) -> crate::api::Result<u32> {
        Err(crate::api::Error::unsupported())
    }

    fn entity_world(&mut self, _entity: u128) -> Option<u32> {
        None
    }
}

const LOADING: u8 = 0;
const RUNNING: u8 = 1;

/// How many plugins [`Inner::with_plugin`] finds without the lock.
const CALLED: usize = 64;

/// A plugin's value that may cross threads: its user data, or a spec holding its functions and
/// user data. The plugin declares how they may be used (its threading mode; providers are
/// thread-safe by contract), and the host calls them only that way.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Shared<T>(pub(crate) T);

// SAFETY: see the type: the plugin's contract makes its values usable from the threads the host
// calls them on.
unsafe impl<T> Send for Shared<T> {}
// SAFETY: as above.
unsafe impl<T> Sync for Shared<T> {}

impl<T> std::ops::Deref for Shared<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

/// Plugin user data that may cross threads.
pub(crate) type SendPtr = Shared<*mut std::ffi::c_void>;

/// A loaded plugin. Never unloaded: its library stays mapped until the process ends.
pub(crate) struct Plugin {
    pub(crate) manifest: Manifest,
    pub(crate) local: u32,
    pub(crate) abi_id: abi::PluginId,
    pub(crate) data_dir: PathBuf,
    pub(crate) sha256: String,
    pub(crate) info: entry::Entry,
    pub(crate) tag: &'static crash::Tag,
    serialized: Option<SerialLock>,
    pub(crate) enabled: AtomicBool,
    /// Its `disable` runs or ran since it was enabled ([`Self::call_for_area`]).
    pub(crate) disabling: AtomicBool,
    /// Why it does not run, when the host knows; for a crashed child whose handlers still run
    /// also while it is enabled.
    stopped: CheckedMutex<Option<String>>,
    /// Its event handlers that panicked.
    pub(crate) panics: CheckedMutex<events::failure::Panics>,
    pub(crate) config: CheckedMutex<Option<api::data::Config>>,
    /// Refused calls already logged: (why, event kind or `u32::MAX`).
    refused: CheckedMutex<std::collections::HashSet<(crash::Refused, u32)>>,
    /// The time of its calls while the server measures.
    timing: timing::Timing,
    /// The plugin that runs this one inside itself, for a child plugin (`hosting.add_child`).
    pub(crate) parent: Option<Arc<Plugin>>,
    /// The `/plugins` section of a child plugin.
    pub(crate) group: Option<String>,
    /// It loads while the server runs (a child plugin in
    /// [`abi::hosting::child_state::LOADING`], a native one that is turned on): it may register.
    pub(crate) loading: AtomicBool,
    /// A child in its `enable` (`child_state::ENABLING`): still `loading`, but it may call the
    /// functions of other plugins.
    pub(crate) enabling: AtomicBool,
    /// What it asked for in such a `load` that only a server start gives.
    pub(crate) needs_start: OnceLock<String>,
    /// A removed plugin (a child, or one that was turned off): its id is refused and nothing
    /// calls it any more, `/plugins` no longer lists it.
    pub(crate) removed: AtomicBool,
    /// Its calls that may change what a session replay compares ([`PluginHost::interventions`]).
    pub(crate) writes: AtomicU64,
    /// What the host gate counts of its calls to other worlds.
    pub(crate) gate: api::route::Counts,
    /// It runs code on threads of its own, which may wait for a world while a handler of it
    /// waits for them: it hosts plugins, is hosted, or asked for a [`context::thread_ctx`].
    pub(crate) threads: AtomicBool,
    /// The calls its commands were refused.
    pub(crate) refusals: commands::Refusals,
    /// It holds an empty server awake (`lifecycle.keep_awake`), counted while it is enabled.
    pub(crate) keeps_awake: AtomicBool,
    /// The keys a child plugin made ([`quota::key`]).
    pub(crate) new_keys: AtomicU32,
    /// The newest minor version of `soulshale.events` it asked for (0 for none): what its
    /// handlers know ([`events::bus::Subscriber::knows`]).
    pub(crate) events_minor: AtomicU16,
    /// The newest minor version of `soulshale.entities` it asked for ([`api::flag_tags`]).
    pub(crate) entities_minor: AtomicU16,
}

impl std::fmt::Debug for Plugin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Plugin")
            .field("id", &self.manifest.id)
            .field("version", &self.manifest.version)
            .finish_non_exhaustive()
    }
}

impl Plugin {
    /// An enabled plugin that registered nothing yet; `ids`: its local index and its id.
    fn new(
        manifest: Manifest,
        (local, abi_id): (u32, abi::PluginId),
        data_dir: PathBuf,
        sha256: String,
        info: entry::Entry,
    ) -> Plugin {
        let tag = crash::Tag::new(&manifest.id, &sha256);
        Plugin {
            local,
            abi_id,
            data_dir,
            tag,
            sha256,
            info,
            serialized: info.serialized(&manifest).then(|| SerialLock::of(tag)),
            enabled: AtomicBool::new(true),
            disabling: AtomicBool::new(false),
            stopped: CheckedMutex::new("host.stopped", None),
            panics: CheckedMutex::new("host.panics", Vec::new()),
            config: CheckedMutex::new("host.config", None),
            refused: CheckedMutex::new("host.refused", std::collections::HashSet::new()),
            timing: timing::Timing::default(),
            parent: None,
            group: None,
            loading: AtomicBool::new(false),
            enabling: AtomicBool::new(false),
            needs_start: OnceLock::new(),
            removed: AtomicBool::new(false),
            threads: AtomicBool::new(false),
            writes: AtomicU64::new(0),
            gate: api::route::Counts::default(),
            refusals: commands::Refusals::default(),
            keeps_awake: AtomicBool::new(false),
            new_keys: AtomicU32::new(0),
            events_minor: AtomicU16::new(0),
            entities_minor: AtomicU16::new(0),
            manifest,
        }
    }

    /// The plugin's id.
    pub(crate) fn id(&self) -> &str {
        &self.manifest.id
    }

    /// Whether the plugin takes calls: it is enabled, and so is its hosting plugin.
    fn takes_calls(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
            && self
                .parent
                .as_ref()
                .is_none_or(|p| p.enabled.load(Ordering::SeqCst))
    }

    /// Calls into the plugin: records it for crash reports, holds its lock in serialized mode,
    /// refuses re-entrant calls and disables it when it panicked. `what` names the call in logs.
    pub(crate) fn call(&self, what: &str, f: impl FnOnce() -> Status) -> Status {
        if !self.takes_calls() {
            return status::DISABLED;
        }
        self.enter(what, None, true, (), |()| f())
    }

    /// [`Plugin::call`] without the lock of a serialized plugin (a listener it registered with
    /// [`abi::packet_listen::CONCURRENT`]). Holding no lock, the call adds no edge to the wait
    /// graph of the deadlock check; calls back into the plugin from it lock as usual.
    pub(crate) fn call_unlocked(&self, what: &str, f: impl FnOnce() -> Status) -> Status {
        if !self.takes_calls() {
            return status::DISABLED;
        }
        self.enter(what, None, false, (), |()| f())
    }

    /// [`Plugin::call`] of a chunk populator, without the lock of a serialized plugin: the thread
    /// that holds it may wait for the very chunk, and populators are thread-safe by contract. It
    /// may nest: that thread also runs chunk jobs itself while it waits.
    pub(crate) fn call_populator(&self, f: impl FnOnce() -> Status) -> Status {
        if !self.takes_calls() {
            return status::DISABLED;
        }
        let event = Some((u32::MAX, true));
        self.enter("a chunk populator", event, false, (), |()| f())
    }

    /// [`Plugin::call_in`] of an event handler of `kind`; it may nest into a call of the
    /// plugin running on this thread when subscribed with [`abi::subscribe_flag::NESTED`].
    pub(crate) fn call_event(
        &self,
        kind: u32,
        nested: bool,
        locked: bool,
        ctx: &mut context::CallCtx<'_, '_>,
        f: impl FnOnce(&mut context::CallCtx<'_, '_>) -> Status,
    ) -> Status {
        if !self.takes_calls() {
            return status::DISABLED;
        }
        self.enter("an event handler", Some((kind, nested)), locked, ctx, f)
    }

    /// [`Plugin::call`] of a pure query (the permission provider's check): it may nest into a
    /// call of the plugin running on this thread.
    pub(crate) fn call_query(&self, what: &str, f: impl FnOnce() -> Status) -> Status {
        if !self.takes_calls() {
            return status::DISABLED;
        }
        self.enter(what, Some((u32::MAX, true)), true, (), |()| f())
    }

    /// [`Plugin::call_in`] of one of its commands: it may nest into a call of the plugin
    /// running on this thread, which ran the command line itself (`commands.run`, Paper's
    /// synchronous `dispatchCommand`, e.g. `execute as @a run <its command>`).
    pub(crate) fn call_command(
        &self,
        ctx: &mut context::CallCtx<'_, '_>,
        f: impl FnOnce(&mut context::CallCtx<'_, '_>) -> Status,
    ) -> Status {
        if !self.takes_calls() {
            return status::DISABLED;
        }
        self.enter("a command", Some((u32::MAX, true)), true, ctx, f)
    }

    /// [`Plugin::call`] also for a disabled plugin (cleanup: `disable`, dropping user data).
    pub(crate) fn call_always(&self, what: &str, f: impl FnOnce() -> Status) -> Status {
        self.enter_always(what, None, (), |()| f())
    }

    /// [`Plugin::call_always`] of the plugin's `drop` for its user data, also nested into a call
    /// of the plugin on this thread that removed what held the data (a refused drop would leak).
    pub(crate) fn call_drop(&self, what: &str, f: impl FnOnce() -> Status) -> Status {
        self.enter_always(what, Some((u32::MAX, true)), (), |()| f())
    }

    /// Whether this thread runs a call into the plugin right now.
    pub(crate) fn runs_here(&self) -> bool {
        crash::inside(self.tag)
    }

    /// [`Plugin::call`] with the context `ctx` the call gets: while the call waits for the
    /// plugin's lock, the worlds of the context are lent to the threads that wait for them
    /// ([`context::Held`]), so a thread holding the lock and waiting for one of them goes on.
    pub(crate) fn call_in(
        &self,
        ctx: &mut context::CallCtx<'_, '_>,
        what: &str,
        f: impl FnOnce(&mut context::CallCtx<'_, '_>) -> Status,
    ) -> Status {
        if !self.takes_calls() {
            return status::DISABLED;
        }
        self.enter(what, None, true, ctx, f)
    }

    /// [`Plugin::call_in`] of a scheduled task. `background`: it may run long, which the console
    /// tells of when others wait for the plugin's lock meanwhile; `locked`: it takes that lock.
    pub(crate) fn call_task(
        &self,
        ctx: &mut context::CallCtx<'_, '_>,
        background: bool,
        locked: bool,
        f: impl FnOnce(&mut context::CallCtx<'_, '_>) -> Status,
    ) -> Status {
        if !self.takes_calls() {
            return status::DISABLED;
        }
        let serial = self.serialized.as_ref().filter(|_| background && locked);
        self.enter("a scheduled task", None, locked, ctx, |ctx| {
            let _marked = serial.map(SerialLock::mark_background);
            f(ctx)
        })
    }

    /// Drops a refused call, logged once per reason and event kind.
    fn refuse(&self, why: crash::Refused, what: &str, event: Option<(u32, bool)>) -> Status {
        let kind = event.map_or(u32::MAX, |(k, _)| k);
        let first = self
            .refused
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert((why, kind));
        if first {
            match why {
                crash::Refused::TooDeep => log::warn!(
                    "Plugin {} was called {} calls deep ({what}); the call is dropped \
                     (logged once)",
                    self.id(),
                    abi::limits::MAX_CALL_DEPTH
                ),
                crash::Refused::Reentered => log::warn!(
                    "Plugin {} was called again while in a call ({what}); the call is \
                     dropped (logged once)",
                    self.id()
                ),
                crash::Refused::InUse => log::warn!(
                    "Plugin {} could not be asked ({what}): its own call that runs waits for \
                     this one; an event is cancelled if it can be (logged once)",
                    self.id()
                ),
            }
        }
        status::WRONG_PHASE
    }

    /// Calls a function of a program the plugin runs commands for ([`programs`]), as
    /// [`Self::call_provider`]; `None` when it did not run.
    pub(crate) fn call_program<R>(&self, f: impl FnOnce() -> R) -> Option<R> {
        lockcheck::assert_free(self.id(), "a program's function");
        let _entered = crash::enter(self.tag, true).ok()?;
        (!self.removed.load(Ordering::SeqCst)).then(f)
    }

    /// Calls a provider of the plugin: attributed like any call, but without the plugin lock
    /// (providers are thread-safe by contract) and regardless of the enabled flag, unless the
    /// plugin was removed.
    pub(crate) fn call_provider(&self, f: impl FnOnce() -> Status) -> Status {
        lockcheck::assert_free(self.id(), "a provider");
        let _entered = crash::enter(self.tag, true);
        if self.removed.load(Ordering::SeqCst) {
            return status::DISABLED;
        }
        f()
    }
}

/// A service a plugin offers to others.
#[derive(Debug)]
pub(crate) struct Service {
    pub(crate) plugin: u32,
    pub(crate) name: String,
    pub(crate) version: u32,
    pub(crate) table: SendPtr,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum PermissionCheck {
    Plain(abi::slots::PermissionFn),
    Located(abi::slots::PermissionWithLocationFn),
}

/// The permission provider.
#[derive(Debug)]
pub(crate) struct PermissionProvider {
    pub(crate) plugin: u32,
    pub(crate) check: PermissionCheck,
    pub(crate) user: SendPtr,
}

/// State of one host, shared with the C functions through [`HOSTS`].
pub(crate) struct Inner {
    pub(crate) index: u16,
    pub(crate) dir: PathBuf,
    pub(crate) settings: Settings,
    /// Changes of registry entries (`modify_registry`); before `plugins`, so they are freed
    /// while their plugins are still there.
    pub(crate) registry_modifiers: registry::Modifiers,
    /// The children's join gates (`hosting.set_join_gate`), before `plugins` as well.
    pub(crate) join_gates: join_gates::JoinGates,
    pub(crate) plugins: CheckedRwLock<Vec<Arc<Plugin>>>,
    /// The first plugins of `plugins`, each since its first call ([`Self::with_plugin`]). After
    /// `plugins`, so both are dropped before the handlers' data.
    called: [OnceLock<Arc<Plugin>>; CALLED],
    phase: AtomicU8,
    /// Local index + 1 of the plugin being reloaded (its registrations replace the old ones).
    reloading: AtomicU32,
    /// Local index + 1 of the plugin a restart (`soulshale plugins reload`) loads again.
    restarting: AtomicU32,
    /// The running restart.
    restart: restart::Restart,
    pub(crate) events: events::Events,
    pub(crate) packets: packets::Packets,
    pub(crate) commands: commands::Commands,
    /// Click callbacks in texts.
    pub(crate) clicks: click::ClickCallbacks,
    pub(crate) permission: CheckedRwLock<Option<PermissionProvider>>,
    /// Registered permission nodes with who has them.
    pub(crate) permission_defaults: CheckedRwLock<HashMap<String, permissions::NodeDefault>>,
    /// The plugins' grants (`commands.grant`), answered before the provider.
    pub(crate) grants: permissions::Grants,
    /// The programs plugins run commands for (`commands.open_sender`).
    pub(crate) programs: programs::Programs,
    /// What the permission provider announced since the last tick.
    pub(crate) announced_permissions: permissions::Announced,
    /// The loaded packages with a data pack ([`PluginHost::data_packs`]).
    pub(crate) data_packs: CheckedMutex<Vec<(String, PathBuf)>>,
    /// World packs the start leaves for the first reload ([`PluginHost::deferred_packs`]).
    pub(crate) deferred_packs: CheckedMutex<Vec<String>>,
    /// Cookie requests (`client.request_cookie`) the clients have not answered yet.
    pub(crate) cookie_requests: CheckedMutex<Vec<(u128, String)>>,
    /// Services by registration order.
    pub(crate) services: CheckedRwLock<Vec<Service>>,
    /// Providers of the standard contracts (`soulshale.services`).
    pub(crate) contracts: services::Services,
    /// The plugins' own functions other plugins call (`soulshale.interop`).
    pub(crate) interop: interop::Interop,
    /// Plugins that plugins host (`set_hosted_plugins`), by the hosting plugin.
    pub(crate) hosted: CheckedRwLock<Vec<(u32, Vec<PluginEntry>)>>,
    /// Packages that did not load, by id (shown disabled, with the reason).
    failed: CheckedRwLock<Vec<(String, PluginEntry)>>,
    /// The plugins an operator turned off.
    pub(crate) off: off::Off,
    /// The packages found at the start, by id.
    packages: CheckedMutex<HashMap<String, loader::Package>>,
    /// The native plugins that are being turned on or off.
    switches: switch::Switches,
    /// What the managers of hosted and child plugins are asked to do.
    managed: manager::Managed,
    /// What the running server does while a plugin's `disable` keeps its thread.
    stuck_disable: OnceLock<Box<dyn StuckDisable>>,
    /// The plugins that asked for a service of another one (`find_service`): the calls into its
    /// table do not pass the host.
    service_users: CheckedMutex<Vec<switch::ServiceUser>>,
    /// The plugins the server must not run without (`plugins.required`).
    required: required::Required,
    /// Plugin message channels: (plugin, channel).
    pub(crate) channels: CheckedRwLock<Vec<(u32, String)>>,
    pub(crate) generator: CheckedMutex<Option<(u32, Shared<abi::slots::GeneratorSpec>)>>,
    /// Named generators (`register_generator`): name, plugin, provider.
    pub(crate) named_generators:
        CheckedMutex<Vec<(String, u32, Shared<abi::slots::GeneratorSpec>)>>,
    /// Density function types (`density_function`): `<plugin>:<name>`, plugin, spec.
    pub(crate) density_functions: CheckedMutex<Vec<density::DensityType>>,
    /// Chunks generated apart from their worlds (`soulshale.worldgen`, `area_*`).
    pub(crate) areas: areas::Areas,
    /// The searches for structures and biomes that run beside the worlds.
    pub(crate) searches: searches::Searches,
    /// Generators that failed while their worlds are loaded (#714).
    pub(crate) generator_failures: CheckedMutex<Vec<generator::GeneratorFailure>>,
    /// Chunk populators in registration order.
    pub(crate) populators: CheckedMutex<Vec<(u32, Shared<abi::slots::PopulatorSpec>)>>,
    /// The `player-data` slot's provider: plugin, spec.
    pub(crate) player_data: CheckedMutex<Option<(u32, Shared<abi::slots::PlayerDataSpec>)>>,
    pub(crate) tasks: scheduler::Tasks,
    pub(crate) server: OnceLock<Arc<dyn ServerHost>>,
    pub(crate) tick: AtomicU64,
    /// Events and packets plugins changed ([`PluginHost::interventions`]).
    pub(crate) event_changes: AtomicU64,
    /// Number of the next development copy of a library.
    dev_copies: AtomicU32,
}

impl std::fmt::Debug for Inner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginHost")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

/// All hosts of the process (normally one; tests may run several servers). A plugin id holds
/// the host's index in its upper 16 bits.
static HOSTS: CheckedRwLock<Vec<Weak<Inner>>> = CheckedRwLock::new("host.hosts", Vec::new());

/// Libraries loaded in this process: a library's statics are shared, so it can only serve one
/// host.
static LOADED: CheckedMutex<Vec<PathBuf>> = CheckedMutex::new("host.loaded", Vec::new());

/// Whether [`PluginHost::load_linked`] ran in this process.
static LINKED: AtomicBool = AtomicBool::new(false);

impl Inner {
    /// Whether this thread holds the lock of a serialized plugin.
    pub(crate) fn holds_lock_here(&self) -> bool {
        self.plugins
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|p| p.serialized.as_ref().is_some_and(SerialLock::held_here))
    }

    /// The host and plugin of a plugin id from a C call.
    pub(crate) fn resolve(id: abi::PluginId) -> Option<(Arc<Inner>, Arc<Plugin>)> {
        Self::resolve_stopped(id).filter(|(_, plugin)| !plugin.removed.load(Ordering::Acquire))
    }

    /// [`Self::resolve`] also of a removed plugin: the writes it queued before still apply.
    pub(crate) fn resolve_stopped(id: abi::PluginId) -> Option<(Arc<Inner>, Arc<Plugin>)> {
        let host = usize::try_from(id >> 16).ok()?;
        let inner = HOSTS
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(host)?
            .upgrade()?;
        let plugin = inner.plugin(id & 0xffff)?;
        Some((inner, plugin))
    }

    pub(crate) fn plugin(&self, local: u32) -> Option<Arc<Plugin>> {
        self.plugins
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(usize::try_from(local).ok()?)
            .cloned()
    }

    /// Runs `f` with a plugin, `None` for an unknown one. For calls as frequent as events: a
    /// plugin keeps its local index for good, so the first [`CALLED`] are found without the lock
    /// and without counting a reference. Not where [`PluginHost::reload`] may put a new build in
    /// a plugin's place.
    pub(crate) fn with_plugin<R>(&self, local: u32, f: impl FnOnce(&Plugin) -> R) -> Option<R> {
        let slot = self.called.get(usize::try_from(local).ok()?);
        let Some(slot) = slot.filter(|_| !self.settings.development) else {
            return self.plugin(local).map(|p| f(&p));
        };
        if slot.get().is_none() {
            let _ = slot.set(self.plugin(local)?);
        }
        slot.get().map(|p| f(p))
    }

    /// Whether `plugin` may register now: during `load`, or its own development reload.
    pub(crate) fn fires(&self, kind: u32) -> bool {
        // A batch record reaches `BLOCK_PHYSICS` handlers; it is no kind of its own.
        kind != abi::events::event::BLOCK_PHYSICS_BATCH
            && self
                .settings
                .fired_events
                .as_ref()
                .is_none_or(|kinds| kinds.contains(&kind))
    }

    pub(crate) fn may_register(&self, plugin: &Plugin) -> bool {
        self.phase.load(Ordering::Acquire) == LOADING
            || plugin.loading.load(Ordering::Acquire)
            || self.reloading.load(Ordering::Acquire) == plugin.local + 1
            || self.is_restarting(plugin)
    }

    /// Whether a restart loads `plugin` again right now.
    pub(crate) fn is_restarting(&self, plugin: &Plugin) -> bool {
        self.restarting.load(Ordering::Acquire) == plugin.local + 1
    }

    /// Whether the plugins are enabled (after `load`).
    pub(crate) fn is_running(&self) -> bool {
        self.phase.load(Ordering::Acquire) == RUNNING
    }

    /// Whether `plugin` is being reloaded right now.
    pub(crate) fn is_reloading(&self, plugin: &Plugin) -> bool {
        self.reloading.load(Ordering::Acquire) == plugin.local + 1
    }

    pub(crate) fn server(&self) -> Option<&Arc<dyn ServerHost>> {
        self.server.get()
    }
}

/// The plugin host of a server.
#[derive(Clone, Debug)]
pub struct PluginHost {
    inner: Arc<Inner>,
}

/// A [`PluginHost`] that does not keep it alive (for the server's network layer, which the
/// host's server keeps alive in turn).
#[derive(Clone, Debug)]
pub struct WeakPluginHost(Weak<Inner>);

impl WeakPluginHost {
    /// The host, unless it is gone.
    pub fn upgrade(&self) -> Option<PluginHost> {
        self.0.upgrade().map(|inner| PluginHost { inner })
    }
}

impl PluginHost {
    /// A handle that does not keep the host alive.
    pub fn downgrade(&self) -> WeakPluginHost {
        WeakPluginHost(Arc::downgrade(&self.inner))
    }

    /// A host without plugins.
    pub fn empty() -> PluginHost {
        Self::new(PathBuf::new(), Settings::default())
    }

    fn new(dir: PathBuf, settings: Settings) -> PluginHost {
        let mut hosts = HOSTS.write().unwrap_or_else(PoisonError::into_inner);
        let index = hosts
            .iter()
            .position(|w| w.strong_count() == 0)
            .unwrap_or(hosts.len());
        let http = settings.http_port.clone().map(|p| p.0);
        let packets = packets::Packets::new(settings.packet_protocol.clone().map(|p| p.0), http);
        let required = required::Required::new(&settings.required);
        let inner = Arc::new(Inner {
            index: u16::try_from(index).unwrap_or(u16::MAX),
            off: off::Off::new(&dir),
            dir,
            settings,
            registry_modifiers: registry::Modifiers::default(),
            join_gates: join_gates::JoinGates::default(),
            plugins: CheckedRwLock::new("host.plugins", Vec::new()),
            called: [const { OnceLock::new() }; CALLED],
            phase: AtomicU8::new(LOADING),
            reloading: AtomicU32::new(0),
            restarting: AtomicU32::new(0),
            restart: restart::Restart::default(),
            events: events::Events::default(),
            packets,
            commands: commands::Commands::default(),
            clicks: click::ClickCallbacks::default(),
            permission: CheckedRwLock::new("host.permission", None),
            permission_defaults: CheckedRwLock::new("host.permission_defaults", HashMap::new()),
            grants: permissions::Grants::default(),
            programs: programs::Programs::default(),
            announced_permissions: permissions::Announced::default(),
            cookie_requests: CheckedMutex::new("host.cookie_requests", Vec::new()),
            data_packs: CheckedMutex::new("host.data_packs", Vec::new()),
            deferred_packs: CheckedMutex::new("host.deferred_packs", Vec::new()),
            services: CheckedRwLock::new("host.services", Vec::new()),
            contracts: services::Services::new(),
            interop: interop::Interop::default(),
            hosted: CheckedRwLock::new("host.hosted", Vec::new()),
            failed: CheckedRwLock::new("host.failed", Vec::new()),
            packages: CheckedMutex::new("host.packages", HashMap::new()),
            switches: switch::Switches::default(),
            managed: manager::Managed::default(),
            stuck_disable: OnceLock::new(),
            service_users: CheckedMutex::new("host.service_users", Vec::new()),
            required,
            channels: CheckedRwLock::new("host.channels", Vec::new()),
            generator: CheckedMutex::new("host.generator", None),
            named_generators: CheckedMutex::new("host.named_generators", Vec::new()),
            density_functions: CheckedMutex::new("host.density_functions", Vec::new()),
            areas: areas::Areas::default(),
            searches: searches::Searches::default(),
            generator_failures: CheckedMutex::new("host.generator_failures", Vec::new()),
            populators: CheckedMutex::new("host.populators", Vec::new()),
            player_data: CheckedMutex::new("host.player_data", None),
            tasks: scheduler::Tasks::default(),
            server: OnceLock::new(),
            tick: AtomicU64::new(0),
            event_changes: AtomicU64::new(0),
            dev_copies: AtomicU32::new(0),
        });
        if index == hosts.len() {
            hosts.push(Arc::downgrade(&inner));
        } else if let Some(slot) = hosts.get_mut(index) {
            *slot = Arc::downgrade(&inner);
        }
        PluginHost { inner }
    }

    /// Discovers, validates and loads the plugins in `dir` (normally `plugins/`), in
    /// dependency order, and calls their `load`. Failures are logged; the plugin is skipped and
    /// listed as disabled. Never refuses the start: a plugin that crashed the server at the
    /// last run loads again, except in a crash loop ([`crash::review`]).
    pub fn load(dir: &Path, settings: Settings) -> PluginHost {
        let enabled = settings.enabled;
        let host = Self::new(dir.to_owned(), settings);
        if !enabled {
            return host;
        }
        if let Err(e) = soulshale_platform::fs::create_dir_all(dir) {
            log::error!("Cannot create {}: {e}", dir.display());
            return host;
        }
        let packages = loader::order(loader::discover(dir));
        host.read_off(&packages);
        if packages.is_empty() {
            return host;
        }
        if !soulshale_platform::dylib::DYNAMIC {
            log::warn!(
                "{} plugins in {} are not loaded: native plugins are not available on this \
                 platform",
                packages.len(),
                dir.display()
            );
            return host;
        }
        crash::install(dir);
        let installed: Vec<(&str, &str)> = packages
            .iter()
            .map(|p| (p.manifest.id.as_str(), p.sha256.as_str()))
            .collect();
        let now = soulshale_platform::time::wall()
            .duration_since(soulshale_platform::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let crashed = crash::review(dir, &installed, now, host.inner.settings.skip_crashed);
        let file = dir.join(crash::CRASH_FILE);
        let pins = pins::parse(&host.inner.settings.pins);
        for package in packages {
            let id = package.manifest.id.clone();
            if host.inner.settings.skip.contains(&id) {
                continue;
            }
            host.keep_package(&package);
            if host.inner.off.contains(&off::key(None, &id)) {
                host.failed(&package, switch::TURNED_OFF);
                continue;
            }
            match crashed.iter().find(|c| match c {
                crash::Crashed::Retry { id: i, .. } | crash::Crashed::Skip { id: i, .. } => {
                    *i == id
                }
            }) {
                Some(crash::Crashed::Skip {
                    persistent: true, ..
                }) => {
                    log::error!(
                        "Skipping plugin {id}: it crashed the server at the last run \
                         (plugins.skip-crashed = true). It is skipped until its library changes \
                         or {} is deleted. {WITHOUT}",
                        file.display()
                    );
                    host.failed(&package, "crashed the server");
                    continue;
                }
                Some(crash::Crashed::Skip { .. }) => {
                    log::error!(
                        "Skipping plugin {id} for this start: it crashed the server at the last \
                         two runs in a row. The server runs without it now; it loads again at \
                         the next start or when its library changes. Update or remove it if it \
                         keeps crashing. {WITHOUT}"
                    );
                    host.failed(&package, "crashed the server");
                    continue;
                }
                Some(crash::Crashed::Retry { .. }) => log::warn!(
                    "Plugin {id} crashed the server at the last run; loading it again. If it \
                     crashes again within {} minutes, the next start goes without it once",
                    crash::LOOP_WINDOW_SECS / 60
                ),
                None => {}
            }
            if let Some(refused) = pins::refusal(&pins, &id, &package.sha256) {
                log::error!("Skipping plugin {id}: {refused}");
                host.failed(&package, &refused);
                continue;
            }
            if let Err(e) = host.load_package(&package) {
                log::error!("Skipping plugin {id}: {e}");
                host.failed(&package, &e);
            } else if loader::has_data_pack(&package.path)
                && let Ok(mut packs) = host.inner.data_packs.lock()
            {
                packs.push((id, package.path.clone()));
            }
        }
        host
    }

    /// The loaded packages that are data packs too (`pack.mcmeta` at their root): plugin id
    /// and package (directory or `.soul` file). The server enables them as `plugin/<id>`.
    pub fn data_packs(&self) -> Vec<(String, PathBuf)> {
        self.inner.data_packs.lock().map_or_default(|p| p.clone())
    }

    /// The names in the world's `datapacks` folder the start does not look for
    /// (`data.defer_data_pack`).
    pub fn deferred_packs(&self) -> Vec<String> {
        self.inner
            .deferred_packs
            .lock()
            .map_or_default(|p| p.clone())
    }

    /// Lists a package that did not load as disabled, unless it is listed already (its `load`
    /// failed).
    fn failed(&self, package: &loader::Package, reason: &str) {
        let manifest = &package.manifest;
        let mut plugins = self
            .inner
            .plugins
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        plugins.retain(|p| p.id() == manifest.id && !p.removed.load(Ordering::Acquire));
        if plugins.is_empty() {
            self.inner.list_off(manifest, None, reason);
        }
    }

    /// Loads one package and calls its `load`; the plugin's registrations are kept.
    fn load_package(&self, package: &loader::Package) -> Result<(), String> {
        let manifest = &package.manifest;
        for dependency in &manifest.depends {
            if !self.is_loaded(dependency) {
                return Err(format!("its dependency {dependency} did not load"));
            }
        }
        let library = canonical(&package.library);
        {
            let mut loaded = LOADED.lock().unwrap_or_else(PoisonError::into_inner);
            if loaded.contains(&library) {
                return Err(format!(
                    "{} is already loaded by another server in this process",
                    library.display()
                ));
            }
            loaded.push(library.clone());
        }
        self.start_package(package, |data_version| {
            entry::open(&library, manifest, data_version)
        })
        .map(drop)
    }

    /// Loads a plugin that is linked into this program instead of a library of its own, by its
    /// entry function and the text of its `plugin.toml` (tests of the server's side with a
    /// plugin written with the SDK). Once per process: the SDK's statics keep the first host
    /// and plugin id, so another plugin would register with those.
    #[doc(hidden)]
    pub fn load_linked(&self, manifest: &str, entry: abi::EntryFn) -> Result<(), String> {
        if LINKED.swap(true, Ordering::AcqRel) {
            return Err("this process loaded a linked plugin before: \
                        a test with one needs a process of its own"
                .to_owned());
        }
        let package = loader::Package {
            path: self.inner.dir.clone(),
            manifest: loader::Manifest::parse(manifest)?,
            library: PathBuf::new(),
            sha256: String::new(),
        };
        self.start_package(&package, |data_version| {
            entry::check(entry, &package.manifest, data_version)
        })
        .map(drop)
    }

    /// Loads a plugin without code beside the one of [`Self::load_linked`], which hears of it.
    #[doc(hidden)]
    pub fn load_empty(&self, manifest: &str) -> Result<(), String> {
        let package = loader::Package {
            path: self.inner.dir.clone(),
            manifest: loader::Manifest::parse(manifest)?,
            library: PathBuf::new(),
            sha256: String::new(),
        };
        self.start_package(&package, |_| Ok(entry::Entry::child(0)))
            .map(drop)
    }

    /// The rest of [`Self::load_package`] once `open` gave the plugin's entry.
    fn start_package(
        &self,
        package: &loader::Package,
        open: impl FnOnce(i32) -> Result<entry::Entry, String>,
    ) -> Result<Arc<Plugin>, String> {
        let manifest = &package.manifest;
        log::info!(
            "Loading plugin {} {}",
            crate::console::name(&manifest.id),
            manifest.version
        );
        log::debug!("Plugin {} has the SHA-256 {}", manifest.id, package.sha256);
        if !manifest.uses.is_empty() {
            log::info!(
                "Plugin {} declares that it uses: {}",
                manifest.id,
                manifest.uses.join(", ")
            );
        }
        let info = open(self.inner.settings.data_version)?;
        let local = {
            let mut plugins = self
                .inner
                .plugins
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            let local = u32::try_from(plugins.len()).map_err(|_| "too many plugins")?;
            if self.inner.is_hosted_id(&manifest.id) {
                return Err(format!("a hosted plugin has the id {}", manifest.id));
            }
            let data_dir = self.inner.dir.join(&manifest.id);
            soulshale_platform::fs::create_dir_all(&data_dir)
                .map_err(|e| format!("{}: {e}", data_dir.display()))?;
            // Turned on while the server runs: nothing calls it before its `enable`.
            let late = self.inner.is_running();
            let abi_id = (u32::from(self.inner.index) << 16) | local;
            let sha256 = package.sha256.clone();
            plugins.push(Arc::new(Plugin {
                enabled: AtomicBool::new(!late),
                disabling: AtomicBool::new(false),
                loading: AtomicBool::new(late),
                ..Plugin::new(manifest.clone(), (local, abi_id), data_dir, sha256, info)
            }));
            local
        };
        let plugin = self.inner.plugin(local).ok_or("plugin vanished")?;
        self.inner.translations_of_package(local, &package.path);
        let result = plugin.call_always("load", || {
            // SAFETY: the host table is static; `load` is the validated entry of the plugin.
            unsafe { plugin.info.load(plugin.abi_id) }
        });
        if result != status::OK && plugin.needs_start.get().is_none() {
            let why = format!("its load failed (status {result})");
            plugin.stop(why.clone());
            self.inner.forget(local);
            return Err(why);
        }
        Ok(plugin)
    }

    /// Connects the host to the running server. Until then server functions fail with
    /// `WRONG_PHASE`.
    pub fn set_server(&self, server: Arc<dyn ServerHost>) {
        let _ = self.inner.server.set(server);
    }

    /// Ends the registration phase and enables every plugin in load order.
    pub fn enable_all(&self, worlds: &mut dyn GlobalWorlds) {
        self.inner.phase.store(RUNNING, Ordering::Release);
        let plugins = self
            .inner
            .plugins
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if !plugins.is_empty() {
            worlds.lend();
        }
        // Child plugins: their hosting plugin runs their lifecycle.
        for plugin in plugins.into_iter().filter(|p| p.parent.is_none()) {
            let result = self.inner.call_enable(&plugin, worlds);
            if result != status::OK && result != status::DISABLED {
                log::error!(
                    "Enabling plugin {} failed (status {result}); it is disabled",
                    plugin.id()
                );
                plugin.stop(format!("its enable failed (status {result})"));
                self.inner.forget(plugin.local);
            }
        }
    }

    /// Development reload (`plugins.development`): loads the current build of a plugin under a
    /// fresh file name next to the old one, moves its state with `save_state`/`restore_state`
    /// and drops everything the old build registered, as when it is turned off, before the new one
    /// loads. The old library stays mapped (a deliberate leak). Generators, populators and the
    /// player data store are fixed at startup: a new one needs a restart.
    pub fn reload(&self, id: &str, worlds: &mut dyn GlobalWorlds) -> Result<(), String> {
        if !self.inner.settings.development {
            return Err(
                "reloading needs plugins.development = true; restart the server instead".into(),
            );
        }
        let old = self
            .inner
            .native(id)
            .ok_or_else(|| format!("no plugin {id}"))?;
        let package = loader::discover(&self.inner.dir)
            .into_iter()
            .find(|p| p.manifest.id == id)
            .ok_or_else(|| format!("the package of {id} is gone"))?;
        if let Some(refused) =
            pins::refusal(&pins::parse(&self.inner.settings.pins), id, &package.sha256)
        {
            return Err(refused);
        }
        let bytes = soulshale_platform::fs::read(&package.library)
            .map_err(|e| format!("{}: {e}", package.library.display()))?;
        if loader::sha256_bytes(&bytes) != package.sha256 {
            return Err(format!(
                "{} changed while reloading",
                package.library.display()
            ));
        }
        let copies = loader::private_dir(&self.inner.dir, ".dev")?;
        let n = self.inner.dev_copies.fetch_add(1, Ordering::Relaxed);
        let copy = copies.join(format!(
            "{id}-{}-{n}-{}",
            soulshale_platform::process::id(),
            loader::library_file(&package.manifest.library)
        ));
        soulshale_platform::fs::write(&copy, &bytes)
            .map_err(|e| format!("{}: {e}", copy.display()))?;
        let info = entry::open(&copy, &package.manifest, self.inner.settings.data_version)?;
        self.keep_package(&package);
        self.replace(&old, &package, info, worlds)
    }

    /// Enables a plugin loaded with [`Self::load_linked`] on a running server, as the end of
    /// [`Self::turn_on`] does.
    #[doc(hidden)]
    pub fn enable_linked(&self, id: &str, worlds: &mut dyn GlobalWorlds) -> Switched {
        let Some(plugin) = self.inner.native(id) else {
            return Switched::Failed("no such plugin".to_owned());
        };
        let package = loader::Package {
            path: self.inner.dir.clone(),
            manifest: plugin.manifest.clone(),
            library: PathBuf::new(),
            sha256: String::new(),
        };
        self.finish_start(Ok(plugin), &package, worlds)
    }

    /// [`Self::reload`] of a plugin that is linked into this program ([`Self::load_linked`]):
    /// `entry` is its new build's.
    #[doc(hidden)]
    pub fn reload_linked(
        &self,
        id: &str,
        entry: abi::EntryFn,
        worlds: &mut dyn GlobalWorlds,
    ) -> Result<(), String> {
        let old = self.inner.native(id).ok_or("no such plugin")?;
        let package = loader::Package {
            path: self.inner.dir.clone(),
            manifest: old.manifest.clone(),
            library: PathBuf::new(),
            sha256: String::new(),
        };
        let info = entry::check(entry, &package.manifest, self.inner.settings.data_version)?;
        self.replace(&old, &package, info, worlds)
    }

    /// Stops the build `old`, drops everything it registered and starts the one of `info` in its
    /// place. Its calls reach the `worlds`, which are lent while one waits for the plugin's lock:
    /// a handler on another thread may wait for a world with it.
    fn replace(
        &self,
        old: &Plugin,
        package: &loader::Package,
        info: entry::Entry,
        worlds: &mut dyn GlobalWorlds,
    ) -> Result<(), String> {
        let id = old.id();
        worlds.lend();
        let mut state = Vec::new();
        if let Some(save) = old.info.save_state {
            worlds.hold(&mut || {
                sink::with_byte_sink(
                    |bytes| state.extend_from_slice(bytes),
                    |sink| {
                        // SAFETY: validated entry; the sink lives for the call.
                        old.call("save_state", || unsafe { save(sink) })
                    },
                );
            });
        }
        self.inner.withhold_names(old);
        if old.enabled.load(Ordering::Acquire) {
            self.inner.begin_disable(old);
            old.call_disable(worlds);
        }
        old.enabled.store(false, Ordering::Release);
        // While the old build is still in its place, disabled: nothing calls what goes.
        worlds.hold(&mut || {
            self.inner.drop_registered(old.local);
            self.inner.registry_modifiers.remove_plugin(old.local);
        });

        let new = Arc::new(Plugin::new(
            package.manifest.clone(),
            (old.local, old.abi_id),
            old.data_dir.clone(),
            package.sha256.clone(),
            info,
        ));
        if let Some(slot) = self
            .inner
            .plugins
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(usize::try_from(old.local).unwrap_or(usize::MAX))
        {
            *slot = Arc::clone(&new);
        }
        self.inner.commands.begin_reload(old.local);
        self.inner.reloading.store(old.local + 1, Ordering::Release);
        self.inner.translations_of_package(new.local, &package.path);
        let mut loaded = status::NOT_FOUND;
        worlds.hold(&mut || {
            // SAFETY: the host table is static; `load` is the validated entry of the new build.
            loaded = new.call("load", || unsafe { new.info.load(new.abi_id) });
        });
        self.inner.reloading.store(0, Ordering::Release);
        self.inner.commands.end_reload();
        if loaded != status::OK {
            new.stop(format!("its load failed (status {loaded})"));
            self.inner.forget(new.local);
            return Err(format!(
                "the new build's load failed (status {loaded}); {id} is disabled"
            ));
        }
        if let Some(restore) = new.info.restore_state {
            worlds.hold(&mut || {
                // SAFETY: validated entry; the bytes live for the call.
                new.call("restore_state", || unsafe {
                    restore(abi::Bytes::new(&state))
                });
            });
        }
        self.inner.programs.admit(&new);
        let enabled = new.run_enable(worlds);
        if enabled != status::OK {
            new.stop(format!("its enable failed (status {enabled})"));
            self.inner.forget(new.local);
            return Err(format!(
                "the new build's enable failed (status {enabled}); {id} is disabled"
            ));
        }
        self.inner.release_names(&new.key());
        worlds.hold(&mut || self.inner.tell_apis(new.local, true));
        log::info!(
            "Reloaded plugin {id} {} (SHA-256 {})",
            new.manifest.version,
            new.sha256
        );
        Ok(())
    }

    /// Whether any plugin listens to an event kind ([`abi::events::event`]); hook points check
    /// this before they build an event.
    #[inline]
    pub fn wants(&self, kind: u32) -> bool {
        self.inner.events.wants(kind) || kind == packets::translations::LOCALE_EVENT
    }

    /// The built-in event kinds with a handler ([`Self::wants`]).
    pub fn wanted_kinds(&self) -> impl Iterator<Item = u32> + '_ {
        self.inner.events.wanted()
    }

    /// Whether any plugin listens to any event: its handlers may read the players of the other
    /// worlds as those ended their last tick.
    pub fn listens(&self) -> bool {
        self.inner.events.any()
    }

    /// Runs the tasks due on the global owner (call once per tick, after the packets of the
    /// time between ticks and before the time advances, as Paper's scheduler runs).
    pub fn run_global_tasks(&self, tick: u64, worlds: &mut dyn GlobalWorlds) {
        self.inner.tick.store(tick, Ordering::Release);
        self.inner.expire_later_calls();
        self.inner.tell_handler_changes(worlds);
        self.inner.tasks.run_global(&self.inner, tick, worlds);
    }

    /// [`Self::run_global_tasks`] in a tick of a paused server, where the game's `tick` stands:
    /// the delays of the global and exclusive tasks go on, as in Paper's scheduler. Tasks of
    /// worlds and entities wait for their world's next tick.
    pub fn run_paused_tasks(&self, tick: u64, worlds: &mut dyn GlobalWorlds) {
        self.inner.tasks.count_paused_tick();
        self.run_global_tasks(tick, worlds);
    }

    /// How many tasks due at once the calling thread has put on world queues so far: a value
    /// that changed while a player's packet was handled means a plugin deferred a change to
    /// the end of the packets, so the player's next packets wait for it (as on Paper, where
    /// the change was made at once).
    pub fn same_tick_world_tasks(&self) -> u64 {
        scheduler::same_tick_world_tasks()
    }

    /// Runs the tasks due on a world (call once per world tick, with the world borrowed).
    pub fn run_world_tasks(&self, world: &mut dyn crate::api::World, tick: u64) {
        self.inner.tasks.run_world(&self.inner, world, tick);
    }

    /// Whether tasks wait for world `world`, due or not.
    pub fn has_world_tasks(&self, world: u32) -> bool {
        self.inner.tasks.waits_for_world(world)
    }

    /// Runs the callbacks of the chunk requests that ended in `world`.
    pub fn chunk_requests_done(
        &self,
        world: &mut dyn crate::api::World,
        done: &[ChunkRequestDone],
    ) {
        self.inner
            .tasks
            .chunk_requests_done(&self.inner, world, done);
    }

    /// Lets go of world `world`, which goes: the waiting tasks of entities follow theirs, the
    /// open chunk requests end without their chunks and their callbacks run in the next global
    /// phase. Call it while the world's queue is closed ([`Self::close_world_queue`]), so that
    /// none comes after it.
    pub fn release_world(&self, world: u32) {
        self.inner.tasks.release_world(&self.inner, world);
    }

    /// Runs `job` on a plugin thread (it runs plugin code that may wait); dropped when the
    /// server is not connected or stops.
    pub fn run_in_background(&self, job: Box<dyn FnOnce() + Send>) {
        if let Some(server) = self.inner.server() {
            server.spawn_background(job);
        }
    }

    /// Ends the grants and the open cookie requests of a player who left.
    pub fn drop_player_grants(&self, player: u128) {
        self.inner.grants.drop_player(player);
        if let Ok(mut open) = self.inner.cookie_requests.lock() {
            open.retain(|(p, _)| *p != player);
        }
    }
}

/// The warning when a start goes without a crashed plugin.
const WITHOUT: &str = "WARNING: what it provides is off while players can join: with the \
                       Open Bukkit Layer every Paper/Spigot plugin, including protection, permission \
                       and login plugins. Stop the server if it must not run without them";

fn canonical(path: &Path) -> PathBuf {
    soulshale_platform::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

#[cfg(test)]
mod chunk_wait_tests;
#[cfg(test)]
mod permissions_tests;
#[cfg(test)]
mod refusal_tests;
#[cfg(test)]
mod tests;
