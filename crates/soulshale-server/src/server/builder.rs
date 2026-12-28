//! The server builder: its options and the start of a server.

#[allow(clippy::wildcard_imports, reason = "moved out of the parent module")]
use super::*;
use crate::world_setup::GeneratorSlot;
use soulshale_datapack::LoadedPacks;

mod level_setup;
mod setup;
mod worlds;
pub(super) use setup::command_tree;
use setup::{MemoryHooks, load_config, log_slot, start_compute};
use worlds::{FactoryParts, attach_worlds, create_worlds};

/// Configures and starts a server. Slots are filled here before startup; whatever is not
/// filled gets the built-in implementation.
#[derive(Debug)]
pub struct ServerBuilder {
    dir: PathBuf,
    scheduler: Slot<dyn Scheduler>,
    entity_tracker: Slot<dyn EntityTrackerProvider>,
    chunk_storage: Slot<dyn ChunkStoreProvider>,
    chunk_generator: Slot<dyn ChunkGeneratorProvider>,
    light_engine: Slot<dyn LightEngineProvider>,
    player_data: Slot<dyn PlayerDataStoreProvider>,
    vanilla_pack: VanillaPack,
    network: bool,
    version: String,
    /// The parity harness drives the server (`test-support`).
    pub(super) harness: bool,
    /// The seed streams the parity harness shares with every level (`test-support`).
    pub(super) parity_seeds: Option<Arc<std::sync::Mutex<soulshale_game::seeds::ParitySeeds>>>,
    /// Wraps whatever fills the `chunk-generator` slot (`test-support`).
    pub(super) wrap_generator: Option<GeneratorWrap>,
    memory_release: Option<fn()>,
    thread_memory_release: Option<fn()>,
    allocator_memory: Option<fn() -> crate::budget::AllocatorMemory>,
    worker_heap: Option<fn()>,
    /// [`ServerBuilder::sleep`].
    sleep: bool,
    /// Overrides `plugins.enabled` ([`ServerBuilder::plugins`]).
    plugins: Option<bool>,
    /// [`ServerBuilder::inherit`].
    inherited: Option<soulshale_net::Inherited>,
    /// [`ServerBuilder::adopt`].
    handed: Option<soulshale_net::handover::Package>,
    /// [`ServerBuilder::host`].
    host: crate::Host,
    /// [`ServerBuilder::events`].
    events: crate::events::Events,
    /// [`ServerBuilder::configure`].
    configure: Option<fn(&mut Config)>,
    /// [`ServerBuilder::safe_mode`] and [`ServerBuilder::bonus_chest`].
    world_flags: crate::net::WorldFlags,
    /// A plugin linked into the test, loaded with the others: what only counts at the start
    /// (generators) needs it.
    #[cfg(test)]
    pub(super) linked: Option<(&'static str, soulshale_abi::EntryFn)>,
}

/// A wrapper around the provider that fills the `chunk-generator` slot.
pub(super) struct GeneratorWrap(pub(super) Box<dyn FnOnce(GeneratorBox) -> GeneratorBox + Send>);

type GeneratorBox = Box<dyn ChunkGeneratorProvider>;

impl std::fmt::Debug for GeneratorWrap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GeneratorWrap")
    }
}

impl ServerBuilder {
    /// A server running in `dir` (config files and worlds).
    pub fn new(dir: impl Into<PathBuf>) -> ServerBuilder {
        ServerBuilder {
            dir: dir.into(),
            scheduler: Slot::new("scheduler"),
            entity_tracker: Slot::new("entity-tracker"),
            chunk_storage: Slot::new("chunk-storage"),
            chunk_generator: Slot::new("chunk-generator"),
            light_engine: Slot::new("light-engine"),
            player_data: Slot::new("player-data"),
            vanilla_pack: VanillaPack::default(),
            network: true,
            harness: false,
            parity_seeds: None,
            wrap_generator: None,
            memory_release: None,
            thread_memory_release: None,
            allocator_memory: None,
            worker_heap: None,
            sleep: false,
            plugins: None,
            inherited: None,
            handed: None,
            host: crate::Host::default(),
            events: crate::events::Events::default(),
            configure: None,
            world_flags: crate::net::WorldFlags::default(),
            #[cfg(test)]
            linked: None,
            version: format!(
                "Soulshale {} (Minecraft {})",
                env!("CARGO_PKG_VERSION"),
                soulshale_data::version::VERSION_ID
            ),
        }
    }

    /// The allocator's way to return freed memory to the system (`malloc_trim`, `mi_collect`):
    /// the server calls it after bursts of work ([`crate::budget::Budget::release_memory`]).
    pub fn memory_release(&mut self, release: fn()) -> &mut Self {
        self.memory_release = Some(release);
        self
    }

    /// The allocator's way to return what the calling thread keeps, for allocators whose
    /// [`ServerBuilder::memory_release`] reaches only the calling thread (`mi_collect`): each
    /// long-lived thread then runs it at its next idle point after every memory release.
    pub fn thread_memory_release(&mut self, release: fn()) -> &mut Self {
        self.thread_memory_release = Some(release);
        self
    }

    /// The allocator hooks given to the builder.
    fn memory_hooks(&self) -> MemoryHooks {
        MemoryHooks {
            release: self.memory_release,
            thread_release: self.thread_memory_release,
            allocator: self.allocator_memory,
            worker_heap: self.worker_heap,
        }
    }

    /// The allocator's way to give the calling thread a heap of its own that no other thread
    /// allocates from (jemalloc: an arena of its own). Compute workers at the idle scheduling
    /// class run it when they start: a worker preempted while it holds its heap's lock then
    /// never holds up a tick thread's allocations ([`crate::budget::Budget::worker_started`]).
    pub fn worker_heap(&mut self, heap: fn()) -> &mut Self {
        self.worker_heap = Some(heap);
        self
    }

    /// The allocator's way to tell what it holds: its pages in use and the freed memory it
    /// keeps for reuse (`soulshale memory`).
    pub fn allocator_memory(
        &mut self,
        memory: fn() -> crate::budget::AllocatorMemory,
    ) -> &mut Self {
        self.allocator_memory = Some(memory);
        self
    }

    /// Lets the server sleep (`performance.sleep`): [`Server::run_or_sleep`] then ends with
    /// [`Ended::Sleep`] once the paused empty server is due, and the caller keeps the listener
    /// until a player logs in. The server binary sets it.
    pub fn sleep(&mut self, on: bool) -> &mut Self {
        self.sleep = on;
        self
    }

    /// Overrides `plugins.enabled` of the configuration (off: the static build that cannot
    /// load plugins).
    pub fn plugins(&mut self, on: bool) -> &mut Self {
        self.plugins = Some(on);
        self
    }

    /// The listening socket (and the connection that woke the server) of a server that slept
    /// in this process, taken over instead of binding.
    pub fn inherit(&mut self, inherited: soulshale_net::Inherited) -> &mut Self {
        self.inherited = Some(inherited);
        self
    }

    /// The version shown in the startup log (default: `Soulshale <version> (Minecraft <id>)`);
    /// the server binary adds its commit.
    pub fn version(&mut self, version: impl Into<String>) -> &mut Self {
        self.version = version.into();
        self
    }

    /// Loads the world with the Vanilla data pack only (`--safeMode`): the way to start a world
    /// whose data packs have registry loading errors, which otherwise stop the start.
    pub fn safe_mode(&mut self, on: bool) -> &mut Self {
        self.world_flags.safe_mode = on;
        self
    }

    /// Places a bonus chest near the spawn if the start creates the world (`--bonusChest`).
    pub fn bonus_chest(&mut self, on: bool) -> &mut Self {
        self.world_flags.bonus_chest = on;
        self
    }

    /// What the program around the server lets it do with the process (default: embedded, see
    /// [`crate::Host`]); the server binary passes [`crate::Host::this_program`].
    pub fn host(&mut self, host: crate::Host) -> &mut Self {
        self.host = host;
        self
    }

    /// Sends the server's status events to `sink` ([`crate::ServerEvent`]): the start's
    /// progress, ready, the tunnel, the players, saves, the stop. For embedders with a user
    /// interface of their own (the web shell's page); without it no event is built.
    pub fn events(&mut self, sink: crate::EventSink) -> &mut Self {
        self.events = crate::events::Events::new(sink);
        self
    }

    /// The embedder's changes to the configuration, applied after the files are read and the
    /// defaults adapted to the hardware, at the start and on every reload: defaults of its
    /// target through [`Config::adapt_default`] (keys the operator set stay), values it fixes
    /// by assignment.
    pub fn configure(&mut self, configure: fn(&mut Config)) -> &mut Self {
        self.configure = Some(configure);
        self
    }

    /// Where the Vanilla data pack comes from (default: downloaded once into `cache/`).
    pub fn vanilla_pack(&mut self, pack: VanillaPack) -> &mut Self {
        self.vanilla_pack = pack;
        self
    }

    /// The listening socket and players a previous server process handed over
    /// ([`soulshale_net::handover::Package::inherited`]).
    pub fn adopt(&mut self, package: soulshale_net::handover::Package) -> &mut Self {
        self.handed = Some(package);
        self
    }

    /// Whether the network listens (default `true`). Without it the server only takes
    /// virtual connections ([`Server::open_virtual`]); for tests.
    pub fn network(&mut self, on: bool) -> &mut Self {
        self.network = on;
        self
    }

    /// Fills the `scheduler` slot with an embedded implementation.
    pub fn scheduler(&mut self, scheduler: Box<dyn Scheduler>) -> Result<&mut Self, SlotError> {
        self.scheduler.fill(scheduler, Origin::Embedded)?;
        Ok(self)
    }

    /// Fills the `entity-tracker` slot with an embedded implementation.
    pub fn entity_tracker(
        &mut self,
        provider: Box<dyn EntityTrackerProvider>,
    ) -> Result<&mut Self, SlotError> {
        self.entity_tracker.fill(provider, Origin::Embedded)?;
        Ok(self)
    }

    /// Fills the `chunk-storage` slot with an embedded implementation.
    pub fn chunk_storage(
        &mut self,
        provider: Box<dyn ChunkStoreProvider>,
    ) -> Result<&mut Self, SlotError> {
        self.chunk_storage.fill(provider, Origin::Embedded)?;
        Ok(self)
    }

    /// Fills the `chunk-generator` slot with an embedded implementation.
    pub fn chunk_generator(
        &mut self,
        provider: Box<dyn ChunkGeneratorProvider>,
    ) -> Result<&mut Self, SlotError> {
        self.chunk_generator.fill(provider, Origin::Embedded)?;
        Ok(self)
    }

    /// Fills the `light-engine` slot with an embedded implementation.
    pub fn light_engine(
        &mut self,
        provider: Box<dyn LightEngineProvider>,
    ) -> Result<&mut Self, SlotError> {
        self.light_engine.fill(provider, Origin::Embedded)?;
        Ok(self)
    }

    /// Fills the `player-data` slot with an embedded implementation.
    pub fn player_data(
        &mut self,
        provider: Box<dyn PlayerDataStoreProvider>,
    ) -> Result<&mut Self, SlotError> {
        self.player_data.fill(provider, Origin::Embedded)?;
        Ok(self)
    }

    /// Loads the configuration, starts the threads and creates the worlds.
    pub fn start(self) -> Result<Server, StartError> {
        setup::install_hook();
        let memory = self.memory_hooks();
        let events = self.events;
        let mut phases = crate::startup::StartupPhases::new(events.clone());
        crate::startup::log_starting(&self.version);
        let dir = self.dir;
        fs::create_dir_all(&dir).map_err(|e| StartError::io(&dir, &e))?;
        let (config, budget, hardware) =
            load_config(&dir, self.plugins, self.network, self.configure)?;
        setup::raise_limit(&config);
        phases.lap("config");

        // Plugins load first: they register commands, events and slot providers. The Vanilla
        // data pack (downloaded and unpacked on the first start) is prepared meanwhile, once
        // the Open Bukkit Layer and its Java runtime are installed.
        let (limits, (plugins, net_hooks, vanilla)) =
            setup::load_plugins(&dir, &config, phases.started, &self.vanilla_pack);
        #[cfg(test)]
        setup::load_linked(&plugins, self.linked)?;
        phases.lap("plugins");
        let (compute, workers) = start_compute(self.scheduler, memory, &config, &budget, &dir)?;
        let mut starting = setup::Starting(Some(compute.clone()));
        phases.lap("pools");
        let tracker_provider = entity_tracker(self.entity_tracker);

        let level_name = config.properties.level_name.clone();
        let level_dir = dir.join(&level_name);
        let session_lock = backup::lock_and_restore(&dir, &level_dir, &config)?;
        let layout = crate::world_format::layout(&config);
        let data = (self.player_data, &plugins, self.chunk_storage.empty());
        let (writer, player_store) = setup::player_data(data, &config, &dir, &events)?;
        phases.lap("lock");
        let env = StartEnv {
            config: &config,
            dir: &dir,
            level_name: &level_name,
            level_dir: &level_dir,
            budget: &budget,
            player_store: &player_store,
            writer: &writer,
            layout,
            compute: &compute,
        };
        let vanilla = (vanilla, &plugins, self.world_flags);
        let (prepared, services_keys) = setup::prepare(env, vanilla, self.network, &mut phases)?;
        let (on_disk, dimensions, format_plan) = settle_dimensions(env, &prepared)?;
        let chat = chat_settings(&config, services_keys);
        phases.lap("layout");
        let level_setup = level_setup::level_setup(env, &prepared.worlds, &dimensions, &plugins);
        let packs = prepared.packs.map(Arc::new);
        let pack_set = packs.as_deref();
        let selected = prepared.selected;
        init_behaviour_tags(pack_set, &mut phases);
        let spawn_known = prepared.spawn_known;
        let seed = prepared.world_gen.seed;
        let world_gen = prepared.world_gen.clone();
        let (behaviours, spawn_table) = behaviours_and_spawns(&config, pack_set, &mut phases);
        let (world_format, upgrades) =
            world_format(env, format_plan, &on_disk, pack_set, &world_gen, workers)?;
        phases.lap("world format");
        let builder_slots = BuilderSlots {
            storage: self.chunk_storage,
            generator: self.chunk_generator,
            light: self.light_engine,
            wrap: self.wrap_generator,
        };
        let (io, templates, slots) = fill_slots(
            env,
            builder_slots,
            world_format,
            &plugins,
            packs.as_ref(),
            prepared.world_gen,
            &mut phases,
        )?;

        let global_parts = GlobalParts {
            chat,
            chat_types: prepared.chat_types,
            registries: &prepared.registries,
            language: prepared.language,
            dimensions: &dimensions,
            seed,
            packs: packs.as_ref(),
            data_packs: selected.packs,
            pack_config: selected.config,
            opened_packs: &selected.opened,
            templates,
            plugins,
            net_hooks,
            harness: self.harness,
            version: &self.version,
            host: &self.host,
            level_setup: &level_setup,
            spawn_table: spawn_table.as_ref(),
            attribute_limits: limits,
        };
        let (global, frame, clock, random_sequences) = new_global(env, &mut phases, global_parts)?;
        let (watch, heartbeat) = watch_state(&config);
        let (sender, receiver) = soulshale_platform::thread::mailbox::channel();
        wake_for_plugin_tasks(&global, &sender);
        phases.lap("watchdog state");

        let ports = (self.network, self.inherited, self.handed);
        let mut net = start_net(env, prepared.configuration, ports, &global, &frame, &sender)?;
        net.events = events.clone();
        crate::tunnel::apply(&mut net, &config, &dir);
        phases.lap("network");

        let factory_parts = FactoryParts {
            packs: packs.clone(),
            tracker: tracker_provider,
            slots,
            harness: self.harness,
            parity_seeds: self.parity_seeds,
            behaviours,
            random_sequences,
            spawn_table,
            seed,
            format: world_format,
            dimensions: &dimensions,
            world_players: prepared.worlds.into_iter(),
            world_gen: &world_gen,
            upgrades: &upgrades,
            spawn_known,
        };
        let (factory, worlds) = create_worlds(env, &global, &frame, &mut phases, factory_parts)?;
        let parts = ServerParts {
            dir,
            config,
            hardware,
            compute,
            budget,
            global,
            frame,
            worlds,
            sender,
            receiver,
            clock,
            sleep: self.sleep && self.network,
            heartbeat,
            watch,
            net,
            layout,
            player_store,
            factory,
            world_gen,
            io,
            session_lock,
            events,
            configure: self.configure,
        };
        let server = Server::assemble(parts, &mut phases)?;
        starting.0 = None;
        Ok(server)
    }
}

/// What most steps of [`ServerBuilder::start`] read.
#[derive(Clone, Copy)]
struct StartEnv<'a> {
    config: &'a Config,
    dir: &'a std::path::Path,
    level_name: &'a str,
    level_dir: &'a std::path::Path,
    budget: &'a Arc<Budget>,
    player_store: &'a PlayerDataStore,
    writer: &'a FileWriter,
    layout: WorldLayout,
    compute: &'a Compute,
}

/// Fills the `entity-tracker` slot: embedded or the built-in one.
/// Plugin tasks between ticks wake the server thread in its wait for the next tick.
fn wake_for_plugin_tasks(global: &Global, sender: &Sender<ServerMsg>) {
    let wake = sender.clone();
    global
        .plugin
        .plugins
        .set_between_ticks_waker(Box::new(move || {
            let _ = wake.send(ServerMsg::PluginTasks);
        }));
}

fn entity_tracker(slot: Slot<dyn EntityTrackerProvider>) -> Box<dyn EntityTrackerProvider> {
    let (tracker_provider, origin) = slot
        .take()
        .unwrap_or_else(|| (Box::new(ChunkTrackerProvider), Origin::BuiltIn));
    log_slot("entity-tracker", &origin);
    tracker_provider
}

/// The dimensions that have files and those of them that are open. They come from the data packs
/// and `world_gen_settings.dat`; the layout and the format are settled for all of them before a
/// chunk is read, also for closed ones: they open again with the others' files.
fn settle_dimensions(
    env: StartEnv<'_>,
    prepared: &crate::net::Prepared,
) -> Result<
    (
        crate::dimensions::Dimensions,
        crate::dimensions::Dimensions,
        crate::world_format::FormatPlan,
    ),
    StartError,
> {
    let packs = prepared.packs.as_ref();
    let on_disk = prepared.world_gen.dimensions(packs, &[]);
    let format_plan = adopt_layout(env, &on_disk)?;
    let open = prepared.world_gen.dimensions(packs, &prepared.closed);
    for (id, key, _) in open.iter() {
        if let Some(saved) = on_disk.world(key) {
            open.set_uid(id, on_disk.uid(saved));
        }
    }
    Ok((on_disk, open, format_plan))
}

/// Moves the world's dimension folders to the configured layout, settles their UUIDs and plans
/// the world's format.
fn adopt_layout(
    env: StartEnv<'_>,
    dimensions: &crate::dimensions::Dimensions,
) -> Result<crate::world_format::FormatPlan, StartError> {
    let (level_name, layout) = (env.level_name, env.layout);
    let names: Vec<&str> = dimensions.names().collect();
    let moved = soulshale_storage::layout::adopt_layout(env.dir, level_name, layout, &names)
        .map_err(|e| StartError::Io(format!("world layout of \"{level_name}\": {e}")))?;
    for line in moved {
        log::warn!("storage.layout = {layout:?}: {line}");
    }
    crate::worlds::world_uid::settle_default_world(layout, env.dir, level_name, dimensions)?;
    crate::world_format::plan(env.config, env.dir, level_name, dimensions)
}

/// Gives block behaviour its tags.
fn init_behaviour_tags(packs: Option<&LoadedPacks>, phases: &mut crate::startup::StartupPhases) {
    // Block behaviour reads its tags in every world, also without the noise generator.
    if let Some(packs) = packs {
        soulshale_block::init(packs);
    }
    phases.lap("behaviour tags");
}

/// The block behaviours with the configured redstone implementation, and the installed mob
/// spawn table.
fn behaviours_and_spawns(
    config: &Config,
    packs: Option<&LoadedPacks>,
    phases: &mut crate::startup::StartupPhases,
) -> (
    Arc<soulshale_game::block::Behaviours>,
    Option<Arc<soulshale_game::mob::SpawnTable>>,
) {
    let mut behaviours = soulshale_game::block::Behaviours::vanilla();
    if config.server.redstone.implementation
        == soulshale_config::RedstoneImplementation::AlternateCurrent
    {
        soulshale_game::block::alternate_current_install(&mut behaviours);
    }
    let behaviours = Arc::new(behaviours);
    phases.lap("block behaviours");
    let spawn_table = crate::world_setup::spawn_table(packs).map(Arc::new);
    if let Some(t) = &spawn_table {
        soulshale_game::mob::install_table(Arc::clone(t));
    }
    phases.lap("spawn table");
    (behaviours, spawn_table)
}

/// The format of the worlds (the planned one, converted to at start if asked) and their pending
/// upgrades.
fn world_format(
    env: StartEnv<'_>,
    format_plan: crate::world_format::FormatPlan,
    dimensions: &crate::dimensions::Dimensions,
    packs: Option<&LoadedPacks>,
    world_gen: &crate::world_setup::WorldGen,
    workers: usize,
) -> Result<(WorldFormat, Arc<soulshale_storage::upgrade::Upgrades>), StartError> {
    let (dir, level_name, layout) = (env.dir, env.level_name, env.layout);
    let world_format = if format_plan.convert_to.is_some() {
        let infos = dimensions
            .iter()
            .map(|(_, d, kind)| {
                crate::world_setup::world_info(
                    packs,
                    layout.dimension_dir(dir, level_name, d),
                    d,
                    kind,
                    world_gen.seed,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        crate::world_format::convert_on_start(
            format_plan,
            env.config,
            dir,
            level_name,
            &infos,
            world_gen,
            workers,
        )
    } else {
        format_plan.format
    };
    if world_format == WorldFormat::Soulshale && env.config.server.plugins.enabled {
        crate::plugins::region_readers::warn_own_format(&dir.join("plugins"), level_name);
    }
    let upgrades = match world_format {
        WorldFormat::Soulshale => soulshale_storage::upgrade::Upgrades::load(&dir.join(level_name))
            .map_err(|e| StartError::Io(format!("world \"{level_name}\": {e}")))?,
        WorldFormat::Anvil => soulshale_storage::upgrade::Upgrades::none(),
    };
    Ok((world_format, upgrades))
}

/// The filled `chunk-storage` slot and how the worlds save.
struct StorageSlot {
    provider: Box<dyn ChunkStoreProvider>,
    built_in: Option<(IoPool, StoreSettings)>,
    save: SaveSettings,
}

/// Starts the writer of small files; it and the IO threads report to one storage health.
fn start_writer(
    events: &crate::events::Events,
    level_dir: &std::path::Path,
) -> Result<FileWriter, StartError> {
    FileWriter::start_with(events.storage_health()).map_err(|e| StartError::io(level_dir, &e))
}

/// Starts the storage IO threads and fills the `chunk-storage` slot.
fn storage(
    env: StartEnv<'_>,
    slot: Slot<dyn ChunkStoreProvider>,
    world_format: WorldFormat,
) -> Result<(IoPool, StorageSlot), StartError> {
    let (config, budget) = (env.config, env.budget);
    let storage_rules = &config.server.storage;
    // One write state for the region stores and the small files.
    let io = IoPool::with_health(
        usize::from(storage_rules.io_threads),
        env.writer.health().clone(),
    )
    .map_err(|e| StartError::Io(format!("cannot start the storage IO threads: {e}")))?;
    crate::budget::hook_storage_threads(budget, &io, env.writer);
    let store_settings = StoreSettings {
        sync: config.properties.sync_chunk_writes || env.writer.journal().is_some(),
        read_ahead: storage_rules.read_ahead,
        // Under a memory limit at most 1/32 of it per dimension (32 MiB at 1 GiB).
        read_cache: budget.cache_bytes(1.0 / 32.0, 0, (storage_rules.read_cache as usize) << 20),
        max_open_files: storage_rules.max_open_files as usize,
    };
    let (storage_provider, origin) = slot.take().unwrap_or_else(|| {
        (
            Box::new(RegionStoreProvider {
                format: world_format,
                pool: io.clone(),
                settings: store_settings,
            }),
            Origin::BuiltIn,
        )
    });
    let built_in_storage = matches!(origin, Origin::BuiltIn).then(|| (io.clone(), store_settings));
    let save_settings = SaveSettings {
        dimension: DimensionId(0),
        tick_budget: Duration::from_micros(u64::from(config.server.storage_autosave.tick_budget)),
        min_chunks_per_tick: config.server.storage_autosave.min_chunks_per_tick as usize,
        commit_interval: u64::from(storage_rules.commit_interval) * 20,
        max_backlog: (storage_rules.max_pending_writes as usize) << 20,
        // Under a memory limit 1/32 of it per dimension (32 MiB at 1 GiB).
        max_unsaved_unloaded: budget.cache_bytes(
            1.0 / 32.0,
            budget.memory_plan().min_unsaved_unloaded,
            64 << 20,
        ),
    };
    log_slot("chunk-storage", &origin);
    let storage = StorageSlot {
        provider: storage_provider,
        built_in: built_in_storage,
        save: save_settings,
    };
    Ok((io, storage))
}

/// `StructureTemplateManager`: one cache for world generation, structure blocks and
/// commands, like Vanilla's.
fn templates(
    env: StartEnv<'_>,
    packs: Option<&LoadedPacks>,
) -> Arc<soulshale_worldgen::template::StructureTemplateManager> {
    let templates = Arc::new(
        soulshale_worldgen::template::StructureTemplateManager::for_world(
            packs.map(|p| p.roots().to_vec()).unwrap_or_default(),
            env.level_dir.join("generated"),
        ),
    );
    // Compact templates: 1/128 of a memory limit (8 MiB at 1 GiB), 4 to 16 MiB.
    templates.set_cache_limit(env.budget.cache_bytes(1.0 / 128.0, 4 << 20, 16 << 20));
    templates
}

/// Makes the built-in provider of the `chunk-generator` slot.
fn built_in_generators(
    env: StartEnv<'_>,
    packs: Option<Arc<LoadedPacks>>,
    world_gen: crate::world_setup::WorldGen,
    created: crate::world_setup::GeneratorsByDimension,
    extra: crate::world_setup::ExtraWorldGens,
    templates: Arc<soulshale_worldgen::template::StructureTemplateManager>,
) -> impl FnOnce() -> Arc<crate::world_setup::BuiltInGenerators> + Clone {
    let config = Arc::new(env.config.clone());
    let dense_chunks = env.budget.memory_plan().dense_chunks;
    let worldgen_cache_shift = env.budget.memory_plan().worldgen_cache_shift;
    // Java's own `Math` results for the rare ulp-sensitive decisions (#300): only in the
    // `vanilla` profile, with a runtime already installed; its JVM starts on first use.
    let java_math = (config.profile == Profile::Vanilla)
        .then(|| crate::plugins::java_binary(&env.dir.join("plugins")))
        .flatten()
        .and_then(|java| soulshale_base::jmath::JavaMath::new(&java))
        .map(|t| Arc::new(t) as Arc<dyn soulshale_base::jmath::MathOracle>);
    let parts = Arc::new(soulshale_worldgen::parts::SharedParts::new(templates));
    move || {
        Arc::new(crate::world_setup::BuiltInGenerators {
            packs,
            world_gen,
            created,
            extra: Arc::clone(&extra),
            parts,
            config: Arc::clone(&config),
            dense_chunks,
            worldgen_cache_shift,
            java_math: java_math.clone(),
        })
    }
}

/// Fills the `chunk-generator` slot: embedded, a plugin's or the built-in one, and wrapped.
fn chunk_generator(
    slot: Slot<dyn ChunkGeneratorProvider>,
    wrap_generator: Option<GeneratorWrap>,
    plugins: &soulshale_plugin_host::PluginHost,
    built_in_generators: impl FnOnce() -> Arc<crate::world_setup::BuiltInGenerators> + Clone,
) -> Result<GeneratorSlot, StartError> {
    let for_plugin = {
        let built_in = built_in_generators.clone();
        move || -> Box<dyn ChunkGeneratorProvider> { Box::new(GeneratorSlot::BuiltIn(built_in())) }
    };
    let (generator_provider, origin) = match slot.take() {
        Some((embedded, origin)) => {
            if let Some((id, _)) =
                crate::plugins::chunk_generator::slot_generator(plugins, for_plugin)
            {
                return Err(StartError::Slot(SlotError {
                    slot: "chunk-generator",
                    existing: origin,
                    rejected: Origin::Plugin(id),
                }));
            }
            (GeneratorSlot::Other(embedded), origin)
        }
        None => match crate::plugins::chunk_generator::slot_generator(plugins, for_plugin) {
            Some((id, provider)) => (GeneratorSlot::Other(Box::new(provider)), Origin::Plugin(id)),
            None => (
                GeneratorSlot::BuiltIn(built_in_generators()),
                Origin::BuiltIn,
            ),
        },
    };
    let generator_provider = match wrap_generator {
        Some(GeneratorWrap(wrap)) => GeneratorSlot::Other(wrap(Box::new(generator_provider))),
        None => generator_provider,
    };
    // They run after the steps of every world's generator (`generator_choice::create`).
    for populator in plugins.chunk_populators() {
        log::info!(
            "Chunk populator of {} (stage {})",
            populator.plugin(),
            populator.stage()
        );
    }
    log_slot("chunk-generator", &origin);
    Ok(generator_provider)
}

/// The executors of the worlds' chunk work: for plain worlds and for worlds whose generator
/// runs plugin code.
type Executors = (
    Arc<crate::world_setup::ComputeExecutor>,
    Arc<crate::world_setup::ComputeExecutor>,
);

/// Makes the [`Executors`].
fn executors(compute: &Compute, budget: &Arc<Budget>) -> Executors {
    let executor = Arc::new(crate::world_setup::ComputeExecutor::new(
        compute.clone(),
        Arc::clone(budget),
        false,
    ));
    let plugin_executor = Arc::new(crate::world_setup::ComputeExecutor::new(
        compute.clone(),
        Arc::clone(budget),
        true,
    ));
    (executor, plugin_executor)
}

/// The slots of the builder that [`fill_slots`] fills.
struct BuilderSlots {
    storage: Slot<dyn ChunkStoreProvider>,
    generator: Slot<dyn ChunkGeneratorProvider>,
    light: Slot<dyn LightEngineProvider>,
    wrap: Option<GeneratorWrap>,
}
/// The filled world slots and the shared parts of the worlds' generators.
struct Slots {
    storage: StorageSlot,
    terrains: crate::world_setup::GeneratorsByDimension,
    extra_gens: crate::world_setup::ExtraWorldGens,
    generator: GeneratorSlot,
    light: Box<dyn LightEngineProvider>,
    executors: Executors,
}

/// Fills the `chunk-storage`, `chunk-generator` and `light-engine` slots; also the storage IO
/// threads and the structure templates.
fn fill_slots(
    env: StartEnv<'_>,
    builder: BuilderSlots,
    world_format: WorldFormat,
    plugins: &soulshale_plugin_host::PluginHost,
    packs: Option<&Arc<LoadedPacks>>,
    world_gen: crate::world_setup::WorldGen,
    phases: &mut crate::startup::StartupPhases,
) -> Result<
    (
        IoPool,
        Arc<soulshale_worldgen::template::StructureTemplateManager>,
        Slots,
    ),
    StartError,
> {
    let (io, storage) = storage(env, builder.storage, world_format)?;
    let terrains = crate::world_setup::GeneratorsByDimension::default();
    let extra_gens = crate::world_setup::ExtraWorldGens::default();
    log::info!("World format: {}", world_format.name());
    let templates = templates(env, packs.map(Arc::as_ref));
    phases.lap("templates");
    let built_in_generators = built_in_generators(
        env,
        packs.cloned(),
        world_gen,
        Arc::clone(&terrains),
        Arc::clone(&extra_gens),
        Arc::clone(&templates),
    );
    let generator = chunk_generator(
        builder.generator,
        builder.wrap,
        plugins,
        built_in_generators,
    )?;
    let (light, origin) = builder
        .light
        .take()
        .unwrap_or_else(|| (Box::new(BfsLightEngineProvider), Origin::BuiltIn));
    log_slot("light-engine", &origin);
    phases.lap("slots");
    let executors = executors(env.compute, env.budget);
    let slots = Slots {
        storage,
        terrains,
        extra_gens,
        generator,
        light,
        executors,
    };
    Ok((io, templates, slots))
}

/// What [`Global`] is made of besides the configuration.
struct GlobalParts<'a> {
    chat: soulshale_game::player::ChatSettings,
    chat_types: crate::global::ChatTypes,
    registries: &'a std::collections::BTreeMap<String, Vec<String>>,
    language: Arc<soulshale_protocol::text::Language>,
    dimensions: &'a crate::dimensions::Dimensions,
    seed: i64,
    packs: Option<&'a Arc<LoadedPacks>>,
    data_packs: crate::packs::DataPacks,
    pack_config: soulshale_datapack::repository::DataPackConfig,
    opened_packs: &'a [soulshale_datapack::OpenedPack],
    templates: Arc<soulshale_worldgen::template::StructureTemplateManager>,
    plugins: soulshale_plugin_host::PluginHost,
    net_hooks: crate::plugins::NetHooks,
    harness: bool,
    version: &'a str,
    host: &'a crate::Host,
    level_setup: &'a crate::level::LevelSetup,
    spawn_table: Option<&'a Arc<soulshale_game::mob::SpawnTable>>,
    attribute_limits: soulshale_game::effect::limits::AttributeLimits,
}

/// The shared random sequences of the worlds and `/random`.
type RandomSequences = Arc<std::sync::Mutex<soulshale_game::random_sequences::RandomSequences>>;

/// Builds the commands, the game data and the level state, and [`Global`] of them, and loads
/// the game systems; also its clock and the random sequences. Registry loading errors of the
/// data packs stop the start, like Vanilla's.
fn new_global(
    env: StartEnv<'_>,
    phases: &mut crate::startup::StartupPhases,
    parts: GlobalParts<'_>,
) -> Result<
    (
        Arc<Global>,
        Arc<crate::frame::Frame>,
        Clock,
        RandomSequences,
    ),
    StartError,
> {
    let (config, dir, level_dir) = (env.config, env.dir, env.level_dir);
    let packs = parts.packs.map(Arc::as_ref);
    let clock = Clock::new();
    let max_players = usize::try_from(config.properties.max_players).unwrap_or(0);
    let blocked = &config.server.commands.blocked;
    let features = &parts.data_packs.features;
    let commands = command_tree(config, features, &parts.plugins.command_trees(), blocked);
    phases.lap("commands");
    let game = Arc::new(crate::packs::checked_game_data(packs, parts.opened_packs)?);
    let game_slot = crate::global::GameSlot::new(Arc::clone(&game));
    phases.lap("game data");
    let recipes_packet = soulshale_protocol::SharedPacket::of(&game.recipes.update_packet());
    phases.lap("recipe packet");
    let level = crate::level::LevelState::load(
        level_dir,
        packs,
        crate::survival::difficulty(config.properties.difficulty),
        parts.level_setup,
        env.writer.clone(),
    );
    if let Some(difficulty) = level.moved_difficulty {
        level_setup::keep_moved_difficulty(dir, difficulty);
    }
    level.set_data_configuration(&parts.pack_config, Some(&parts.data_packs.features));
    phases.lap("level state");
    // `MinecraftServer.randomSequences`: shared by all worlds and `/random`, restored from
    // the saved data with the game systems before the first tick.
    let random_sequences = Arc::new(std::sync::Mutex::new(
        soulshale_game::random_sequences::RandomSequences::new(parts.seed),
    ));
    let server_icon = crate::admin::server_icon_png(dir, &config.properties.level_name);
    let extra_worlds: Vec<_> = config.extra_worlds.iter().map(|w| &*w.name).collect();
    let operator =
        crate::operator::OperatorState::load(dir, &extra_worlds, &config.schedule.timezone);
    let journal = level.writer().journal().cloned();
    let game_systems = crate::systems::GameSystems::new(
        level_dir.to_path_buf(),
        u8::try_from(config.properties.function_permission_level).unwrap_or(2),
        Arc::clone(&random_sequences),
    );
    let tags = game_systems.shared_tags();
    let global = Arc::new_cyclic(|this| Global {
        roster: crate::global::Roster {
            players: PlayerList::new(max_players),
            logins: soulshale_server_state::logins::Logins::default(),
            access: crate::access::Access::load(
                dir,
                env.writer.clone(),
                config.properties.white_list,
                config.properties.op_permission_level,
                config.properties.enforce_whitelist,
            ),
            network_ids: Arc::new(NetworkIds::new()),
            chat: parts.chat,
            chat_types: parts.chat_types,
            online_mode: config.players_have_accounts(),
            lookups: soulshale_net::profiles::PlayerLookup::default(),
            force_game_mode: config.properties.force_gamemode,
        },
        world: crate::global::WorldState {
            level,
            dimensions: parts.dimensions.clone(),
            seed: parts.seed,
            registries: parts.registries.clone(),
            extra_data: config.server.storage.extra_data,
            game_data: game_slot,
            recipes_packet: std::sync::RwLock::new(recipes_packet),
            templates: parts.templates,
            spawn_protection: config.properties.spawn_protection.into(),
            allow_flight: config.properties.allow_flight,
            attribute_limits: parts.attribute_limits,
        },
        systems: crate::global::Systems {
            game: game_systems,
            packs: parts
                .data_packs
                .with_loaded(parts.packs.cloned(), parts.harness),
            commands: std::sync::RwLock::new(Arc::new(commands)),
            answers: Arc::default(),
            blocked: blocked.clone(),
        },
        ticking: crate::global::Ticking::new(clock, config.properties.pause_when_empty_seconds),
        diagnostics: crate::global::ServerDiagnostics {
            stats: crate::diagnostics::Diagnostics::new(phases.started),
            session: crate::session_recording::Recorder::new(
                config
                    .server
                    .debug
                    .session_recording
                    .then(|| dir.join(&config.server.debug.session_recording_dir)),
                config.server.debug.session_checkpoint_minutes,
                config.server.debug.session_max_minutes,
                config,
            ),
            own_interventions: std::sync::atomic::AtomicU64::new(0),
        },
        plugin: crate::global::PluginParts::new(
            config.server.proxy.bungeecord || !config.server.proxy.velocity_secret.is_empty(),
            parts.plugins.clone(),
            parts.net_hooks,
            journal,
            tags,
        ),
        edge: crate::global::Edge {
            bedrock: std::sync::OnceLock::new(),
            connections: std::sync::OnceLock::new(),
            version: parts.version.to_owned(),
            motd: crate::global::Motd::new(&config.properties.motd, server_icon.as_deref()),
            server_data: std::sync::RwLock::new(crate::admin::server_data(
                soulshale_protocol::text::Component::text(config.properties.motd.clone()),
                server_icon.clone(),
            )),
            server_icon,
            language: {
                soulshale_game::player::install_language(Arc::clone(&parts.language));
                parts.language
            },
            plugins: parts.plugins.clone(),
            broadcast_console_to_ops: config.properties.broadcast_console_to_ops,
            broadcast_rcon_to_ops: config.properties.broadcast_rcon_to_ops,
        },
        host: parts.host.clone(),
        held_memory: crate::budget::HeldSample::default(),
        departures: crate::world::travel::Departures::default(),
        returning: crate::world::travel::Returning::default(),
        held_commands: crate::held_commands::HeldCommands::default(),
        respawns: crate::world::travel::Respawns::default(),
        server_tick: std::sync::atomic::AtomicU64::new(0),
        this: this.clone(),
    });
    phases.lap("global");
    let frame = crate::frame::Frame::new(&global, operator, env.player_store.clone());
    if let Some(packs) = packs {
        global
            .systems
            .game
            .set_tags(crate::packs::registry_tags(packs));
    }
    let services = crate::plugins::services(&frame, env.compute, config, dir, env.player_store);
    let memory_limit = env.budget.limits().memory;
    crate::plugins::connect(&global, services, env.compute, memory_limit);
    phases.lap("registry tags");
    global.systems.game.set_spawn(parts.level_setup.spawn.0);
    if let Some(table) = parts.spawn_table {
        let _ = global.systems.game.mob_spawns.set(Arc::clone(table));
    }
    crate::commands::load_game_systems(&global.parts(), &*frame, parts.opened_packs);
    phases.lap("game systems");
    crate::commands::install_map_explorer(&global.parts());
    crate::commands::install_local_time();
    phases.lap("map explorer");
    Ok((global, frame, clock, random_sequences))
}

/// The watchdog's state with the server thread's heartbeat registered.
fn watch_state(config: &Config) -> (Arc<WatchState>, Arc<Heartbeat>) {
    let watch = Arc::new(WatchState::new(
        config.server.watchdog.early_warning_after.get(),
        config.server.watchdog.warning_interval,
    ));
    let heartbeat = Arc::new(Heartbeat::new("Server thread"));
    watch.register(Arc::clone(&heartbeat));
    (watch, heartbeat)
}

/// Opens the port (or takes over the inherited or handed over one) and wires the network to
/// the server.
fn start_net(
    env: StartEnv<'_>,
    configuration: soulshale_net::ConfigurationData,
    (network, inherited, handed): (
        bool,
        Option<soulshale_net::Inherited>,
        Option<soulshale_net::handover::Package>,
    ),
    global: &Arc<Global>,
    frame: &Arc<crate::frame::Frame>,
    sender: &Sender<ServerMsg>,
) -> Result<NetState, StartError> {
    let (config, budget) = (env.config, env.budget);
    let plugin_frame: Arc<dyn crate::plugins::PluginFrame> =
        Arc::<crate::frame::Frame>::clone(frame);
    // The port opens before the worlds are built and a new world searches its spawn: the
    // server list answers at once, and a client that connects meanwhile waits in the login
    // until the first tick, which runs after the spawn is ready, the plugins are enabled and
    // queued commands and `#minecraft:load` wait, all in the order of a start without it.
    let net = NetState::start(
        config,
        env.dir,
        configuration,
        (network, inherited),
        global.roster.chat.enforce_secure,
        Arc::clone(&global.edge.language),
        (
            Arc::clone(&global.plugin.packet_tap),
            Arc::clone(&global.plugin.http),
        ),
        (
            match config.server.threads.network {
                0 => budget.limits().default_network_threads(),
                n => usize::from(n),
            },
            budget.auto_compression_level(soulshale_net::NetConfig::default().compression_level),
        ),
        (
            budget.thread_release().is_some().then(|| {
                // Weak: the budget keeps the network's idle waker (a runtime handle), so a
                // strong reference from the runtime's park hook would keep both alive after
                // the server.
                let budget = Arc::downgrade(budget);
                soulshale_net::IdleHook(Arc::new(move || {
                    if let Some(budget) = budget.upgrade() {
                        budget.release_thread_memory();
                    }
                }))
            }),
            soulshale_net::Hooks {
                status: Some(crate::plugins::server_ping::hook(&plugin_frame)),
                configure: Some(crate::plugins::player_configure::hook(&plugin_frame)),
                kick: Some(crate::plugins::asked_kicks::hook(&plugin_frame)),
            },
        ),
        // One core: the writers frame and compress after the tick, not in the middle of it.
        budget.scarce().then(Arc::default),
        handed,
    )?;
    let _ = global.edge.connections.set(net.network.connections());
    if budget.thread_release().is_some() {
        budget.add_idle_waker(net.network.idle_waker());
    }
    if !config.properties.online_mode {
        log::warn!("**** SERVER IS RUNNING IN OFFLINE/INSECURE MODE!");
    }
    if let Some((frontend, _)) = &net.bedrock {
        let forms = frontend.forms();
        let forms_frame = Arc::downgrade(&plugin_frame);
        forms.set_handler(Arc::new(crate::plugins::BedrockForms(forms_frame)));
        let _ = global.edge.bedrock.set(forms);
    }
    let wake = sender.clone();
    net.network.set_arrival_waker(Box::new(move || {
        let _ = wake.send(ServerMsg::Arrivals);
    }));
    Ok(net)
}

/// What the [`Server`] is made of.
struct ServerParts {
    dir: PathBuf,
    config: Config,
    hardware: crate::hardware::Hardware,
    compute: Compute,
    budget: Arc<Budget>,
    global: Arc<Global>,
    frame: Arc<crate::frame::Frame>,
    worlds: Vec<ServerWorld>,
    sender: Sender<ServerMsg>,
    receiver: Receiver<ServerMsg>,
    clock: Clock,
    /// [`ServerBuilder::sleep`] with the network on.
    sleep: bool,
    heartbeat: Arc<Heartbeat>,
    watch: Arc<WatchState>,
    net: NetState,
    layout: WorldLayout,
    player_store: PlayerDataStore,
    factory: crate::worlds::WorldFactory,
    world_gen: crate::world_setup::WorldGen,
    io: IoPool,
    session_lock: WorldLock,
    events: crate::events::Events,
    configure: Option<fn(&mut Config)>,
}

impl Server {
    /// Attaches the worlds, starts the watchdog and makes the server of `parts`, then takes the
    /// last steps of the start.
    fn assemble(
        parts: ServerParts,
        phases: &mut crate::startup::StartupPhases,
    ) -> Result<Server, StartError> {
        let parallel = parts.config.server.tick.parallel_dimensions;
        let (compute, budget, global, frame) =
            (parts.compute, parts.budget, parts.global, parts.frame);
        let (sender, watch) = (parts.sender, parts.watch);
        let (worlds, routes) = attach_worlds(
            parallel,
            parts.worlds,
            &compute,
            &budget,
            &global,
            &sender,
            &watch,
        )?;
        phases.lap("attach worlds");

        let watchdog = Watchdog::start(
            Arc::clone(&watch),
            parts.clock,
            parts.config.properties.max_tick_time,
            crash::emergency_save(Arc::clone(&routes), Arc::clone(&global), Arc::clone(&frame)),
            crash::EMERGENCY_SAVE_TIME,
        )
        .map_err(|e| StartError::io(&parts.dir, &e))?;

        let (clicks, menu_clicks) = soulshale_platform::thread::mailbox::channel();
        let _ = global.plugin.item_stacks.containers.clicks.set(clicks);
        let mut server = Server {
            menu_clicks,
            backup_due: super::backup_due::BackupDue::new(&parts.dir),
            dir: parts.dir,
            config: parts.config,
            hardware: parts.hardware,
            compute,
            budget,
            global,
            frame,
            worlds,
            routes,
            sender,
            receiver: parts.receiver,
            global_queue: VecDeque::new(),
            console_lines: VecDeque::new(),
            remote_menus: Vec::new(),
            tick_count: 0,
            next_tick: 0,
            empty_ticks: 0,
            waiting_trees: std::collections::VecDeque::new(),
            memory_settle_ticks: 0,
            generators_released: true,
            sleep: idle::Sleep::new(parts.sleep),
            last_join_hint: None,
            warmed_up: false,
            ticks_until_autosave: 0,
            pending_world_saves: soulshale_base::hash::FxHashMap::default(),
            waiting_saves: super::save::WaitingSaves::default(),
            asked_saves: super::save::AskedSaves::default(),
            level_saved: None,
            average_tick_nanos: 0.0,
            last_tick_nanos: 0,
            tick_log: open_tick_log(),
            running: true,
            crashed: Vec::new(),
            heartbeat: parts.heartbeat,
            watch,
            watchdog: Some(watchdog),
            net: Some(parts.net),
            test_bots: Vec::new(),
            plugin_reload: None,
            dupe_waiting: Vec::new(),
            joins_this_tick: 0,
            pre_logins: None,
            layout: parts.layout,
            player_store: parts.player_store,
            stop_asked: super::console::StopAsked::default(),
            factory: parts.factory,
            extra_locks: soulshale_base::hash::FxHashMap::default(),
            preparing: soulshale_base::hash::FxHashMap::default(),
            converting: soulshale_base::hash::FxHashMap::default(),
            preparations: world_prep::Preparations::default(),
            unloads: super::lent::Unloads::default(),
            world_gen: parts.world_gen,
            backup: None,
            waiting_backup: None,
            backup_at_stop: None,
            io: parts.io,
            events: parts.events,
            players_seen: crate::events::PlayersSeen::default(),
            configure: parts.configure,
            _session_lock: parts.session_lock,
        };
        server.finish_start(phases);
        phases.log();
        crate::startup::log_done(phases.started);
        server.events.emit(|| crate::ServerEvent::Ready);
        // Loading the data packs and worlds peaks well above what stays.
        server.release_memory_soon();
        Ok(server)
    }

    /// The last steps of the start: backups, autosave, remote consoles, extra worlds, plugins
    /// and test bots.
    fn finish_start(&mut self, phases: &mut crate::startup::StartupPhases) {
        self.init_backups();
        self.ticks_until_autosave = self.autosave_interval();
        let _ = self.frame.handle.set(self.handle());
        if let Some(net) = &self.net {
            let answers = Arc::clone(&self.global.systems.answers);
            crate::admin::start_rcon(&self.config, &net.network, self.handle(), answers);
            crate::admin::start_query(&self.config, &net.network, Arc::clone(&net.query));
        }
        let dims = &self.global.world.dimensions;
        let default_keys: Vec<&str> = dims
            .worlds()
            .filter(|&w| dims.folder(w).is_none())
            .filter_map(|w| dims.name(w))
            .chain(crate::server::VANILLA_DIMENSIONS)
            .collect();
        crate::worlds::clear_deleted(&self.dir, &self.config.properties.level_name);
        crate::worlds::uncover_own_folder_worlds(
            &self.dir,
            &self.config.properties.level_name,
            &default_keys,
        );
        self.open_extra_worlds();
        // Plugins may ask for the time left in the tick while they are enabled.
        soulshale_server_state::tick_left::enter_server_thread();
        self.watch_disables();
        let global = Arc::clone(&self.global);
        global
            .plugin
            .plugins
            .enable_all(&mut lent::LentWorlds::new(self));
        self.review_required_at_start();
        phases.lap("extra worlds, plugins");
        let bots = self.config.server.debug.test_bots;
        if bots > 0
            && let Some(opener) = self.virtual_opener()
        {
            log::warn!("Starting {bots} test bot(s) (debug.test-bots); not for production use");
            self.test_bots = crate::test_bot::uuids(bots);
            crate::test_bot::spawn(&opener, bots);
        }
        phases.lap("finish");
    }
}
