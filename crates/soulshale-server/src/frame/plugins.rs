//! What the plugin bridge reaches of the server ([`PluginFrame`] of the [`Frame`]) and of a
//! world on its owner ([`PluginPorts`] of the [`ServerWorld`]).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use soulshale_abi::server::report_kind;
use soulshale_abi::{Status, status};
use soulshale_game::boss_bar::BossBar;
use soulshale_game::level::{Level, VoidDamage};
use soulshale_plugin_bridge::{
    GlobalTask, MobPorts, PluginFrame, PluginLevel, PluginParts, PluginPorts, PluginTask,
    PluginTickets,
};
use soulshale_plugin_host::api::{Error, Result as ApiResult};
use soulshale_protocol::packets::play::clientbound::{GameEvent, SetTime};
use soulshale_protocol::text::Component;
use soulshale_storage::saved_data::SavedDataStore;
use soulshale_world::entity::EntityId;

use super::Frame;
use crate::diagnostics::memory_report;
use crate::dimensions::Closing;
use crate::mobs::WorldMobs;
use crate::players::PlayerWalk;
use crate::profiler::json;
use crate::server::Server;
use crate::survival::WorldSurvival;
use crate::world::{ServerWorld, WorldId};

impl Frame {
    /// Runs `task` on the server thread with the next tick; false when the server does not
    /// run.
    pub(crate) fn on_server(&self, task: impl FnOnce(&mut Server) + Send + 'static) -> bool {
        let Some(handle) = self.handle.get() else {
            return false;
        };
        handle.run_global(task);
        true
    }
}

impl PluginFrame for Frame {
    fn plugin(&self) -> &PluginParts {
        &self.global.plugin
    }

    fn plugin_arc(&self) -> Arc<dyn PluginFrame> {
        self.shared()
    }

    fn queue_plugin_task(&self, world: WorldId, task: PluginTask) -> bool {
        self.run_in_world(world, move |w: &mut ServerWorld| task(w))
    }

    fn queue_passing_task(&self, world: WorldId, task: PluginTask) -> bool {
        self.handle
            .get()
            .is_some_and(|handle| handle.pass_to_world(world, Box::new(move |w| task(w))))
    }

    fn queue_global(&self, task: GlobalTask) -> bool {
        self.on_server(move |server| {
            let frame = Arc::clone(server.frame());
            let mut task = Some(task);
            // The events it fires: their handlers may read every world.
            server.holding_worlds(|| {
                if let Some(task) = task.take() {
                    task(&*frame);
                }
            });
        })
    }

    fn break_as_player(
        &self,
        level: &mut Level,
        dimension: &str,
        player: u128,
        pos: soulshale_base::BlockPos,
    ) -> bool {
        let id = level.entities.player_by_uuid(player);
        let Some(id) = id.filter(|&id| level.entities.player(id).is_some()) else {
            return false;
        };
        PlayerWalk::of_level(&self.global, dimension, level).dig(level, id, Some(pos))
    }

    fn connections(&self) -> Option<&soulshale_net::Connections> {
        self.global.edge.connections.get()
    }

    fn bedrock(&self) -> Option<&soulshale_bedrock::Forms> {
        self.global.edge.bedrock.get()
    }

    fn console(&self, line: String, sandboxed: bool) -> bool {
        let Some(handle) = self.handle.get() else {
            return false;
        };
        handle.plugin_console(line, sandboxed);
        true
    }

    fn motd(&self) -> Arc<String> {
        self.global.edge.motd.json()
    }

    fn set_motd(&self, motd: Component) -> bool {
        self.global.edge.motd.set(motd)
    }

    fn utc_offset(&self, unix_ms: i64) -> Option<i32> {
        self.operator.zone.utc_offset(unix_ms)
    }

    fn plugin_chat(
        &self,
        world: &mut dyn soulshale_plugin_host::api::World,
        name: &str,
        uuid: u128,
        text: &str,
    ) {
        crate::chat::plugin_chat(&self.global, world, name, uuid, text);
    }

    fn unload_world(&self, world: WorldId, save: bool) -> bool {
        let dims = &self.global.world.dimensions;
        let generation = dims.generation(world);
        let how = if save {
            Closing::Save
        } else {
            Closing::Discard
        };
        // From here on whoever opens it, also in this callback, gets it opened again.
        if !dims.begin_closing(world, how) {
            return true;
        }
        let queued = self.on_server(move |server| {
            if server.global().world.dimensions.generation(world) == generation {
                server.unload_closing(world);
            }
        });
        if !queued {
            dims.end_closing(world);
        }
        queued
    }

    fn open_world(
        &self,
        creator: &soulshale_plugin_host::WorldCreator<'_>,
        create: bool,
        dir: &Path,
        level_name: &str,
    ) -> ApiResult<u32> {
        let mut spec = crate::worlds::WorldSpec::from_creator(creator)?;
        let global = &self.global;
        let key = crate::worlds::dimension_key(&spec.name).map_err(Error::invalid)?;
        spec.hold_new(&global.world.dimensions, dir, level_name, &key)?;
        let refused = |e: &dyn std::fmt::Display| {
            log::warn!("Cannot load the world {}: {e}", spec.name);
            Error::invalid(e.to_string())
        };
        if let Some(world) = global.world.dimensions.world_or_leaving(&key) {
            spec.refuse_open()?;
            if global.world.dimensions.closing(world).is_some() {
                self.on_server(move |server| server.open_requested(&spec, create, &key));
            }
            return Ok(u32::from(world.0));
        }
        // Until it is open: nobody deletes it, and no other world gets its slot.
        let reserved = spec
            .reserve(&global.world.dimensions, &key)
            .map_err(|e| refused(&e))?;
        let dims = &global.world.dimensions;
        let mut folder = crate::worlds::settled_folder(dims, dir, level_name, &spec.name, &key)
            .map_err(|e| refused(&e))?;
        let saved = crate::worlds::saved_world(&folder.path, &key, spec.environment)
            .map_err(|e| refused(&e))?;
        let kind = match &saved {
            Some(saved) => saved.kind.clone(),
            None if !create => {
                return Err(Error::not_found(format!("there is no world {}", spec.name)));
            }
            None => {
                let packs = global.systems.packs.loaded().map(|p| &**p);
                spec.own_settings(packs).map_err(|e| refused(&e))?;
                spec.kind(packs).map_err(|e| refused(&e))?.to_owned()
            }
        };
        let seed = saved.as_ref().map_or(0, |s| s.world_gen.seed);
        let world = global
            .world
            .dimensions
            .open(
                &reserved,
                &kind,
                Some(spec.name.as_str()),
                global.systems.packs.loaded().map(|p| &**p),
                seed,
            )
            .map_err(|e| refused(&e))?;
        let handle = self.handle.get().ok_or_else(Error::wrong_phase)?;
        if saved.is_none() {
            folder
                .begin(global.world.level.writer())
                .map_err(|e| refused(&e))?;
        }
        // Plugins ask for it before the world is built.
        let files = saved.as_ref().map_or(key.as_str(), |s| s.files.as_str());
        let (uid, _) = crate::worlds::world_uid::of_extra_world(
            &dir.join(level_name),
            &key,
            &folder,
            &folder.dimension_dir(files),
            saved.is_none(),
        )
        .map_err(|e| refused(&e))?;
        global.world.dimensions.set_uid(world, uid);
        handle.run_global(move |server| {
            let _reserved = reserved;
            server.open_requested(&spec, create, &key);
        });
        Ok(u32::from(world.0))
    }

    fn delete_world(
        &self,
        name: &str,
        plugin: &str,
        dir: &Path,
        level_name: &str,
    ) -> ApiResult<()> {
        crate::worlds::delete(&self.global, dir, level_name, name, plugin)
    }

    fn snapshot_world(
        &self,
        world: WorldId,
        name: &str,
        dir: &Path,
        level_name: &str,
    ) -> ApiResult<()> {
        let denied = |why: String| Error::new(soulshale_abi::status::DENIED, why);
        let global = &self.global;
        let dims = &global.world.dimensions;
        let target = crate::worlds::copying::Target {
            name: name.to_owned(),
            key: crate::worlds::dimension_key(name).map_err(Error::invalid)?,
            level_dir: dir.join(level_name),
        };
        if global.world.level.writer().journal().is_none() {
            return Err(Error::new(
                soulshale_abi::status::UNSUPPORTED,
                "a plugin stores the chunks or the players",
            ));
        }
        if !dims.is_loaded(world) || dims.closing(world).is_some() {
            return Err(Error::not_found("the world is not loaded"));
        }
        if self.operator.backups.status().0.is_some() {
            return Err(denied("a backup is running, try again later".into()));
        }
        crate::worlds::refuse_fixed(dims, level_name, name, &target.key)?;
        let claim = dims.begin_copy(&target.key).map_err(denied)?;
        target.check_free(dir)?;
        let request = crate::server::backup::snapshot::Request {
            world,
            generation: dims.generation(world),
            target,
            claim,
        };
        if self.on_server(move |server| server.snapshot_world(request)) {
            Ok(())
        } else {
            Err(Error::wrong_phase())
        }
    }

    fn move_world(
        &self,
        names: (&str, &str),
        plugin: &str,
        dir: &Path,
        level_name: &str,
    ) -> ApiResult<()> {
        crate::worlds::move_world(&self.global, dir, level_name, names, plugin)
    }

    fn plugin_key_dir(&self, level_dir: &Path, key: &str) -> Option<PathBuf> {
        crate::worlds::plugin_key_dir(level_dir, key)
    }

    fn with_idle_world(&self, world: WorldId, f: &mut dyn FnMut(&mut dyn PluginPorts)) -> bool {
        let time = self.global.world.level.game_time();
        crate::world::idle::with_idle_world(world.index(), |w| {
            // All worlds read the overworld's time (`DerivedLevelData`), as in `in_world`.
            w.level_mut().set_game_time(time);
            f(w);
        })
        .is_some()
    }

    fn with_left_level(&self, world: WorldId, f: &mut dyn FnMut(&mut Level)) -> bool {
        let time = self.global.world.level.game_time();
        crate::world::idle::left_level(world.index(), |level| {
            level.set_game_time(time);
            f(level);
        })
        .is_some()
    }

    fn hold_idle_worlds(&self, generators: bool, f: &mut dyn FnMut()) {
        let time = self.global.world.level.game_time();
        let held = crate::world::idle::with_idle_worlds(|mut worlds| {
            for w in &mut worlds {
                w.level_mut().set_game_time(time);
            }
            crate::plugins::hold_worlds(&self.global, &mut worlds, generators, f);
        });
        if held.is_none() {
            f();
        }
    }

    fn open_idle_worlds(&self, f: &mut dyn FnMut()) {
        let time = self.global.world.level.game_time();
        let opened = crate::world::idle::with_idle_worlds(|mut worlds| {
            for w in &mut worlds {
                w.level_mut().set_game_time(time);
            }
            crate::plugins::open_worlds(&self.global, &mut worlds, f);
        });
        if opened.is_none() {
            f();
        }
    }

    fn player_die(&self, level: &mut Level, dimension: &str, id: EntityId) -> bool {
        WorldSurvival::die(level, &self.global, &self.shared(), dimension, id)
    }

    fn time_for(&self, uuid: u128, world: WorldId) -> SetTime {
        crate::survival::time_for(&self.global, uuid, world)
    }

    fn own_weather(&self, downfall: bool) -> Vec<GameEvent> {
        crate::survival::own_weather_packets(downfall)
    }

    fn reload_advancements(&self) {
        crate::progress::reload_advancements(&self.global, &self.shared());
    }

    fn recipes_changed(&self) {
        crate::plugin_recipes::changed(&self.global, &self.shared());
    }

    fn change_plugin(
        &self,
        change: soulshale_plugin_host::Change<'_>,
        caller: &str,
        reply: soulshale_plugin_host::ChangeReply,
    ) -> ApiResult<()> {
        crate::operator::plugin_change::for_plugin(self, change, caller, reply)
    }

    fn schedule_restart(&self, seconds: u64, reason: String) -> bool {
        self.on_server(move |server| {
            crate::operator::restart::schedule(server, seconds, &reason);
        })
    }

    fn planned_restart(&self) -> Option<soulshale_plugin_bridge::RestartPlan> {
        self.operator.restart.planned()
    }

    fn cancel_restart(&self) -> bool {
        self.on_server(|server| {
            crate::operator::restart::cancel(server);
        })
    }

    fn start_backup(&self) -> bool {
        self.on_server(|server| {
            let _ = server.start_backup(None);
        })
    }

    fn start_pregen(&self, world: WorldId, center: (i32, i32), radius: i32) -> ApiResult<()> {
        use crate::operator::pregen;
        if !(1..=pregen::MAX_RADIUS).contains(&radius) {
            return Err(Error::invalid("the radius is out of range"));
        }
        if self.operator.pregen.of(world).is_some() {
            return Err(Error::new(
                status::LIMIT,
                "the world is being pregenerated already",
            ));
        }
        let spec = pregen::Spec::new(
            world,
            pregen::Area {
                center,
                radius,
                shape: pregen::Shape::Square,
            },
        );
        let generation = self.global.world.dimensions.generation(world);
        if self.on_server(move |server| {
            if server.global().world.dimensions.generation(world) != generation {
                return;
            }
            let _ = pregen::start(server, spec, None);
        }) {
            Ok(())
        } else {
            Err(Error::new(status::WRONG_PHASE, "the server is not running"))
        }
    }

    fn cancel_pregen(&self, world: WorldId) -> bool {
        self.operator.pregen.cancel(Some(world)) > 0
    }

    fn restore_saved_in_step(
        &self,
        level: &mut Level,
        (world, dimension): (WorldId, &str),
        player: u128,
        stack: soulshale_game::item::ItemStack,
        receipt: u128,
    ) -> std::io::Result<bool> {
        if let Some(journal) = self.global.world.level.writer().journal() {
            journal.independent(world.0)?;
        }
        let home = (&self.player_store, dimension);
        crate::players::restore_saved(home, level, &self.global, player, stack, receipt)
    }

    fn trim(&self) -> &dyn soulshale_plugin_bridge::TrimPorts {
        self
    }

    fn backups(&self) -> &dyn soulshale_plugin_bridge::BackupPorts {
        self
    }

    fn start_lag(&self, seconds: u32) -> ApiResult<u64> {
        let mut source = crate::commands::CommandSource::new(
            self.shared(),
            crate::commands::SourceKind::Server,
            4,
            WorldId(0),
            soulshale_base::Vec3::new(0.0, 0.0, 0.0),
            (0.0, 0.0),
            None,
        );
        source.silent = true;
        let kind = crate::profiler::Kind::Lag;
        crate::commands::start_measuring(&self.global, source, kind, seconds)
            .ok_or_else(|| Error::new(status::LIMIT, "a measurement is running already"))
    }

    fn report(&self, kind: u32) -> ApiResult<String> {
        let stats = &self.global.diagnostics.stats;
        match kind {
            report_kind::LAG => stats.lag.get().map(|(at, r)| json::lag_json(at, &r)),
            report_kind::PROFILE => stats
                .profile
                .get()
                .map(|(at, r)| json::profile_json(at, &r)),
            report_kind::MEMORY => {
                let handle = self.handle.get().ok_or_else(Error::wrong_phase)?;
                let (latest, due) = stats.memory.ask(soulshale_platform::time::now());
                if let Some(gathering) = due {
                    handle.run_global(move |server| memory_report::gather(server, gathering));
                }
                latest
            }
            _ => return Err(Error::invalid("unknown report kind")),
        }
        .ok_or_else(|| Error::not_found("there is no such report yet"))
    }
}

impl PluginLevel for ServerWorld {
    fn plugin_frame(&self) -> Arc<dyn PluginFrame> {
        Arc::clone(ServerWorld::frame(self)) as Arc<dyn PluginFrame>
    }

    fn ports(&self) -> Result<&dyn PluginPorts, Status> {
        Ok(self)
    }

    fn ports_mut(&mut self) -> Result<&mut dyn PluginPorts, Status> {
        Ok(self)
    }

    fn in_order(&self, _player: Option<u128>) -> Result<(), Status> {
        Ok(())
    }
}

impl PluginPorts for ServerWorld {
    fn plugin_tickets(&mut self) -> &mut PluginTickets {
        &mut self.plugin_tickets
    }

    fn held_by_plugins(&self) -> &PluginTickets {
        &self.plugin_tickets
    }

    fn held_by_travel(&self) -> usize {
        self.travel_chunks().len()
    }

    fn place_fake(
        &mut self,
        player: &soulshale_plugin_host::FakePlayer,
        here: bool,
    ) -> Result<Option<soulshale_abi::WorldHandle>, soulshale_abi::Status> {
        ServerWorld::place_fake(self, player, here)
    }

    fn remove_fake(&mut self, player: u128) -> Result<(), soulshale_abi::Status> {
        ServerWorld::remove_fake(self, player)
    }

    fn saved_data(&self) -> &SavedDataStore {
        &self.data
    }

    fn save_held(&mut self, last: bool) -> bool {
        ServerWorld::save_held(self, last)
    }

    fn hardcore(&self) -> bool {
        self.players.level.hardcore
    }

    fn set_hardcore(&mut self, on: bool) {
        self.players.level.hardcore = on;
    }

    fn view_distance(&self) -> i32 {
        self.players.view_distance()
    }

    fn set_rule_view_distance(&mut self, distance: u8) {
        ServerWorld::set_rule_view_distance(self, distance);
    }

    fn set_rule_simulation_distance(&mut self, distance: u8) {
        ServerWorld::set_rule_simulation_distance(self, distance);
    }

    fn seen_by(&self, entity: EntityId) -> &[EntityId] {
        ServerWorld::seen_by(self, entity)
    }

    fn viewers_now(&self, entity: EntityId) -> Vec<EntityId> {
        ServerWorld::viewers_now(self, entity)
    }

    fn stop_showing(&mut self, viewer: EntityId, entity: EntityId) {
        ServerWorld::stop_showing(self, viewer, entity);
    }

    fn join_weather(&self) -> Vec<GameEvent> {
        self.survival.join_weather()
    }

    fn set_void_damage(&mut self, damage: VoidDamage) {
        self.survival.void_damage = damage;
    }

    fn mobs(&self) -> &dyn MobPorts {
        &self.mobs
    }

    fn boss_bar_mut(
        &mut self,
        id: EntityId,
        uuid: u128,
        seed: Option<(u128, i32)>,
    ) -> Option<(&mut BossBar, &mut Vec<soulshale_game::survival::Effect>)> {
        let (level, survival, mobs) = self.level_systems();
        let fight = level.dragon_fight.get_mut();
        let bar = match fight.filter(|f| f.dragon_uuid == Some(uuid)) {
            Some(fight) => fight.bar_mut(),
            None => mobs.boss_bar_mut(id, seed)?,
        };
        Some((bar, &mut survival.effects))
    }

    fn after_explosion(&mut self) {
        let frame = Arc::clone(ServerWorld::frame(self));
        let dimension = ServerWorld::dimension(self).to_owned();
        let (level, survival, mobs) = self.level_systems();
        mobs.after_explosion(level, survival, &frame.global, &frame, &dimension);
    }

    fn request_respawn(&mut self, player: u128) -> bool {
        let entities = &ServerWorld::level(self).entities;
        let Some(id) = entities.player_by_uuid(player) else {
            return false;
        };
        let Some(data) = entities.player(id) else {
            return false;
        };
        if data.survival.is_dead_or_dying() {
            self.players.request_respawn(id, true);
        }
        true
    }

    fn refresh_player(&mut self, player: u128, respawn: bool) -> bool {
        let frame = Arc::clone(ServerWorld::frame(self));
        ServerWorld::refresh_player(self, &frame.global, &frame, player, respawn)
    }

    fn reload_player(&mut self, player: u128) -> std::io::Result<bool> {
        let frame = Arc::clone(ServerWorld::frame(self));
        ServerWorld::reload_player(self, &frame.global, player)
            .inspect_err(|e| self.players.store.log_unreadable(player, e))
    }

    fn save_player_data(&mut self, player: u128) -> std::io::Result<bool> {
        let frame = Arc::clone(ServerWorld::frame(self));
        ServerWorld::save_player_data(self, &frame.global, player)
    }

    fn restore_saved(
        &mut self,
        player: u128,
        stack: soulshale_game::item::ItemStack,
        receipt: u128,
    ) -> std::io::Result<bool> {
        let frame = Arc::clone(ServerWorld::frame(self));
        ServerWorld::restore_saved(self, &frame.global, player, &stack, receipt)
    }

    fn save_players(&mut self) {
        self.players.save_all(ServerWorld::level(self));
        self.players.store.request_commit();
    }
}

impl MobPorts for WorldMobs {
    fn boss_bar(&self, id: EntityId) -> Option<&BossBar> {
        WorldMobs::boss_bar(self, id)
    }
}
