//! The whole level around a player's use of an item.

use std::sync::Arc;

use soulshale_game::entities::Entities;
use soulshale_game::hooks::{Event, GameHooks, LentLevel};
use soulshale_game::level::Level;
use soulshale_game::player::using::UseSite;
use soulshale_game::survival::Env;

use super::WorldSurvival;
use crate::global::Global;

/// A use between two steps of the world: its events get the whole level, so that commands and
/// attacks of their handlers act at once.
pub(crate) struct LevelSite<'a> {
    pub(crate) level: &'a mut Level,
    pub(crate) global: &'a Global,
    pub(crate) frame: &'a Arc<crate::frame::Frame>,
    pub(crate) dimension: &'a str,
    pub(crate) hooks: &'a dyn GameHooks,
}

impl UseSite for LevelSite<'_> {
    fn part<R>(&mut self, f: impl FnOnce(&mut Entities, &mut Env<'_>) -> R) -> R {
        WorldSurvival::with_entities(
            self.level,
            self.global,
            self.frame,
            self.dimension,
            |_, ents, env, _| f(ents, env),
        )
    }

    fn fire(&mut self, event: &mut Event) {
        let mut lent = LentLevel::with_entities(self.level);
        self.hooks.event_level(&mut lent, event);
    }
}
