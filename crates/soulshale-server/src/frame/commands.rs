//! What command execution reaches of the server ([`CommandFrame`] of the [`Frame`]) and of a
//! world on its owner ([`WorldPorts`] of the [`ServerWorld`]).

use std::borrow::Cow;
use std::sync::Arc;

use soulshale_base::Vec3;
use soulshale_command::error::CommandError;
use soulshale_command::{Args, Parsed, SuggestionsBuilder};
use soulshale_command_exec::syntax::{CommandId, suggest};
use soulshale_command_exec::{
    AfterSave, CommandFrame, CommandSource, Env, LevelPorts, Parts, SourceKind, SurvivalAction,
    UnknownCommand, WorldPorts, WorldTask,
};
use soulshale_game::entities::Entities;
use soulshale_game::hooks::GameHooks as _;
use soulshale_game::level::Level;
use soulshale_nbt::Compound;
use soulshale_protocol::SharedPacket;
use soulshale_protocol::text::Component;
use soulshale_world::entity::EntityId;

use super::Frame;
use crate::survival::WorldSurvival;
use crate::world::{ServerWorld, WorldId};

impl Frame {
    fn link_inventory(&self, level: &Level) {
        let state = &self.global.world;
        if let Some(j) = state.level.writer().journal()
            && let Some(id) = state.dimensions.world(&level.chunks.info().dimension)
        {
            j.link(id.0);
        }
    }
}

impl CommandFrame for Frame {
    fn parts(&self) -> Parts<'_> {
        self.global.parts()
    }

    fn arc(&self) -> Arc<dyn CommandFrame> {
        self.shared()
    }

    fn queue_in_world(&self, world: WorldId, task: WorldTask) -> bool {
        self.run_held(world, move |w: &mut ServerWorld| task(w))
    }

    fn save_all(&self, flush: bool, then: AfterSave) -> bool {
        let Some(handle) = self.handle.get() else {
            return false;
        };
        handle.run_global(move |server| server.save_everything(flush, true, Some(then)));
        true
    }

    fn stop(&self) {
        Frame::stop(self);
    }

    fn take_entity(
        &self,
        level: &mut Level,
        id: EntityId,
        pos: Vec3,
        y_rot: f32,
        x_rot: f32,
        relatives: i32,
    ) -> Option<Compound> {
        let nbt = ServerWorld::take_entity(level, id, pos, y_rot, x_rot, relatives)?;
        self.link_inventory(level);
        Some(nbt)
    }

    fn load_moved(&self, level: &mut Level, nbt: Compound) {
        self.link_inventory(level);
        ServerWorld::load_moved(level, nbt);
    }

    fn lend_left_level(
        &self,
        world: WorldId,
        level: &std::cell::RefCell<&mut Level>,
        f: &mut dyn FnMut(),
    ) {
        crate::world::idle::with_left_level(world.index(), level, f);
    }

    fn english(&self, text: &Component) -> String {
        self.global.edge.english(text)
    }

    fn console_text(&self, text: &Component) -> String {
        self.global.edge.console_text(text)
    }

    fn broadcasts_to_ops(&self, kind: &SourceKind) -> bool {
        match kind {
            SourceKind::Console => self.global.edge.broadcast_console_to_ops,
            SourceKind::Rcon(_) => self.global.edge.broadcast_rcon_to_ops,
            _ => false,
        }
    }

    fn broadcast_chat(
        &self,
        message: &soulshale_game::player::ChatMessage,
        chat_type: &soulshale_protocol::chat::ChatTypeBound,
        log_key: &str,
    ) {
        crate::chat::broadcast_chat(&self.global, message, chat_type, log_key);
    }

    fn broadcast_border(&self, entities: &Entities, packet: &Arc<SharedPacket>) {
        crate::border::broadcast_border_shared(&self.global, entities, packet);
    }

    fn wants_event(&self, kind: u32) -> bool {
        self.global.plugin.plugins.wants(kind)
    }

    fn fire_event(
        &self,
        world: WorldId,
        level: Option<&Level>,
        event: &mut soulshale_game::hooks::Event,
    ) {
        match level {
            Some(level) => crate::plugins::fire_in(&self.global, world, level, event),
            None => crate::plugins::fire_detached(&self.global, world, event),
        }
    }

    fn game_mode_change(
        &self,
        at: Option<(&Level, WorldId)>,
        player: u128,
        from: soulshale_config::GameMode,
        to: soulshale_config::GameMode,
    ) -> bool {
        let Some((level, world)) = at else {
            return crate::plugins::game_mode_change(self, None, player, from, to);
        };
        let hooks = crate::plugins::hooks_of_world(&self.global, world);
        let mut view = hooks.view(soulshale_game::hooks::HookWorld::of(level));
        crate::plugins::game_mode_change(self, Some(&mut view), player, from, to)
    }

    fn spawn_change(
        &self,
        (world, level): (WorldId, &Level),
        player: u128,
        change: &mut soulshale_game::hooks::SpawnChange,
    ) -> bool {
        let hooks = crate::plugins::hooks_of_world(&self.global, world);
        hooks.spawn_change(soulshale_game::hooks::HookWorld::of(level), player, change)
    }

    fn player_kick(
        &self,
        (world, level): (WorldId, Option<&mut Level>),
        player: u128,
        reason: Component,
        cause: u32,
    ) -> Option<Component> {
        let host = &self.global.plugin.plugins;
        let kick = |view: Option<&mut dyn soulshale_plugin_host::api::World>| {
            let at = (
                u32::from(world.0),
                soulshale_plugin_host::EventWorlds::Own(view),
            );
            crate::plugins::player_kick(host, at, player, reason, cause)
        };
        let Some(level) = level else {
            return kick(None);
        };
        let hooks = crate::plugins::hooks_of_world(&self.global, world);
        let call = crate::plugins::CommandCall::new(self, None);
        let mut view = hooks.command_view(level, &call);
        kick(Some(&mut view))
    }

    fn unknown_command(
        &self,
        at: Option<(&Level, WorldId)>,
        from: (Option<u128>, u64),
        command: &str,
        message: &Component,
    ) -> UnknownCommand {
        let Some((level, world)) = at else {
            return crate::plugins::unknown_command(self, None, from, command, message);
        };
        let hooks = crate::plugins::hooks_of_world(&self.global, world);
        let mut view = hooks.view(soulshale_game::hooks::HookWorld::of(level));
        crate::plugins::unknown_command(self, Some(&mut view), from, command, message)
    }

    fn server_command<'a>(
        &self,
        sender: u32,
        from: (&str, u64),
        typed: bool,
        command: &'a str,
    ) -> Option<(Cow<'a, str>, bool)> {
        crate::plugins::server_command(self, sender, from, typed, command)
    }

    fn block_command<'a>(
        &self,
        (level, world): (&Level, WorldId),
        (pos, minecart): (soulshale_base::Vec3, u128),
        command: &'a str,
    ) -> Option<(Cow<'a, str>, bool)> {
        if !self
            .global
            .plugin
            .plugins
            .wants(soulshale_abi::events::event::BLOCK_COMMAND)
        {
            return Some((Cow::Borrowed(command), false));
        }
        let hooks = crate::plugins::hooks_of_world(&self.global, world);
        let mut view = hooks.view(soulshale_game::hooks::HookWorld::of(level));
        let at = [pos.x, pos.y, pos.z];
        crate::plugins::block_command(self, (&mut view, world), (at, minecart), command)
    }

    fn command_message(
        &self,
        (level, world): (&Level, WorldId),
        player: Option<u128>,
        message: &Component,
    ) -> Option<Component> {
        let hooks = crate::plugins::hooks_of_world(&self.global, world);
        let mut view = hooks.view(soulshale_game::hooks::HookWorld::of(level));
        crate::plugins::command_message(self, &mut view, player, message)
    }

    fn player_command(
        &self,
        level: &Level,
        world: WorldId,
        player: u128,
        name: &str,
        command: &str,
    ) -> soulshale_plugin_host::TextDecision {
        let hooks = crate::plugins::hooks_of_world(&self.global, world);
        let mut view = hooks.view(soulshale_game::hooks::HookWorld::of(level));
        self.global.plugin.plugins.player_command(
            soulshale_plugin_host::EventWorlds::Own(Some(&mut view)),
            player,
            name,
            command,
        )
    }

    fn manages_sandbox(&self, command: u64) -> bool {
        self.global.plugin.plugins.manages_sandbox(command)
    }

    fn plugin_command(
        &self,
        env: &mut Env<'_>,
        source: &CommandSource,
        command: u64,
        input: &str,
        args: &[soulshale_plugin_host::Arg],
    ) -> Option<i32> {
        let hooks = crate::plugins::hooks_of_world(&self.global, env.world);
        let call = crate::plugins::CommandCall::new(self, Some((source, env.others)));
        let mut view = hooks.command_view(env.level, &call);
        let sender = source.plugin_sender();
        self.global
            .plugin
            .plugins
            .execute_command(command, &sender, input, args, Some(&mut view))
    }

    fn has_permission(
        &self,
        player: u128,
        node: &str,
        operator: bool,
        at: Option<soulshale_plugin_host::Location>,
    ) -> bool {
        self.global
            .plugin
            .plugins
            .has_permission_at(player, node, operator, at)
    }

    fn permission_answer(
        &self,
        player: u128,
        node: &str,
        operator: bool,
        at: Option<soulshale_plugin_host::Location>,
    ) -> Option<bool> {
        self.global
            .plugin
            .plugins
            .permission_answer_at(player, node, operator, at)
    }

    fn async_suggestions(&self) -> bool {
        self.global.plugin.plugins.async_suggestions()
    }

    fn run_in_background(&self, job: Box<dyn FnOnce() + Send>) {
        self.global.plugin.plugins.run_in_background(job);
    }

    fn tab_complete(
        &self,
        player: u128,
        line: &str,
        start: &mut u32,
        texts: &[&str],
    ) -> Option<Result<Option<String>, ()>> {
        self.global
            .plugin
            .plugins
            .tab_complete(player, line, start, texts)
    }

    fn record_command(&self, origin: &str, line: &str) {
        self.global.diagnostics.session.server_command(origin, line);
    }

    fn players_read_elsewhere(&self) -> bool {
        // The tests publish the players themselves, without a listening plugin.
        cfg!(test) || self.global.plugin.plugins.listens()
    }

    fn player_changed(&self, level: &Level, world: WorldId, player: Option<u128>) {
        crate::world::republish(level, (&self.global, world), player);
    }

    fn count_intervention(&self) {
        self.global
            .diagnostics
            .own_interventions
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    fn run_server_command(
        &self,
        parsed: &Parsed<CommandId>,
        source: &CommandSource,
        env: &mut Env<'_>,
    ) -> Result<i32, CommandError> {
        use crate::commands::plugins_cmd;
        match parsed.command {
            CommandId::Soulshale(op) => {
                crate::commands::soulshale_cmd::run(op, parsed, source, env, self)
            }
            CommandId::Plugins => Ok(plugins_cmd::plugins(source, &self.global)),
            CommandId::BukkitVersion => Ok(plugins_cmd::version(
                parsed.args.string("plugin").map(String::as_str),
                source,
                &self.global,
            )),
            _ => Err(CommandError::new("command.unknown.command", vec![])),
        }
    }

    fn suggest_server(
        &self,
        provider: &str,
        source: &CommandSource,
        args: &Args,
        builder: &mut SuggestionsBuilder<'_>,
    ) -> bool {
        use crate::commands::{
            backup_cmd, config_cmd, plugin_manager, plugin_switch, plugins_cmd, schedule_cmd,
        };
        if provider.starts_with(soulshale_plugin_host::SUGGEST_PREFIX) {
            let input = builder.input().to_owned();
            let args = soulshale_command_exec::dispatch::plugin_args(None, source, args, &input)
                .unwrap_or_default();
            let suggested = self.global.plugin.plugins.suggest_with_rotation(
                provider,
                &source.plugin_sender(),
                &args,
                builder.remaining(),
                Some(source.rot),
            );
            // `createOffset`: the provider's suggestions replace from where it said they begin.
            let mut from = builder.offset(builder.start().saturating_add(suggested.start));
            if suggested.show_all {
                for text in suggested.list {
                    from.suggest(text);
                }
            } else {
                from.suggest_values_or_ids(suggested.list.iter().map(String::as_str));
            }
            builder.add(from);
            return true;
        }
        if provider.starts_with("soulshale.config.") {
            config_cmd::suggest(provider, &self.global, builder);
            return true;
        }
        let frame = self.shared();
        let names = match provider {
            suggest::PLUGINS => plugins_cmd::names(&self.global),
            suggest::PLUGINS_OFF => plugin_switch::names(&self.global, true),
            suggest::PLUGINS_ON => plugin_switch::names(&self.global, false),
            suggest::PLUGIN_FILES => plugin_manager::files(&self.global),
            suggest::SOULSHALE_BACKUPS => backup_cmd::names(&frame),
            suggest::SOULSHALE_SCHEDULE_TASKS => schedule_cmd::names(&frame),
            suggest::SOULSHALE_SCHEDULE_WHEN => schedule_cmd::when_examples(false),
            suggest::SOULSHALE_SCHEDULE_WHEN_QUOTED => schedule_cmd::when_examples(true),
            _ => return false,
        };
        builder.suggest_matching(names.iter().map(String::as_str));
        true
    }

    fn reload_packs(&self, ids: &[String], source: &CommandSource, cause: u32) {
        crate::packs::reload(&self.global, &self.shared(), ids, source, cause);
    }

    fn with_survival(&self, level: &mut Level, dimension: &str, action: SurvivalAction<'_>) {
        WorldSurvival::with_entities(
            level,
            &self.global,
            &self.shared(),
            dimension,
            |level, entities, env, cx| action(level, entities, env, cx),
        );
    }

    fn settle_explosion(&self, level: &mut Level, dimension: &str) {
        WorldSurvival::settle_explosion(level, &self.global, &self.shared(), dimension);
    }

    fn hurt_player(
        &self,
        level: &mut Level,
        dimension: &str,
        id: EntityId,
        source: soulshale_game::survival::DamageSource,
        amount: f32,
    ) -> bool {
        WorldSurvival::hurt(
            level,
            &self.global,
            &self.shared(),
            dimension,
            id,
            source,
            amount,
        )
    }

    fn kill_player(&self, level: &mut Level, dimension: &str, id: EntityId) {
        WorldSurvival::kill(level, &self.global, &self.shared(), dimension, id);
    }

    fn settle_advancements(&self, env: &mut Env<'_>, dimension: &str) {
        crate::progress::settle(&self.global, env, dimension);
    }

    fn grant_rewards(&self, env: &mut Env<'_>, id: EntityId) {
        crate::progress::rewards_now(&self.global, env, id);
    }

    fn loot(&self) -> &dyn soulshale_game::loot::LootAccess {
        &*self.global
    }

    fn loot_access(&self) -> Arc<dyn soulshale_game::loot::LootAccess> {
        Arc::new(crate::progress::ServerLootAccess::new(&self.global))
    }
}

impl LevelPorts for ServerWorld {
    fn id(&self) -> WorldId {
        ServerWorld::id(self)
    }

    fn dimension(&self) -> &str {
        ServerWorld::dimension(self)
    }

    fn level(&self) -> &Level {
        ServerWorld::level(self)
    }

    fn level_mut(&mut self) -> &mut Level {
        ServerWorld::level_mut(self)
    }

    fn frame(&self) -> &dyn CommandFrame {
        &**ServerWorld::frame(self)
    }

    fn level_and_frame(&mut self) -> (&mut Level, &dyn CommandFrame) {
        let (level, frame) = ServerWorld::level_and_frame(self);
        (level, &**frame)
    }
}

impl WorldPorts for ServerWorld {
    fn idle(&mut self, f: &mut dyn FnMut(&dyn CommandFrame)) {
        let frame = Arc::clone(ServerWorld::frame(self));
        crate::plugins::holding(&frame.global, self, || f(&*frame));
    }

    fn set_spawn(&mut self, at: Vec3, yaw: f32) {
        self.players.level.spawn = (at, yaw);
    }

    fn pair_added(&mut self) {
        let frame = Arc::clone(ServerWorld::frame(self));
        ServerWorld::pair_added(self, &frame.global, &frame);
    }

    fn teleport_to_world(
        &mut self,
        uuid: u128,
        world: WorldId,
        pos: Vec3,
        rotation: Option<(f32, f32)>,
        relatives: i32,
        cause: Option<u32>,
    ) {
        let frame = Arc::clone(ServerWorld::frame(self));
        ServerWorld::teleport_to_world(
            self,
            &frame.global,
            &frame,
            uuid,
            world,
            pos,
            rotation,
            relatives,
            cause,
        );
    }

    fn send_stack(
        &mut self,
        uuid: u128,
        world: WorldId,
        pos: Vec3,
        rotation: (f32, f32),
        relatives: i32,
    ) -> bool {
        ServerWorld::send_stack(self, uuid, world, pos, rotation, relatives)
    }
}
