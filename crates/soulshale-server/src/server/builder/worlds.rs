//! The worlds of a start: the factory that builds them, the dimensions' worlds and their owner.

#[allow(clippy::wildcard_imports, reason = "moved out of the parent module")]
use super::*;

/// The slots and shared parts the [`crate::worlds::WorldFactory`] is made of, and what the
/// worlds of the start are built with besides it.
pub(super) struct FactoryParts<'a> {
    pub(super) packs: Option<Arc<LoadedPacks>>,
    pub(super) tracker: Box<dyn EntityTrackerProvider>,
    pub(super) slots: Slots,
    pub(super) harness: bool,
    pub(super) parity_seeds: Option<Arc<std::sync::Mutex<soulshale_game::seeds::ParitySeeds>>>,
    pub(super) behaviours: Arc<soulshale_game::block::Behaviours>,
    pub(super) random_sequences: RandomSequences,
    pub(super) spawn_table: Option<Arc<soulshale_game::mob::SpawnTable>>,
    pub(super) seed: i64,
    pub(super) format: WorldFormat,
    pub(super) dimensions: &'a crate::dimensions::Dimensions,
    pub(super) world_players: std::vec::IntoIter<crate::players::WorldPlayers>,
    pub(super) world_gen: &'a crate::world_setup::WorldGen,
    pub(super) upgrades: &'a Arc<soulshale_storage::upgrade::Upgrades>,
    pub(super) spawn_known: bool,
}

/// Makes the world factory and builds the worlds of the dimensions, finds the initial spawn of
/// a new world and prepares the dimensions.
pub(super) fn create_worlds(
    env: StartEnv<'_>,
    global: &Arc<Global>,
    frame: &Arc<crate::frame::Frame>,
    phases: &mut crate::startup::StartupPhases,
    parts: FactoryParts<'_>,
) -> Result<(crate::worlds::WorldFactory, Vec<ServerWorld>), StartError> {
    let (config, dir, level_name, budget) = (env.config, env.dir, env.level_name, env.budget);
    let (seed, world_format) = (parts.seed, parts.format);
    crate::startup::log_preparing(level_name);
    let packs = parts.packs;
    let slots = parts.slots;
    let biomes = crate::world_setup::biomes(packs.as_deref());
    let factory = crate::worlds::WorldFactory {
        trees: {
            let trees =
                crate::world_setup::tree_features(packs.as_deref(), biomes.as_deref(), seed);
            if let Some(trees) = &trees {
                let _ = global.plugin.trees.set(Arc::clone(trees));
            }
            phases.lap("tree features");
            trees
        },
        packs: packs.clone(),
        biomes,
        tracker: parts.tracker,
        storage: slots.storage.provider,
        built_in_storage: slots.storage.built_in,
        generator: slots.generator,
        light: slots.light,
        executor: slots.executors.0 as Arc<dyn soulshale_world::chunks::Executor>,
        plugin_executor: slots.executors.1 as Arc<dyn soulshale_world::chunks::Executor>,
        compute: env.compute.clone(),
        compression: crate::world_format::anvil_compression(config),
        own_level: i32::from(config.server.storage.compression_level),
        save: slots.storage.save,
        scarce: budget.scarce(),
        memory_limit: budget.limits().memory,
        memory_plan: *budget.memory_plan(),
        harness: parts.harness,
        parity_seeds: parts.parity_seeds,
        behaviours: parts.behaviours,
        terrains: slots.terrains,
        extra_gens: slots.extra_gens,
        writer: env.writer.clone(),
        save_fence: Arc::default(),
        random_sequences: parts.random_sequences,
        fluid_shapes: Arc::default(),
        spawn_table: parts.spawn_table,
        seed,
    };
    let (dimensions, mut world_players) = (parts.dimensions, parts.world_players);
    let (world_gen, spawn_known) = (parts.world_gen, parts.spawn_known);
    let mut worlds = Vec::with_capacity(dimensions.len());
    let mut generators_stored = false;
    let mut plugin_overworld = false;
    for (id, dimension, kind) in dimensions.iter() {
        let players = world_players
            .next()
            .ok_or_else(|| StartError::Io("world setup missing".to_owned()))?;
        let generation = config.world_rules(dimension).generation;
        let bukkit = crate::generator_choice::bukkit_world_name(level_name, dimension)
            .and_then(|name| crate::generator_choice::bukkit_yml(dir, &name));
        let (generator, store) = crate::generator_choice::resolve(
            dimension,
            crate::generator_choice::stored(&global.world.level, env.level_dir, dimension),
            crate::generator_choice::configured(&generation, None, bukkit.as_deref()),
            !spawn_known,
            generation.switch,
        )
        .map_err(StartError::Io)?;
        if store {
            global.world.level.set_generator(dimension, &generator);
            generators_stored = true;
        }
        if worlds.is_empty() {
            plugin_overworld = crate::generator_choice::is_plugin(&generator);
        }
        let place = crate::worlds::WorldPlace {
            dir: env.layout.dimension_dir(dir, level_name, dimension),
            root: dir.join(level_name),
            seed: world_gen.seed_of(dimension),
            format: world_format,
            upgrades: Arc::clone(parts.upgrades),
            world_gen,
            name: level_name,
            generator,
            keep_without_generator: spawn_known && !dimension.starts_with("minecraft:"),
            ahead: None,
        };
        worlds.push(factory.build(
            global,
            frame,
            config,
            id,
            (dimension, kind),
            &place,
            players,
        )?);
        phases.lap("build world");
    }
    // An existing world stores its choice at once; a new one once its spawn is known
    // (`level.dat` without a spawn makes the next start search one).
    if generators_stored && spawn_known {
        global.world.level.save_level_dat();
    }
    if !spawn_known {
        startup::initial_spawn(
            &mut worlds,
            global,
            world_gen.flat_spawn_height(),
            plugin_overworld,
        );
        // Queued ahead of the first chunks and players: after a crash the world keeps its spawn.
        global.world.level.save_level_dat();
        // The next start places no bonus chest any more: its chunk is saved with the first tick.
        if worlds
            .first()
            .is_some_and(|w| w.level().spawning().bonus_chest)
            && let Some(journal) = env.writer.journal()
        {
            journal.request();
        }
    }
    phases.lap("initial spawn");
    startup::prepare_dimensions(&mut worlds, global);
    phases.lap("prepare levels");
    Ok((factory, worlds))
}

/// Hands the worlds to their owner: the server thread, or a thread each when the dimensions
/// tick in parallel.
pub(super) fn attach_worlds(
    parallel: bool,
    worlds: Vec<ServerWorld>,
    compute: &Compute,
    budget: &Arc<Budget>,
    global: &Arc<Global>,
    sender: &Sender<ServerMsg>,
    watch: &WatchState,
) -> Result<(Worlds, Routes), StartError> {
    let mut owned = if parallel {
        log::info!("Dimensions tick in parallel");
        Worlds::Parallel(Vec::with_capacity(worlds.len()))
    } else {
        log::info!("Dimensions tick sequentially");
        Worlds::Sequential(Vec::with_capacity(worlds.len()))
    };
    let routes = Arc::new(std::sync::RwLock::new(Vec::with_capacity(worlds.len())));
    for world in worlds {
        attach_world(
            &mut owned, &routes, world, compute, budget, global, sender, watch,
        )?;
    }
    Ok((owned, routes))
}
