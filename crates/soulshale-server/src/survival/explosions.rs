//! Explosions outside the entity tick that run to their end at once.

use std::collections::VecDeque;
use std::sync::Arc;

use soulshale_game::level::Level;

use super::WorldSurvival;
use crate::global::Global;

impl WorldSurvival {
    /// Runs the explosion a command or a plugin's call set off to its end: the damage and the
    /// push of each entity, then the blocks. What the damage sets off in turn (another end
    /// crystal) follows, one after the other, as after an exploding entity's tick.
    pub(crate) fn settle_explosion(
        level: &mut Level,
        global: &Global,
        frame: &Arc<crate::frame::Frame>,
        dimension: &str,
    ) {
        let mut later = VecDeque::new();
        loop {
            while level.explosion_waits() || level.explosion_walks() {
                let hurts = std::mem::take(&mut level.output().explosion_hurts);
                for hurt in hurts {
                    if level.entities.player(hurt.target).is_some() {
                        let types = &global.world.level.damage_types;
                        let mut source = hurt.damage_source(&level.entities, types);
                        source.responsible_player =
                            source.cause.filter(|&c| level.entities.player(c).is_some());
                        let (id, amount) = (hurt.target, hurt.amount);
                        Self::hurt(level, global, frame, dimension, id, source, amount);
                        continue;
                    }
                    Self::with_entities(level, global, frame, dimension, |level, ents, env, cx| {
                        hurt.apply(level, ents, env, cx);
                        later.extend(cx.actions.drain(..));
                    });
                }
                if level.explosion_walks() {
                    level.next_explosion_hurt();
                } else if level.output().explosion_hurts.is_empty() {
                    level.finish_explosion();
                }
            }
            let Some(action) = later.pop_front() else {
                break;
            };
            Self::with_entities(level, global, frame, dimension, |_, _, _, cx| {
                cx.actions.push(action);
            });
        }
    }
}
