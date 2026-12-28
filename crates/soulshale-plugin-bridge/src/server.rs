//! `soulshale.server` for plugins: tick statistics, the server list's message, messages
//! to everyone and the access lists, as `/op`, `/whitelist`, `/ban` and `/ban-ip` change them.

use std::mem::offset_of;

use soulshale_abi::server::{
    AccessEntry, PlannedRestart, ServerStats, TickWindowStats, access_list, server_setting,
    tick_flag,
};
use soulshale_abi::{Str, Uuid as AbiUuid, WorldHandle, status};
use soulshale_command_exec::bans::{self, BanChange};
use soulshale_command_exec::exec;
use soulshale_plugin_host::Text;
use soulshale_plugin_host::api::{Caller, Error, Result, ServerGlobal};
use soulshale_protocol::text::Component;

use super::{Services, component};
use crate::PluginFrame;
use crate::access::{Ban, IpBan, UserBan, canonical_ip};
use crate::player_list::Uuid;

/// Whether a player (or address) is on an access list.
pub(super) fn access_get(
    global: &dyn PluginFrame,
    list: u32,
    player: u128,
    name: &str,
) -> Result<bool> {
    let access = &global.parts().roster.access;
    match list {
        access_list::OPERATOR => Ok(access.op_level(player).is_some()),
        access_list::WHITELIST => Ok(access.is_whitelisted(player)),
        access_list::BAN => Ok(access.is_banned(player)),
        access_list::IP_BAN => Ok(access.is_ip_banned(name)),
        access_list::WHITELIST_ON => Ok(access.whitelist_enabled()),
        _ => Err(Error::invalid("unknown access list")),
    }
}

/// The ban an entry of a ban list asks for.
fn ban_from(entry: &AccessEntry) -> Result<Ban> {
    let reason = super::field_str(entry, entry.reason)?;
    let reason = (!reason.is_empty()).then(|| reason.to_owned());
    // The record of server 1.16 and older ends before `expires`.
    if (entry.size as usize) < offset_of!(AccessEntry, created) {
        return Ok(Ban::now("Server", reason));
    }
    let source = match super::field_str(entry, entry.source)? {
        "" => "Server",
        source => source,
    };
    let mut ban = Ban::now(source, reason);
    if entry.expires != 0 {
        let expires = Ban::expiry(entry.expires);
        ban.expires = Some(expires.ok_or_else(|| Error::invalid("no time a ban can end"))?);
    }
    // The record of server 1.17 ends before `created`.
    if (entry.size as usize) >= size_of::<AccessEntry>() && entry.created != 0 {
        let created = Ban::expiry(entry.created);
        ban.created = created.ok_or_else(|| Error::invalid("no time a ban can be made"))?;
    }
    Ok(ban)
}

/// Adds an entry to an access list or removes it; whether the list changed. `quiet`: nobody is
/// kicked and the whitelist's events are not fired.
fn access_set(
    global: &std::sync::Arc<dyn PluginFrame>,
    entry: &AccessEntry,
    add: bool,
    quiet: bool,
) -> Result<bool> {
    let access = &global.parts().roster.access;
    let place = (soulshale_server_state::WorldId(0), None);
    let change_bans = |change| bans::change_bans(access, &**global, place, change);
    let (list, player) = (entry.list, entry.player.to_u128());
    let name = super::field_str(entry, entry.name)?;
    let changed = match (list, add) {
        (access_list::OPERATOR, true) => access.op(player, name),
        (access_list::OPERATOR, false) => access.deop(player),
        (access_list::WHITELIST, true) if quiet => access.whitelist_add(player, name),
        (access_list::WHITELIST, false) if quiet => access.whitelist_remove(player),
        (access_list::WHITELIST, add) => {
            exec::change_whitelist(&global.parts(), &**global, place, (player, name), add)
        }
        (access_list::BAN, true) => {
            let ban = ban_from(entry)?;
            let kicks = !quiet && !ban.expired();
            change_bans(BanChange::Ban(UserBan {
                uuid: Uuid(player),
                name: name.to_owned(),
                ban,
            }));
            if kicks && let Some((sink, _)) = global.parts().roster.players.connection(Uuid(player))
            {
                sink.kick(Component::translatable(
                    "multiplayer.disconnect.banned",
                    vec![],
                ));
            }
            true
        }
        (access_list::BAN, false) => change_bans(BanChange::Pardon(player)),
        (access_list::IP_BAN, true) => {
            let ip = canonical_ip(name);
            if ip.parse::<std::net::IpAddr>().is_err() {
                return Err(Error::invalid("not an IP address"));
            }
            let ban = ban_from(entry)?;
            let kicks = !quiet && !ban.expired();
            change_bans(BanChange::BanIp(IpBan {
                ip: ip.clone(),
                ban,
            }));
            for p in global
                .parts()
                .roster
                .players
                .snapshot()
                .iter()
                .filter(|p| kicks && canonical_ip(&p.ip) == ip)
            {
                p.sink.kick(Component::translatable(
                    "multiplayer.disconnect.ip_banned",
                    vec![],
                ));
            }
            true
        }
        (access_list::IP_BAN, false) => change_bans(BanChange::PardonIp(name)),
        (access_list::WHITELIST_ON, on) => {
            let changed = access.whitelist_enabled() != on;
            if quiet {
                access.set_whitelist_enabled(on);
            } else {
                exec::switch_whitelist(&global.parts(), &**global, place, on);
            }
            changed
        }
        _ => return Err(Error::invalid("unknown access list")),
    };
    if list == access_list::OPERATOR && changed {
        soulshale_command_exec::permissions_changed(&global.parts(), &**global, player);
    }
    let unlisted = if add {
        access_list::WHITELIST_ON
    } else {
        access_list::WHITELIST
    };
    if list == unlisted && !quiet {
        exec::kick_unlisted(&global.parts(), &**global, None);
    }
    Ok(changed)
}

impl Services {
    fn change_access(&self, entry: &AccessEntry, add: bool, quiet: bool) -> Result<()> {
        access_set(&self.live()?, entry, add, quiet).map(drop)
    }
}

impl ServerGlobal for Services {
    fn stats(&self, _caller: &Caller<'_>) -> Result<ServerStats> {
        let global = self.live()?;
        let (tick, nanos) = {
            let times = global
                .parts()
                .ticking
                .tick_times
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (times.ticks(), times.average_nanos())
        };
        let tick_rate = f64::from(global.parts().ticking.tick_rate().tick_rate());
        #[allow(
            clippy::cast_precision_loss,
            reason = "nanoseconds per tick fit a double"
        )]
        let mspt = nanos as f64 / 1e6;
        let tps = if mspt > 0.0 {
            (1000.0 / mspt).min(tick_rate)
        } else {
            tick_rate
        };
        Ok(ServerStats {
            size: soulshale_abi::size_of::<ServerStats>(),
            tick,
            mspt,
            tps,
            tick_rate,
            online: u32::try_from(global.parts().roster.players.count()).unwrap_or(u32::MAX),
            max_players: u32::try_from(global.parts().roster.players.max_players())
                .unwrap_or(u32::MAX),
        })
    }

    fn motd(&self, _caller: &Caller<'_>) -> Result<String> {
        Ok(self.live()?.motd().as_ref().clone())
    }

    fn set_motd(&self, _caller: &Caller<'_>, motd: Text<'_>) -> Result<()> {
        if self.live()?.set_motd(component(motd)) {
            Ok(())
        } else {
            Err(Error::invalid(
                "the message of the day is too long: clients read at most 32767 characters of \
                 the server list answer, the icon included",
            ))
        }
    }

    fn broadcast(&self, _caller: &Caller<'_>, message: Text<'_>) -> Result<()> {
        let global = self.live()?;
        let content = component(message);
        log::info!("{}", global.console_text(&content));
        global
            .parts()
            .roster
            .players
            .broadcast_system(content, false, None);
        Ok(())
    }

    fn access_set(&self, _caller: &Caller<'_>, entry: &AccessEntry, add: bool) -> Result<()> {
        self.change_access(entry, add, false)
    }

    fn access_write(&self, _caller: &Caller<'_>, entry: &AccessEntry, add: bool) -> Result<()> {
        self.change_access(entry, add, true)
    }

    fn access_get(
        &self,
        _caller: &Caller<'_>,
        list: u32,
        player: AbiUuid,
        name: &str,
    ) -> Result<bool> {
        access_get(&*self.live()?, list, player.to_u128(), name)
    }

    fn access_list(
        &self,
        _caller: &Caller<'_>,
        list: u32,
        out: &mut dyn FnMut(&AbiUuid),
    ) -> Result<()> {
        let global = self.live()?;
        let access = &global.parts().roster.access;
        let players: Vec<u128> = match list {
            access_list::OPERATOR => access.ops().iter().map(|o| o.uuid.0).collect(),
            access_list::WHITELIST => access.whitelisted(),
            access_list::BAN => {
                let bans = access.bans();
                let running = bans.iter().filter(|b| !b.ban.expired());
                running.map(|b| b.uuid.0).collect()
            }
            _ => {
                return Err(Error::new(
                    status::INVALID_ARGUMENT,
                    "the list has no players",
                ));
            }
        };
        for player in players {
            out(&AbiUuid::from_u128(player));
        }
        Ok(())
    }

    fn ban_entries(
        &self,
        _caller: &Caller<'_>,
        list: u32,
        out: &mut dyn FnMut(&Str),
    ) -> Result<()> {
        let ip = match list {
            access_list::BAN => false,
            access_list::IP_BAN => true,
            _ => return Err(Error::invalid("not a ban list")),
        };
        let entries = self.live()?.parts().roster.access.ban_entries(ip);
        for entry in entries {
            out(&Str::new(&entry.to_string()));
        }
        Ok(())
    }

    fn utc_offset(&self, _caller: &Caller<'_>, unix_ms: i64) -> Result<i32> {
        self.live()?
            .utc_offset(unix_ms)
            .ok_or_else(|| Error::invalid("the time is out of range"))
    }

    fn idle_timeout(&self, _caller: &Caller<'_>) -> Result<i32> {
        Ok(self.live()?.parts().roster.access.idle_timeout())
    }

    fn default_game_mode(&self, _caller: &Caller<'_>) -> Result<i32> {
        Ok(self.live()?.parts().world.level.default_game_type())
    }

    fn request_sprint(&self, _caller: &Caller<'_>, ticks: i32) -> Result<bool> {
        let ticks = u64::try_from(ticks)
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| Error::invalid("sprint duration must be positive"))?;
        let global = self.live()?;
        let parts = global.parts();
        let interrupted = parts.ticking.tick_rate().request_sprint(ticks);
        let (state, _) = parts.ticking.packets();
        parts.roster.players.broadcast(&state, None);
        Ok(interrupted)
    }

    fn tick_state(&self, _caller: &Caller<'_>) -> Result<u32> {
        let global = self.live()?;
        let rate = global.parts().ticking.tick_rate();
        let flag = |on: bool, bit: u32| if on { bit } else { 0 };
        Ok(flag(rate.is_frozen(), tick_flag::FROZEN)
            | flag(rate.is_sprinting(), tick_flag::SPRINTING)
            | flag(rate.is_stepping(), tick_flag::STEPPING)
            | flag(
                global
                    .plugin()
                    .paused
                    .load(std::sync::atomic::Ordering::Relaxed),
                tick_flag::PAUSED,
            )
            | flag(global.plugin().proxy_enabled, tick_flag::PROXY_ENABLED))
    }

    fn set_pause_allowed(&self, caller: &Caller<'_>, allowed: bool) -> Result<()> {
        self.live()?
            .parts()
            .ticking
            .tick_rate()
            .set_pause_allowed(caller.id(), allowed);
        Ok(())
    }

    fn save_players(&self, _caller: &Caller<'_>) -> Result<()> {
        let global = self.live()?;
        for index in global.parts().world.dimensions.worlds().map(|w| w.0) {
            self.live()?
                .run_in_world(soulshale_server_state::WorldId(index), |w| {
                    w.save_players();
                });
        }
        Ok(())
    }

    fn whitelist_enforced(&self, _caller: &Caller<'_>) -> Result<bool> {
        Ok(self.live()?.parts().roster.access.enforce_whitelist())
    }

    fn set_whitelist_enforced(&self, _caller: &Caller<'_>, enforced: bool) -> Result<()> {
        let global = self.live()?;
        let access = &global.parts().roster.access;
        access.set_enforce_whitelist(enforced, false);
        exec::kick_unlisted(&global.parts(), &*global, None);
        Ok(())
    }

    fn set_setting(&self, _caller: &Caller<'_>, setting: u32, value: i32) -> Result<()> {
        let global = self.live()?;
        let parts = global.parts();
        let access = &parts.roster.access;
        match setting {
            server_setting::WHITELIST => access.set_whitelist_enabled(value != 0),
            server_setting::WHITELIST_ENFORCED => access.set_enforce_whitelist(value != 0, true),
            server_setting::IDLE_TIMEOUT => access.set_idle_timeout(value),
            server_setting::MAX_PLAYERS => {
                let max = usize::try_from(value)
                    .map_err(|_| Error::invalid("the maximum is negative"))?;
                if parts.roster.players.max_players() == max {
                    return Ok(());
                }
                parts.roster.players.set_max_players(max);
                access.write_property("max-players", &value.to_string());
            }
            server_setting::DEFAULT_GAME_MODE => {
                if !(0..=3).contains(&value) {
                    return Err(Error::invalid("unknown game mode"));
                }
                parts.world.level.set_default_game_type(value);
            }
            _ => return Err(Error::invalid("unknown setting")),
        }
        Ok(())
    }

    fn reload_whitelist(&self, _caller: &Caller<'_>) -> Result<()> {
        self.live()?.parts().roster.access.reload_whitelist();
        Ok(())
    }

    fn spawn_protection(&self, _caller: &Caller<'_>) -> Result<i32> {
        Ok(self
            .live()?
            .parts()
            .world
            .spawn_protection
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn set_spawn_protection(&self, _caller: &Caller<'_>, radius: i32) -> Result<()> {
        if radius < 0 {
            return Err(Error::invalid("the radius is negative"));
        }
        self.live()?
            .parts()
            .world
            .spawn_protection
            .store(radius, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    fn respawn_world(&self, _caller: &Caller<'_>) -> Result<WorldHandle> {
        let global = self.live()?;
        // `MinecraftServer.findRespawnDimension`: the respawn data's world when it is loaded.
        let world = global
            .parts()
            .world
            .level
            .spawn()
            .and_then(|s| global.parts().world.dimensions.world(&s.dimension))
            .unwrap_or(soulshale_server_state::WorldId(0));
        super::owners::handle_of(&*global, u32::from(world.0))
            .ok_or_else(|| Error::not_found("the world is not loaded"))
    }

    fn maintenance(&self, _caller: &Caller<'_>) -> Result<bool> {
        Ok(false)
    }

    fn set_maintenance(&self, _caller: &Caller<'_>, _on: bool, _reason: &str) -> Result<()> {
        Err(Error::unsupported())
    }

    fn schedule_restart(&self, caller: &Caller<'_>, seconds: u32, reason: &str) -> Result<()> {
        self.not_blocked(*caller, "soulshale restart")?;
        running(
            self.live()?
                .schedule_restart(u64::from(seconds), reason.to_owned()),
        )
    }

    fn cancel_restart(&self, _caller: &Caller<'_>) -> Result<bool> {
        let frame = self.live()?;
        let scheduled = frame.planned_restart().is_some_and(|plan| !plan.running);
        running(frame.cancel_restart())?;
        Ok(scheduled)
    }

    fn show_on_console(&self, caller: &Caller<'_>, text: &str, log: &str) -> Result<()> {
        soulshale_plugin_host::server_log::show(caller, text, log)
    }

    fn planned_restart(
        &self,
        _caller: &Caller<'_>,
        out: &mut dyn FnMut(&PlannedRestart),
    ) -> Result<()> {
        if let Some(plan) = self.live()?.planned_restart() {
            out(&PlannedRestart {
                size: soulshale_abi::size_of::<PlannedRestart>(),
                seconds: u32::try_from(plan.seconds).unwrap_or(u32::MAX),
                running: plan.running.into(),
                reason: Str::new(&plan.reason),
            });
        }
        Ok(())
    }

    fn start_backup(&self, caller: &Caller<'_>) -> Result<()> {
        self.not_blocked(*caller, "soulshale backup now")?;
        running(self.live()?.start_backup())
    }

    fn start_pregen(
        &self,
        caller: &Caller<'_>,
        world: WorldHandle,
        center_x: i32,
        center_z: i32,
        radius: i32,
    ) -> Result<()> {
        self.not_blocked(*caller, "soulshale pregen start")?;
        let global = self.live()?;
        let world = super::owners::world_of(&*global, world)
            .ok_or_else(|| Error::not_found("the world is not loaded"))?;
        global.start_pregen(world, (center_x, center_z), radius)
    }

    fn cancel_pregen(&self, _caller: &Caller<'_>, world: WorldHandle) -> Result<bool> {
        let global = self.live()?;
        let world = super::owners::world_of(&*global, world)
            .ok_or_else(|| Error::not_found("the world is not loaded"))?;
        Ok(self.live()?.cancel_pregen(world))
    }

    fn tick_window(
        &self,
        _caller: &Caller<'_>,
        ticks: u32,
        percentile: f64,
    ) -> Result<TickWindowStats> {
        if !(0.0..=1.0).contains(&percentile) {
            return Err(Error::invalid("percentile outside 0 to 1"));
        }
        let ticks = usize::try_from(ticks).unwrap_or(usize::MAX);
        let window = self
            .live()?
            .parts()
            .ticking
            .tick_times
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .window_at(ticks, percentile);
        let (w, at) = window.unwrap_or_default();
        let stats = TickWindowStats {
            size: soulshale_abi::size_of::<TickWindowStats>(),
            ticks: u32::try_from(w.ticks).unwrap_or(u32::MAX),
            tps: w.tps,
            mean: w.mean,
            median: w.p50,
            p95: w.p95,
            min: w.min,
            max: w.max,
            percentile: at,
        };
        Ok(stats)
    }

    fn tick_times(&self, _caller: &Caller<'_>, out: &mut dyn FnMut(&i64)) -> Result<()> {
        let samples = *self
            .live()?
            .parts()
            .ticking
            .tick_times
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .samples();
        for nanos in samples {
            out(&i64::try_from(nanos).unwrap_or(i64::MAX));
        }
        Ok(())
    }

    fn set_max_players(&self, _caller: &Caller<'_>, max: i32) -> Result<()> {
        let max = usize::try_from(max).map_err(|_| Error::invalid("the maximum is negative"))?;
        self.live()?.parts().roster.players.set_max_players(max);
        Ok(())
    }

    fn set_pause_when_empty(&self, _caller: &Caller<'_>, seconds: i32) -> Result<()> {
        self.live()?
            .parts()
            .ticking
            .pause_when_empty
            .store(seconds, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    fn pause_when_empty(&self, _caller: &Caller<'_>) -> Result<i32> {
        Ok(self
            .live()?
            .parts()
            .ticking
            .pause_when_empty
            .load(std::sync::atomic::Ordering::Relaxed))
    }

    fn set_respawn_world(&self, _caller: &Caller<'_>, world: WorldHandle) -> Result<()> {
        let global = self.live()?;
        let id = super::owners::world_of(&*global, world)
            .ok_or_else(|| Error::not_found("the world is not loaded"))?;
        let dimension = global
            .parts()
            .world
            .dimensions
            .name_or_overworld(id)
            .to_owned();
        let shared = std::sync::Arc::clone(&global);
        // The respawn data moves to the world's own spawn (`setRespawnData` with its position).
        self.live()?.run_in_world(id, move |w| {
            let Some(spawn) = super::block_spawn::spawn(
                w.level(),
                Some(shared.parts().world.level.spawn_reader()),
            ) else {
                return;
            };
            let [x, y, z] = spawn.pos;
            #[allow(
                clippy::cast_possible_truncation,
                reason = "spawn positions are floored block coordinates"
            )]
            let pos = soulshale_base::BlockPos::new(x as i32, y as i32, z as i32);
            soulshale_command_exec::world_cmd::set_respawn(
                &shared.parts(),
                (w.frame(), Some(w.level())),
                &dimension,
                pos,
                spawn.yaw,
                spawn.pitch,
                true,
            );
        });
        Ok(())
    }

    fn update_resources(&self, _caller: &Caller<'_>) -> Result<()> {
        let global = self.live()?;
        let ids = global
            .parts()
            .systems
            .packs
            .repository()
            .selected()
            .to_vec();
        let mut source = soulshale_command_exec::CommandSource::new(
            self.live()?,
            soulshale_command_exec::SourceKind::Server,
            4,
            soulshale_server_state::WorldId(0),
            soulshale_base::Vec3::new(0.0, 0.0, 0.0),
            (0.0, 0.0),
            None,
        );
        source.silent = true;
        global.reload_packs(&ids, &source, soulshale_abi::events::reload_cause::PLUGIN);
        Ok(())
    }

    fn next_entity_id(&self, _caller: &Caller<'_>) -> Result<i32> {
        Ok(self.live()?.parts().roster.network_ids.next().0)
    }

    fn frozen_ticks_to_run(&self, _caller: &Caller<'_>) -> Result<i32> {
        let steps = self
            .live()?
            .parts()
            .ticking
            .tick_rate()
            .frozen_ticks_to_run();
        Ok(i32::try_from(steps).unwrap_or(i32::MAX))
    }

    fn start_lag(&self, caller: &Caller<'_>, seconds: u32) -> Result<u64> {
        if !(1..=300).contains(&seconds) {
            return Err(Error::invalid("a measurement takes 1 to 300 seconds"));
        }
        self.not_blocked(*caller, "soulshale lag")?;
        self.live()?.start_lag(seconds)
    }

    fn report(&self, _caller: &Caller<'_>, kind: u32) -> Result<String> {
        self.live()?.report(kind)
    }
}

impl Services {
    /// `DENIED` when `commands.blocked` has `command`, which does the same as the call.
    pub(super) fn not_blocked(&self, caller: Caller<'_>, command: &str) -> Result<()> {
        let frame = self.live()?;
        let systems = frame.parts().systems;
        let commands = systems.commands();
        let blocked = soulshale_command_exec::blocked_by(&commands, command, &systems.blocked);
        let Some(entry) = blocked else {
            return Ok(());
        };
        log::warn!(
            "[{}] may not do what /{command} does: commands.blocked has {entry:?}",
            caller.id()
        );
        Err(Error::new(
            status::DENIED,
            format!("/{command} is blocked on this server (commands.blocked: {entry:?})"),
        ))
    }
}

/// `WRONG_PHASE` when the server did not take the work (it is not running).
fn running(taken: bool) -> Result<()> {
    if taken {
        Ok(())
    } else {
        Err(Error::new(status::WRONG_PHASE, "the server is not running"))
    }
}
