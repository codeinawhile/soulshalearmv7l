//! A world's bosses: the dragon fight's saved state and the other bosses' bars plugins read and
//! change (`Boss.getBossBar`).

use soulshale_game::boss_bar::BossBar;
use soulshale_game::mob;
use soulshale_world::entity::EntityId;

use super::WorldMobs;

impl WorldMobs {
    /// Delivers dragon events queued outside the entity tick (such as `/kill` on the dragon
    /// before the tick starts), so the fight's block changes and drops happen before chunk
    /// ticks and `ServerChunkCache.tick` broadcast changes.
    pub(crate) fn flush_dragon_events(
        &mut self,
        level: &mut soulshale_game::level::Level,
        survival: &mut crate::survival::WorldSurvival,
        global: &crate::global::Global,
        frame: &std::sync::Arc<crate::frame::Frame>,
        dimension: &str,
    ) {
        let pending = std::mem::take(&mut level.output().dragon_events);
        if !pending.is_empty() {
            self.cx.dragon_events.extend(pending);
            self.apply_actions(level, survival, global, frame, dimension);
            survival.deliver(level, global, frame);
        }
    }

    /// Hands the fight's changed state to its saved data.
    pub(super) fn store_fight(&self, fight: &mut mob::DragonFight) {
        if let Some(data) = &self.fight_data
            && fight.take_dirty()
        {
            *data
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(fight.save());
        }
    }

    /// The boss bar of a boss that is not the fight's dragon, once it ticked.
    pub(crate) fn boss_bar(&self, id: EntityId) -> Option<&BossBar> {
        self.cx.boss_bars.get(&id)
    }

    /// [`Self::boss_bar`], to change: a wither's from `seed` (`wither::bar_seed`), made as its
    /// first tick makes it.
    pub(crate) fn boss_bar_mut(
        &mut self,
        id: EntityId,
        seed: Option<(u128, i32)>,
    ) -> Option<&mut BossBar> {
        seed.map(|seed| mob::plugin_bar(&mut self.cx, id, seed))
    }
}
