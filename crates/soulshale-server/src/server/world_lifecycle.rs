//! Opening, announcing and unloading worlds while the server runs.

#[allow(clippy::wildcard_imports, reason = "moved out of the parent module")]
use super::*;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::Ordering;

use soulshale_abi::events::event;
use soulshale_data::version::DATA_VERSION;
use soulshale_plugin_host::api::Error as ApiError;

use super::world_convert::{Chosen, Done, Opening, Work, WorldFiles};

/// Where a player stands at a saved spawn (the middle of its block), and its yaw.
fn middle_of_spawn(spawn: &soulshale_storage::level_dat::Spawn) -> (soulshale_base::Vec3, f32) {
    let [x, y, z] = spawn.pos.map(f64::from);
    (soulshale_base::Vec3::new(x + 0.5, y, z + 0.5), spawn.yaw)
}

impl Server {
    /// Opens the extra worlds of `[extra-worlds]` (at the start).
    pub(super) fn open_extra_worlds(&mut self) {
        self.record_configured();
        for world in &self.config.extra_worlds.clone() {
            let opened = crate::worlds::WorldSpec::from_config(world)
                .and_then(|spec| self.open_world(&spec, true).map_err(|e| e.to_string()));
            if let Err(e) = opened {
                log::error!("Cannot load the extra world {:?}: {e}", world.name);
            }
        }
    }

    /// Tells the registry which worlds `[extra-worlds]` names, and the plugins' clock the zone.
    pub(super) fn record_configured(&self) {
        self.frame.operator.zone.set(&self.config.schedule.timezone);
        let names = self.config.extra_worlds.iter().map(|w| &*w.name);
        let keys = names.filter_map(|n| crate::worlds::dimension_key(n).ok());
        self.global.world.dimensions.set_configured(keys);
    }

    /// Loads the extra world of `spec` from its folder; with `create` a missing world is created
    /// from `spec` (an existing one keeps its seed and generator). Blocks the calling thread
    /// while the world opens and prepares (before the server ticks: `[extra-worlds]`).
    pub(crate) fn open_world(
        &mut self,
        spec: &crate::worlds::WorldSpec,
        create: bool,
    ) -> Result<WorldId, StartError> {
        let key = crate::worlds::dimension_key(&spec.name).map_err(StartError::Io)?;
        if let Some(id) = self.global.world.dimensions.world(&key)
            && self.global.world.dimensions.is_loaded(id)
        {
            // Opened at once by a plugin in a global callback (`world_open`).
            return Ok(id);
        }
        let id = self.open_world_unannounced(spec, create)?;
        self.announce_world(id);
        if self.preparations.release.take() == Some(id) {
            lent::LentWorlds::new(self).release_search(id);
        }
        Ok(id)
    }

    /// [`Server::open_world`] without its [`soulshale_abi::events::event::WORLD_LOAD`] (a loaded world
    /// is returned as it is).
    pub(crate) fn open_world_unannounced(
        &mut self,
        spec: &crate::worlds::WorldSpec,
        create: bool,
    ) -> Result<WorldId, StartError> {
        self.open_world_with(spec, create, false)
    }

    /// Whether the world `key` is loaded, loading or on its way out: its files are in use.
    pub(super) fn has_open(&self, key: &str) -> bool {
        self.global.world.dimensions.world_or_leaving(key).is_some()
            || self.preparing.contains_key(key)
    }

    /// [`Server::open_world`] while the server runs (plugins' `world_create`/`world_load`): a
    /// world that still searches its spawn or loads the chunks of its saved tickets does that
    /// on its own thread and is attached (and announced) in a later global phase, so the server
    /// thread and the ticking worlds never wait for its chunks.
    pub(crate) fn open_world_in_background(
        &mut self,
        spec: &crate::worlds::WorldSpec,
        create: bool,
    ) -> Result<WorldId, StartError> {
        let key = crate::worlds::dimension_key(&spec.name).map_err(StartError::Io)?;
        if self.has_open(&key) {
            (spec.refuse_open()).map_err(|e| StartError::Io(e.message().to_owned()))?;
        }
        if let Some(id) = self.global.world.dimensions.world_or_leaving(&key) {
            // It opens again from its files.
            if self.open_after_leaving(id, spec, create) {
                return Ok(id);
            }
            self.finish_unload(id);
            if self.global.world.dimensions.is_loaded(id) {
                return Ok(id);
            }
        }
        let id = self.open_world_with(spec, create, true)?;
        if self.global.world.dimensions.is_loaded(id) {
            self.announce_world(id);
        }
        Ok(id)
    }

    /// [`Server::open_world_in_background`] for the plugin that asked for the world `key` of
    /// `spec` in a call that has returned: a failure is told as an event.
    pub(crate) fn open_requested(
        &mut self,
        spec: &crate::worlds::WorldSpec,
        create: bool,
        key: &str,
    ) {
        if let Err(e) = self.open_world_in_background(spec, create) {
            self.load_failed(key, &e.to_string());
        }
    }

    /// Logs why the world `key`, which a call before asked for, was not loaded, and tells the
    /// plugins in the next global phase
    /// ([`soulshale_abi::events::event::WORLD_LOAD_FAILED`]).
    pub(super) fn load_failed(&mut self, key: &str, why: &str) {
        log::error!("Cannot load the world {key}: {why}");
        self.world_failed(event::WORLD_LOAD_FAILED, key, why);
    }

    /// Logs why the extra world `id`, which a call before asked to unload, stays loaded, and
    /// tells the plugins in the next global phase
    /// ([`soulshale_abi::events::event::WORLD_UNLOAD_FAILED`]).
    pub(super) fn unload_failed(&mut self, id: WorldId, why: &ApiError) {
        let key = self
            .global
            .world
            .dimensions
            .name_or_overworld(id)
            .to_owned();
        log::warn!("Cannot unload the world {key}: {}", why.message());
        self.world_failed(event::WORLD_UNLOAD_FAILED, &key, why.message());
    }

    fn world_failed(&self, kind: u32, key: &str, why: &str) {
        let (key, why) = (key.to_owned(), why.to_owned());
        self.handle().run_global(move |server| {
            crate::operator::events::world_failed(server, kind, &key, &why);
        });
    }

    pub(super) fn open_world_with(
        &mut self,
        spec: &crate::worlds::WorldSpec,
        create: bool,
        background: bool,
    ) -> Result<WorldId, StartError> {
        let name = spec.name.as_str();
        let key = crate::worlds::dimension_key(name).map_err(StartError::Io)?;
        if let Some(&id) = self.preparing.get(&key) {
            if !background && let Some(converting) = self.converting.remove(&key) {
                let done = converting.wait();
                let (opening, done) = done.inspect_err(|_| self.forget_preparation(&key))?;
                return self.open_done(opening, done, false);
            }
            return Ok(id);
        }
        if let Some(id) = self.global.world.dimensions.world_or_leaving(&key) {
            self.settle_leaving(id);
            if self.global.world.dimensions.is_loaded(id) {
                return Ok(id);
            }
        }
        if crate::server::VANILLA_DIMENSIONS.contains(&key.as_str()) {
            return Err(StartError::Io(format!("{key} is closed")));
        }
        let level_name = &self.config.properties.level_name;
        let dims = &self.global.world.dimensions;
        // Before its folder is read: nobody deletes it until it is open.
        let reserved = spec.reserve(dims, &key).map_err(StartError::Io)?;
        let taken = dims
            .worlds()
            .filter(|&w| dims.folder(w).is_none())
            .filter_map(|w| dims.name(w))
            .chain(crate::server::VANILLA_DIMENSIONS)
            .map(|d| self.layout.world_dir(&self.dir, level_name, d))
            .chain(std::iter::once(self.dir.join(level_name)))
            .any(|d| {
                d.file_name()
                    .is_some_and(|f| f.to_string_lossy().eq_ignore_ascii_case(name))
            });
        if taken {
            return Err(StartError::Io(format!("{name} is a default world folder")));
        }
        let mut place = crate::worlds::settled_folder(dims, &self.dir, level_name, name, &key)?;
        let folder = place.path.clone();
        let packs = self.factory.packs.clone();
        let saved = crate::worlds::saved_world(&folder, &key, spec.environment)?;
        let new_world = saved.is_none();
        self.world_gen.forget_check(&key);
        let (kind, world_gen, files) = match saved {
            Some(saved) => {
                let dir = place.dimension_dir(&saved.files);
                let kind = self.world_gen.extra_world_type(
                    &key,
                    &saved.world_gen,
                    packs.as_deref(),
                    &dir,
                )?;
                (kind, saved.world_gen, saved.files)
            }
            None if !create => {
                return Err(StartError::Io(format!("there is no world in {name}/")));
            }
            None => {
                place.begin(self.global.world.level.writer())?;
                self.create_world_files(spec, &place, &key)?
            }
        };
        let id = dims
            .open(
                &reserved,
                &kind,
                Some(name),
                packs.as_deref(),
                world_gen.seed,
            )
            .map_err(StartError::Io)?;
        if self.extra_locks.contains_key(&key) {
            return Err(StartError::Io(format!(
                "world {name} has not finished closing"
            )));
        }
        let lock = lock_world(&folder)?;
        self.factory
            .extra_gens
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.clone(), world_gen.clone());
        if place.direct {
            log::info!(
                "World {name}: {} in place, in {}",
                if new_world { "created" } else { "opened" },
                place.relative(&self.dir)
            );
        } else {
            log::info!(
                "World {name}: loading {files} from {}",
                place.relative(&self.dir)
            );
        }
        let files = WorldFiles {
            config: self.config.clone(),
            dir: self.dir.clone(),
            place: place.clone(),
            files,
            key: key.clone(),
            kind,
            packs,
            world_gen,
            threads: self.compute.scheduler().workers(),
            copied: dims.is_copying(),
        };
        let opening = Opening {
            id,
            place,
            generator: spec.generator.clone(),
            spawn: spec.spawn,
            new_world,
            replaces: spec.replaces.clone(),
            reserved,
            lock,
        };
        // The table of all block ids, which a new world and one of an older version get, takes a
        // good part of a tick to make.
        let table = soulshale_storage::upgrade::id_table_path(&folder, DATA_VERSION);
        if background && (self.config.server.storage.convert_world || !table.is_file()) {
            // The other half ticks the worlds.
            let mut files = files;
            files.threads = (files.threads / 2).max(1);
            self.work_later(opening, Work::Files(files));
            return Ok(id);
        }
        let format = files.settle();
        self.open_settled(opening, (files, format), background)
    }

    /// Opens the world of `opening`, whose `files` are in the format found or converted into. With
    /// `background` a thread makes the server's own generator first.
    fn open_settled(
        &mut self,
        opening: Opening,
        (files, format): (WorldFiles, Result<WorldFormat, StartError>),
        background: bool,
    ) -> Result<WorldId, StartError> {
        let chosen = format.and_then(|format| self.choose_generator(&opening, &files, format));
        match (chosen, &self.factory.generator) {
            (Ok(chosen), crate::world_setup::GeneratorSlot::BuiltIn(built_in))
                if background && chosen.generator.generator.is_empty() =>
            {
                let id = opening.id;
                let trees = self.factory.trees.clone();
                let trees = trees.filter(|_| files.world_gen.seed != self.factory.seed);
                let make = world_convert::MakeAhead {
                    built_in: Arc::clone(built_in),
                    trees,
                };
                self.work_later(opening, Work::Generator(files, Box::new(chosen), make));
                Ok(id)
            }
            (chosen, _) => self.open_chosen(opening, files, chosen, background),
        }
    }

    /// Goes on with the world of `opening` after a thread did its part.
    pub(super) fn open_done(
        &mut self,
        opening: Opening,
        done: Done,
        background: bool,
    ) -> Result<WorldId, StartError> {
        match done {
            Done::Files(settled) => self.open_settled(opening, settled, background),
            Done::Generator(files, chosen) => {
                self.open_chosen(opening, files, Ok(*chosen), background)
            }
        }
    }

    /// Builds the world of `opening` with the `chosen` generator and attaches it at once or, with
    /// `background`, when it is prepared.
    fn open_chosen(
        &mut self,
        opening: Opening,
        files: WorldFiles,
        chosen: Result<Chosen, StartError>,
        background: bool,
    ) -> Result<WorldId, StartError> {
        let built = chosen.and_then(|chosen| self.build_extra(&opening, &files, chosen));
        let WorldFiles { key, .. } = files;
        let Opening {
            id,
            spawn,
            reserved,
            lock,
            ..
        } = opening;
        let (mut world, mut prep) = match built {
            Ok(built) => built,
            Err(e) => return self.finish_open(id, &key, lock, Err(e)),
        };
        if let Some(new) = prep.spawn.as_mut() {
            new.fixed = spawn;
        }
        self.announce_built(&mut world);
        let crowded = prep.searches() && self.preparations.crowded(self.tick_count);
        if !background || !prep.has_work(&world) {
            let prepared = prep.run(&self.global, &mut world).map(|()| world);
            let id = self.finish_open(id, &key, lock, prepared)?;
            if crowded {
                self.preparations.release = Some(id);
            }
            return Ok(id);
        }
        world.set_off_tick(true);
        self.preparing.insert(key.clone(), id);
        let preparing = key.clone();
        let handle = self.handle();
        let global = Arc::clone(&self.global);
        let run = move || {
            // A panic must not keep the turn of the worlds that wait.
            let ran = catch_unwind(AssertUnwindSafe(|| prep.run(&global, &mut world)));
            let ran = ran.unwrap_or_else(|_| Err(StartError::Io("its preparation crashed".into())));
            let prepared = ran.map(|()| {
                if crowded {
                    world.chunks_mut().unload_early();
                }
                world.set_off_tick(false);
                world
            });
            handle.run_global(move |server| {
                let _reserved = reserved;
                server.preparation_ended();
                match server.finish_open(id, &key, lock, prepared) {
                    Ok(id) => {
                        server.announce_world(id);
                        if crowded && server.global.plugin.paused.load(Ordering::Relaxed) {
                            // No tick comes that unloads them.
                            server.run_in_world(id, Box::new(ServerWorld::release_search));
                        }
                    }
                    Err(e) => server.load_failed(&key, &e.to_string()),
                }
            });
        };
        self.prepare_later(world_prep::Preparation {
            key: preparing,
            run: Box::new(run),
        });
        Ok(id)
    }

    /// Creates the world settings of the new extra world of `spec` in `place` (key `key`);
    /// returns its dimension type, settings and chunk dimension.
    fn create_world_files(
        &self,
        spec: &crate::worlds::WorldSpec,
        place: &crate::worlds::WorldFolder,
        key: &str,
    ) -> Result<(String, crate::world_setup::WorldGen, String), StartError> {
        let name = spec.name.as_str();
        let folder = &place.path;
        let packs = self.factory.packs.clone();
        let used = fs::read_dir(folder).is_ok_and(|mut d| d.next().is_some());
        // A default-world dimension folder has no level.dat (a plugin may have put data).
        if used && !place.direct && !folder.join("level.dat").exists() {
            return Err(StartError::Io(format!("{name}/ exists and holds no world")));
        }
        fs::create_dir_all(folder).map_err(|e| StartError::io(folder, &e))?;
        let generator = spec
            .generator_json(packs.as_deref(), &self.world_gen)
            .map_err(StartError::Io)?;
        let seed = spec.seed.unwrap_or_else(crate::world_setup::random_seed);
        let kind = spec.kind(packs.as_deref()).map_err(StartError::Io)?;
        // In a dimension folder the settings hold the dimension under the Vanilla key
        // of its environment, as Paper 26 writes and reads them.
        let stem = if place.direct {
            spec.environment.kind()
        } else {
            key
        };
        let world_gen = place
            .write(|| {
                crate::world_setup::WorldGen::create_single(
                    folder,
                    (stem, kind),
                    generator.as_ref(),
                    seed,
                    (spec.generate_structures, spec.bonus_chest),
                )
            })?
            .renamed(stem, key);
        log::info!(
            "New world {name}: {}, generator {}, seed {seed}",
            spec.type_name(),
            spec.generator
        );
        Ok((kind.to_owned(), world_gen, key.to_owned()))
    }

    /// Attaches the opened extra world `id` (`key`) once it is prepared, holding its folder's
    /// `lock`; a world that failed drops its generator choice.
    pub(super) fn finish_open(
        &mut self,
        id: WorldId,
        key: &str,
        lock: WorldLock,
        prepared: Result<ServerWorld, StartError>,
    ) -> Result<WorldId, StartError> {
        self.global.world.dimensions.set_building_spawn(id, None);
        self.preparing.remove(key);
        let world = match prepared {
            Ok(world) => world,
            Err(e) => {
                self.forget_preparation(key);
                return Err(e);
            }
        };
        attach_world(
            &mut self.worlds,
            &self.routes,
            world,
            &self.compute,
            &self.budget,
            &self.global,
            &self.sender,
            &self.watch,
        )?;
        self.global.world.dimensions.set_loaded(id, true);
        self.extra_locks.insert(key.to_owned(), lock);
        let name = self
            .global
            .world
            .dimensions
            .folder(id)
            .unwrap_or(key)
            .to_owned();
        crate::startup::log_loaded_world(&name, key);
        Ok(id)
    }

    /// Tells plugins that an extra world is built, before its first chunk
    /// ([`soulshale_abi::events::event::WORLD_INIT`]). No thread has the world yet: this one
    /// holds it for the handlers' calls, with the other worlds it has.
    fn announce_built(&mut self, world: &mut ServerWorld) {
        let id = world.id();
        let global = Arc::clone(&self.global);
        let dims = &global.world.dimensions;
        let (Some(key), Some(name)) = (dims.name(id), dims.folder(id)) else {
            return;
        };
        let mut ev = soulshale_game::hooks::Event {
            key: key.to_owned(),
            text: name.to_owned(),
            ..soulshale_game::hooks::Event::new(soulshale_game::hooks::EventKind::WorldInit)
        };
        self.holding_worlds(|| {
            crate::plugins::holding(&global, world, || {
                crate::plugins::hooks_of_world(&global, id).event(&mut ev);
            });
        });
        // The distances go through the world's queue, which it has once it is attached.
        if let Some((view, simulation)) = dims.distances(id)
            && (view, simulation) != world.rule_distances()
        {
            world.set_rule_view_distance(view);
            world.set_rule_simulation_distance(simulation);
        }
    }

    /// Tells plugins that an extra world was loaded ([`soulshale_abi::events::event::WORLD_LOAD`]).
    pub(crate) fn announce_world(&mut self, id: WorldId) {
        let dims = &self.global.world.dimensions;
        let (Some(key), Some(name)) = (dims.name(id), dims.folder(id)) else {
            return;
        };
        let mut ev = soulshale_game::hooks::Event {
            key: key.to_owned(),
            text: name.to_owned(),
            ..soulshale_game::hooks::Event::new(soulshale_game::hooks::EventKind::WorldLoad)
        };
        let global = Arc::clone(&self.global);
        // Its callbacks reach the new world at once: this thread holds it while they run (H).
        lent::LentWorlds::new(self).holding(id, &mut || {
            crate::plugins::hooks_of_world(&global, id).event(&mut ev);
        });
    }

    /// What Paper's level data of the new extra world `id` says beside its spawn.
    fn paper_defaults(&self, id: WorldId) -> soulshale_nbt::Compound {
        let world = &self.global.world;
        crate::worlds::level_overrides_defaults(&world.level, world.values(id))
    }

    /// Reads what the extra world of `opening`, whose `files` are in `format`, is generated with;
    /// a new one gets its `level.dat`.
    fn choose_generator(
        &self,
        opening: &Opening,
        files: &WorldFiles,
        format: WorldFormat,
    ) -> Result<Chosen, StartError> {
        let (place, new_world) = (&opening.place, opening.new_world);
        let key = files.key.as_str();
        let generator = opening.generator.as_str();
        let folder = place.path.as_path();
        let name = folder
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default();
        if new_world {
            // Written at once (after the format is chosen: a level.dat marks an Anvil world),
            // not initialized until its spawn is searched: a world whose creation stopped is
            // still a world (Multiverse checks the folder).
            let mut level = soulshale_storage::level_dat::LevelData::new(&name);
            level.initialized = false;
            place
                .write(|| level.write(folder))
                .map_err(|e| StartError::io(folder, &e))?;
        }
        let upgrades = match format {
            WorldFormat::Soulshale => soulshale_storage::upgrade::Upgrades::load(folder)
                .map_err(|e| StartError::Io(format!("world \"{name}\": {e}")))?,
            WorldFormat::Anvil => soulshale_storage::upgrade::Upgrades::none(),
        };
        let level_data =
            crate::worlds::read_level_data(place).map_err(|e| StartError::io(folder, &e))?;
        let saved_spawn = level_data
            .as_ref()
            .filter(|l| l.initialized)
            .and_then(|l| l.spawn.clone());
        let generation = self.config.world_rules(key).generation;
        let stored = level_data.as_ref().and_then(|l| {
            let copied = !VANILLA_DIMENSIONS.contains(&&*files.files);
            l.generator(key)
                .or_else(|| l.generator(&files.files).filter(|_| copied))
        });
        let configured = crate::generator_choice::configured(
            &generation,
            Some(generator),
            crate::generator_choice::bukkit_yml(&self.dir, &name).as_deref(),
        );
        let (generator, store) = match (&opening.replaces, stored) {
            // Where the owner switches generators, a plugin needs no takeover.
            (Some(from), Some(stored)) if !generation.switch => {
                let plugins = &self.global.plugin.plugins;
                crate::generator_choice::take_over(plugins, &name, stored, configured, from)
            }
            (_, stored) => crate::generator_choice::resolve(
                &name,
                stored,
                configured,
                new_world,
                generation.switch,
            ),
        }
        .map_err(StartError::Io)?;
        Ok(Chosen {
            name,
            format,
            upgrades,
            level_data,
            saved_spawn,
            generator,
            store,
            ahead: None,
        })
    }

    /// Builds the extra world of `opening` with the `chosen` generator, and what it still prepares
    /// before it ticks.
    fn build_extra(
        &mut self,
        opening: &Opening,
        files: &WorldFiles,
        chosen: Chosen,
    ) -> Result<(ServerWorld, WorldPrep), StartError> {
        let &Opening { id, new_world, .. } = opening;
        let (key, kind) = (files.key.as_str(), files.kind.as_str());
        let (place, world_gen) = (opening.place.clone(), &files.world_gen);
        let folder = place.path.as_path();
        let direct = place.direct;
        let packs = self.factory.packs.clone();
        let dir = files.dimension_dir();
        let Chosen {
            name,
            format,
            upgrades,
            mut level_data,
            saved_spawn,
            generator,
            store,
            ahead,
        } = chosen;
        let plugin_generator = crate::generator_choice::is_plugin(&generator);
        let spawn = saved_spawn
            .as_ref()
            .map_or((soulshale_base::Vec3::ZERO, 0.0), middle_of_spawn);
        let levels = self
            .global
            .world
            .dimensions
            .names()
            .chain(std::iter::once(key))
            .filter_map(|d| soulshale_protocol::types::Identifier::new(d).ok())
            .collect();
        let level = crate::net::level_info(
            &self.config,
            packs.as_deref(),
            levels,
            (key, kind),
            (
                world_gen.is_flat_of(key),
                world_gen.sea_level_of(packs.as_deref(), key),
            ),
            spawn,
        );
        let players = crate::players::WorldPlayers::new(level, self.player_store.clone());
        let uuid_in_file = self.settle_uid(id, key, &place, &dir, new_world)?;
        let build = crate::worlds::WorldPlace {
            dir,
            root: folder.to_path_buf(),
            seed: world_gen.seed,
            format,
            upgrades,
            world_gen,
            name: &name,
            generator,
            keep_without_generator: false,
            ahead,
        };
        // A plugin generator runs plugin code while the world is built (its `WorldInitEvent`):
        // reads of the spawn get the level data's until the world is attached (finish_open).
        let level_spawn = saved_spawn
            .as_ref()
            .map(soulshale_server_state::level::spawn_place);
        let building = Some(level_spawn.unwrap_or_default());
        self.global
            .world
            .dimensions
            .set_building_spawn(id, building);
        let world = self.factory.build(
            &self.global,
            &self.frame,
            &self.config,
            id,
            (key, kind),
            &build,
            players,
        )?;
        world.level().own_spawn.set(level_spawn);
        // Ahead of its first chunk record.
        place.settle(&world.data.writes, self.global.world.level.writer(), false);
        // Commit the choice only after the generator loaded. A new world saves it with spawn.
        if store {
            let data = level_data
                .get_or_insert_with(|| soulshale_storage::level_dat::LevelData::new(&name));
            data.set_generator(key, &build.generator);
            if saved_spawn.is_some() {
                data.write(folder).map_err(|e| StartError::io(folder, &e))?;
            }
            if opening.replaces.is_some() && !build.generator.replaced.is_empty() {
                log::warn!(
                    "World {name}: a plugin replaced its generator {} by {}: new chunks come from \
                     the new one and may not fit at the border to the old ones",
                    build.generator.replaced,
                    build.generator.generator
                );
            }
        }
        if saved_spawn.is_some()
            && let Some(data) = &mut level_data
            && data.set_uuid_in_file(uuid_in_file)
            && folder.join("level.dat").is_file()
            && let Err(e) = data.write(folder)
        {
            // Without the mark it keeps the UUID of its name if it loses the file.
            log::warn!("World {key}: cannot save its level.dat: {e}");
        }
        let new_spawn = saved_spawn.is_none().then(|| {
            let mut level_data =
                level_data.unwrap_or_else(|| soulshale_storage::level_dat::LevelData::new(&name));
            level_data.set_uuid_in_file(uuid_in_file);
            NewSpawn {
                flat_height: world_gen.flat_spawn_height_of(key),
                plugin_generator,
                has_ceiling: crate::dimensions::facts_of(packs.as_deref(), kind).has_ceiling,
                key: key.to_owned(),
                level_data,
                fixed: None,
                paper_defaults: direct.then(|| self.paper_defaults(id)),
            }
        });
        let prep = WorldPrep {
            folder: place,
            saved_spawn: level_spawn,
            spawn: new_spawn,
        };
        Ok((world, prep))
    }

    /// Gives the extra world `id` its UUID. Refuses one a loaded world has, as Paper does: a
    /// copied folder that kept the file. Plugins could not tell the two apart. Returns whether
    /// the UUID is in the world's file.
    fn settle_uid(
        &self,
        id: WorldId,
        key: &str,
        place: &crate::worlds::WorldFolder,
        dimension: &std::path::Path,
        new: bool,
    ) -> Result<bool, StartError> {
        let dims = &self.global.world.dimensions;
        let level_dir = self.dir.join(&self.config.properties.level_name);
        let (uid, in_file) =
            crate::worlds::world_uid::of_extra_world(&level_dir, key, place, dimension, new)?;
        dims.set_uid(id, uid);
        let other = dims
            .worlds()
            .chain(self.preparing.values().copied())
            .find(|&w| w != id && dims.uid(w) == uid);
        match other {
            None => Ok(in_file),
            Some(other) => Err(StartError::Io(format!(
                "{key} is a copy of the world {} with the same UUID: remove \
                 data/paper/metadata.dat and uid.dat from the copy's folder to load it as a \
                 world of its own",
                dims.name_or_overworld(other)
            ))),
        }
    }

    /// Unloads the extra world `id` for a plugin's `unload`. If it saves, it leaves in one of the
    /// next global phases with a joint cut, and the rest of it is written beside the ticks
    /// ([`Server::leave_later`]); without the journal at once. The world was marked before
    /// ([`crate::dimensions::Dimensions::begin_closing`]), which says whether it saves.
    pub(crate) fn unload_closing(&mut self, id: WorldId) {
        let dims = &self.global.world.dimensions;
        let (Some(how), Some(generation)) = (dims.closing(id), dims.generation(id)) else {
            // It was opened again since.
            return;
        };
        if how.saves() && self.global.world.level.writer().journal().is_some() {
            self.leave_later(id, generation);
        } else {
            self.finish_unload(id);
        }
    }

    /// Unloads the world `id` now if it was asked to and still is loaded.
    fn finish_unload(&mut self, id: WorldId) {
        let Some(how) = self.global.world.dimensions.end_closing(id) else {
            return;
        };
        if let Err(e) = self.unload_world(id, how.saves()) {
            self.unload_failed(id, &e);
        }
    }

    /// Unloads the extra world `id`, its chunks saved first with `save` (Bukkit's
    /// `unloadWorld`). Fails for the default world's dimensions, a world with players in it
    /// and when a plugin cancels it.
    pub(crate) fn unload_world(&mut self, id: WorldId, save: bool) -> Result<(), ApiError> {
        use soulshale_plugin_host::GlobalWorlds;
        let handle = soulshale_abi::WorldHandle {
            index: u32::from(id.0),
            generation: self
                .global
                .world
                .dimensions
                .generation(id)
                .ok_or_else(|| ApiError::not_found("unknown world"))?,
        };
        let mut worlds = lent::LentWorlds::new(self);
        worlds.lend();
        worlds.unload_now(handle, save)
    }
}
