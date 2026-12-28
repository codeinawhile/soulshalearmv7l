//! The tick of a world at rest: nobody is in it, nothing is loaded and nothing waits, so only
//! its clocks move (game time, weather, the raids' counter). Every other phase of
//! [`ServerWorld::tick`] would find nothing to do; a server with hundreds of worlds spent most of
//! its tick finding that out.

use soulshale_abi::events::event;
use soulshale_game::mob::FightSlot;

use super::{ServerWorld, TickContext, WorldId};
use crate::global::Global;

/// Ticks a world at rest takes between two whole ones, which do the housekeeping nobody waits
/// for.
const RESTED_TICKS: u8 = 19;

impl ServerWorld {
    /// Whether this tick only moves the clocks: the last whole tick left the world at rest, and
    /// it still is. No plugin hears of such a tick, so it may run on any thread that has the
    /// world.
    pub(super) fn rests(&self, ctx: &TickContext<'_>) -> bool {
        self.rested_ticks > 0
            && ctx.runs_normally
            && !self.releases_next()
            && self.at_rest(ctx.global)
            && !self.survival.weather_event_next(&self.level, ctx.global)
    }

    /// The world took a whole tick: whether the next ones may be short.
    pub(super) fn note_rest(&mut self, global: &Global) {
        self.rested_ticks = if self.at_rest(global) {
            RESTED_TICKS
        } else {
            0
        };
    }

    /// Whether the last whole tick left the world at rest.
    pub(crate) fn is_resting(&self) -> bool {
        self.rested_ticks > 0
    }

    fn at_rest(&self, global: &Global) -> bool {
        // The overworld runs the functions, the shared clocks and the custom spawners.
        self.id != WorldId(0)
            && !self.occupied()
            && self.plugin_tickets.requests.is_empty()
            && self.departures.is_empty()
            && self.portal_tickets.is_empty()
            && self.pearl_tickets.is_empty()
            && self.deferred_trees.is_empty()
            && self.player_tickets.is_empty()
            && self.input_time.is_none()
            && self.pregen.is_none()
            && self.profile.is_none()
            // The End's dragon fight counts its own ticks.
            && matches!(self.level.dragon_fight, FightSlot::None)
            && self.regulator.is_calm()
            && self.level.at_rest()
            && !global.diagnostics.stats.profiler.is_active()
            && !global.diagnostics.session.is_on()
            && !global.plugin.plugins.has_world_tasks(self.id.0.into())
    }

    /// The tick of a world that [`Self::rests`], whether it did.
    pub(crate) fn tick_at_rest(&mut self, ctx: &mut TickContext<'_>) -> bool {
        let rests = self.rests(ctx);
        if rests {
            self.rest_tick(ctx);
        }
        rests
    }

    fn rest_tick(&mut self, ctx: &mut TickContext<'_>) {
        self.rested_ticks -= 1;
        self.level.entities.elsewhere.set_tick(ctx.tick);
        self.survival.tick_time = Some(ctx.level_time());
        self.advance_clocks(ctx);
        self.mobs.tick_raids(
            &mut self.level,
            &mut self.survival,
            ctx.global,
            ctx.frame,
            &self.dimension,
        );
        self.level.chunks.rest_tick();
        self.ticks += 1;
        self.mobs.rest_tick();
        self.publish_player_positions(ctx.global);
        self.update_memory(ctx.tick, ctx.global);
        self.report_rules();
        self.pump_until(ctx);
        if let Some(clock) = self.tick_left(ctx.global) {
            clock.rested(ctx.tick);
        }
    }
}

impl crate::survival::WorldSurvival {
    /// Whether the weather turns this tick and a plugin listens: its handler gets the world
    /// with every other one at hand, as in a whole tick.
    fn weather_event_next(&self, level: &soulshale_game::level::Level, global: &Global) -> bool {
        global.plugin.plugins.wants(event::WEATHER_CHANGE)
            && self.moves_its_weather()
            && level.values.weather().turns_next()
    }
}

#[cfg(test)]
impl ServerWorld {
    /// The next tick is a whole one.
    pub(crate) fn wake(&mut self) {
        self.rested_ticks = 0;
    }

    /// What the ticks of an empty world move: its tick counts, and everything else
    /// but its name and id.
    pub(crate) fn clocks(&mut self) -> ([u64; 3], String) {
        let raids = u64::try_from(self.level.entities.raids.tick).unwrap_or(0);
        let counts = [self.ticks, self.mobs.ticks(), raids];
        let weather = (self.level.values.weather().clone(), self.survival.weather);
        let clocks = self.level.values.clocks();
        let day: Vec<i64> = clocks.clocks.iter().map(|c| c.total_ticks).collect();
        drop(clocks);
        let time = (self.level.game_time(), self.survival.tick_time, day);
        let level = (&self.level.settings, &self.level.attribute_inputs);
        let mobs = self.level.spawner_env.env;
        let state = format!("{weather:?} {time:?} {level:?} {mobs:?}")
            .replace(&self.level.settings.uid.to_string(), "")
            .replace(&self.dimension, "");
        let random = self.level.entity_parts().2;
        (counts, format!("{state} {random:?}"))
    }
}
