//! The damage of an explosion's entities, as the entity tick and the commands apply it.

use crate::entities::Entities;
use crate::level::{ExplosionHurt, Level};
use crate::mob::{self, MobContext};
use crate::survival::{DamageSource, DamageTypes, Env};

impl ExplosionHurt {
    /// `damageSources().explosion(source, indirect)`.
    pub fn damage_source(&self, ents: &Entities, types: &DamageTypes) -> DamageSource {
        let mut source = match (self.source, self.indirect) {
            // `badRespawnPointExplosion(center)`.
            _ if self.bad_respawn_point => {
                DamageSource::of_exploded(types.bad_respawn_point, self.block)
            }
            // An enchantment's `explode` with a damage type: from the user or the centre.
            _ if self.damage.is_some() => {
                let (kind, by_user) = self.damage.unwrap_or((types.explosion, false));
                match self.source.filter(|_| by_user) {
                    Some(user) => mob::entity_source(ents, kind, user, user),
                    None => DamageSource::of(kind),
                }
            }
            (Some(direct), Some(cause)) => {
                mob::entity_source(ents, types.player_explosion, cause, direct)
            }
            (direct, _) => {
                let mut source = DamageSource::of(types.explosion);
                source.direct = direct;
                source.position = Some(
                    direct
                        .and_then(|d| ents.store.get(d))
                        .map_or(self.center, |e| e.pos()),
                );
                source
            }
        };
        source.position.get_or_insert(self.center);
        source
    }

    /// `entity.hurtServer(explosion damage)` of the entity hit.
    pub fn apply(
        &self,
        level: &Level,
        ents: &mut Entities,
        env: &mut Env<'_>,
        cx: &mut MobContext,
    ) {
        self.aim(ents);
        let source = self.damage_source(ents, env.types);
        let (target, amount) = (self.target, self.amount);
        if ents.item(target).is_some() {
            crate::item_entity::hurt_by(level, ents, env, cx, target, &source, amount);
        } else if ents.boat(target).is_some() || ents.minecart(target).is_some() {
            crate::player::hurt_vehicle(ents, env, cx, target, source, amount);
        } else {
            mob::combat_hurt(level, ents, env, cx, target, source, amount);
        }
    }
}
