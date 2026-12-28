//! Entity damage and knockback of explosions, with the exposure raycasts.

use crate::actions::{DecorationActions, Game, ItemEntityActions, MobActions, MobBoss};
use crate::contact_blocks::{BlockFacts, fluid_contact};
use soulshale_data::names;

use super::super::Level;
use super::{ExplosionEvent, ExplosionHurt, ExplosionStyle, Shapes};
use crate::state::level::explosion::{Blast, Reach, Struck};
use soulshale_base::math::{floor, frac, lerp};
use soulshale_base::{Aabb, BlockPos, Vec3};
use soulshale_data::block::BlockState;
use soulshale_data::entity::EntityTypeId;
use soulshale_data::entity::ids as entity_ids;
use soulshale_world::entity::{EntityFlags, EntityId};

impl Blast {
    /// `amount` damage to `target` (through the dragon part `part`), for the mob system.
    fn hurt(&self, target: EntityId, amount: f32, part: Option<usize>) -> ExplosionHurt {
        ExplosionHurt {
            target,
            amount,
            source: self.source,
            indirect: self.indirect,
            center: self.center,
            bad_respawn_point: self.style.bad_respawn_point,
            block: self.block,
            damage: self.style.damage,
            part,
        }
    }
}

/// An entity in range of an explosion: its kind, position, box and scaled distance.
#[derive(Clone, Copy)]
struct Target {
    id: EntityId,
    kind: EntityTypeId,
    pos: Vec3,
    aabb: Aabb,
    dist: f64,
}

impl Level {
    /// The entities `hurtEntities` looks at; `None` for an explosion without a radius. Entities
    /// made after `spared` are left alone.
    #[allow(clippy::too_many_arguments, reason = "Vanilla's explosion parameters")]
    pub(super) fn explosion_reach(
        &mut self,
        source: Option<EntityId>,
        indirect: Option<EntityId>,
        center: Vec3,
        radius: f32,
        style: ExplosionStyle,
        destroys: bool,
        block: Option<(BlockPos, BlockState)>,
        spared: Option<soulshale_world::entity::NetworkId>,
    ) -> Option<Reach> {
        let source_kind = source
            .and_then(|s| self.entities.store.get(s))
            .map(|e| e.kind());
        let player_wind_charge = source_kind == Some(entity_ids::WIND_CHARGE);
        let wind = player_wind_charge || source_kind == Some(entity_ids::BREEZE_WIND_CHARGE);
        if radius < 1.0e-5 {
            return None;
        }
        let double_radius = radius * 2.0;
        let r = f64::from(double_radius) + 1.0;
        let area = Aabb::new(
            f64::from(floor(center.x - r)),
            f64::from(floor(center.y - r)),
            f64::from(floor(center.z - r)),
            f64::from(floor(center.x + r)),
            f64::from(floor(center.y + r)),
            f64::from(floor(center.z + r)),
        );
        let mut entities = Vec::new();
        self.entities.store.for_each_in(&area, false, |id| {
            if Some(id) != source {
                entities.push(id);
            }
        });
        if let Some(last) = spared {
            let store = &self.entities.store;
            entities.retain(|&id| store.get(id).is_none_or(|e| !e.network_id().is_after(last)));
        }
        // `Level.getEntities` adds the dragon parts in the area last (`dragonParts()`).
        let mut parts = Vec::new();
        if style.damages_entities {
            let ents = &self.entities;
            ents.store
                .for_each_in(&area.inflate(12.0, 12.0, 12.0), false, |id| {
                    if Some(id) != source
                        && let Some(s) = ents.mob(id).and_then(|m| m.boss.dragon())
                    {
                        for i in 0..s.parts.len() {
                            if s.part_box(i).intersects(&area) {
                                parts.push((id, i));
                            }
                        }
                    }
                });
        }
        let source_in_water = source
            .and_then(|s| self.entities.store.get(s))
            .is_some_and(|e| {
                let facts = BlockFacts::fluids_only();
                fluid_contact(&self.view(), facts, e.aabb(), e.pos()).in_water()
            });
        let states = std::mem::take(&mut self.explosion_scratch.states);
        Some(Reach {
            blast: Blast {
                source,
                indirect,
                center,
                double_radius,
                style,
                destroys,
                wind,
                player_wind_charge,
                source_in_water,
                block,
            },
            shapes: Shapes::new(center, radius, states),
            entities,
            parts,
        })
    }

    /// `hurtEntities`: queues the damage of the living entities in range and pushes the
    /// entities away; players get their knockback with the explosion packet instead.
    pub(super) fn hurt_entities(
        &mut self,
        reach: Reach,
        hit_players: &mut Vec<(EntityId, EntityId, Vec3)>,
    ) {
        let Reach {
            blast,
            mut shapes,
            entities,
            parts,
        } = reach;
        for id in entities {
            if let Some((struck, hurt)) = self.strike_entity(&blast, &mut shapes, id) {
                self.output.explosion_hurts.extend(hurt);
                self.push_struck(&blast, &struck, hit_players);
            }
        }
        for part in parts {
            let hurt = self.strike_part(&blast, &mut shapes, part);
            self.output.explosion_hurts.extend(hurt);
        }
        self.explosion_scratch.states = shapes.states;
    }

    /// Whether plugins listen to the damage or the push of an explosion's entities.
    pub(super) fn explosion_heard(&self) -> bool {
        use crate::gameplay_actions::{action, kind_of};
        self.wants_hook(crate::hooks::EventKind::EntityDamage)
            || self.wants_hook(kind_of(action::KNOCKBACK))
    }

    /// Whether entities of the last explosion wait for [`Self::next_explosion_hurt`].
    pub fn explosion_walks(&self) -> bool {
        self.blast_walk.is_some()
    }

    /// `hurtEntities` while plugins listen, one entity after the other as on Paper: pushes the
    /// entity whose damage was applied last, unless a plugin cancelled the damage or the entity
    /// is gone, and queues the damage of the next one as it is now. Without any left the
    /// explosion goes to the clients. Does nothing when no explosion waits. What handlers wrote
    /// applies before each step: the caller holds no entity out of the level.
    pub fn next_explosion_hurt(&mut self) {
        self.advance_explosion(true);
    }

    /// [`Self::next_explosion_hurt`]; `released`: plugin writes may apply in between.
    pub(super) fn advance_explosion(&mut self, released: bool) {
        let Some(mut walk) = self.blast_walk.take() else {
            return;
        };
        let source = walk.reach.blast.source;
        let source = source.and_then(|s| self.entities.store.get(s));
        let source = source.map_or(0, |e| e.uuid());
        let refused = std::mem::take(&mut self.entities.refused_damage);
        if released {
            self.plugin_turn_point(source);
        }
        if let Some(struck) = walk.struck.take()
            && !self.removal_waits(struck.id)
            && let Some(uuid) = self.entities.store.get(struck.id).map(|e| e.uuid())
            && refused != uuid
        {
            self.push_struck(&walk.reach.blast, &struck, &mut walk.event.hit_players);
        }
        let Reach {
            blast,
            shapes,
            entities,
            parts,
        } = &mut walk.reach;
        let mut hurts = Vec::new();
        while hurts.is_empty()
            && let Some(&id) = entities.get(walk.next)
        {
            walk.next += 1;
            if released {
                self.plugin_turn_point(source);
            }
            // A handler may have changed blocks.
            let key = self.chunks.view().read_key();
            if walk.key != key {
                walk.key = key;
                shapes.forget();
            }
            if self.removal_waits(id) {
                continue;
            }
            let Some((struck, hurt)) = self.strike_entity(blast, shapes, id) else {
                continue;
            };
            // Paper hits the parts of a dragon at its turn, not the dragon itself.
            let own = parts.extract_if(.., |p| p.0 == id);
            hurts.extend(own.filter_map(|part| self.strike_part(blast, shapes, part)));
            if hurts.is_empty() {
                hurts.extend(hurt);
            }
            if hurts.is_empty() {
                self.push_struck(blast, &struck, &mut walk.event.hit_players);
            } else {
                walk.struck = Some(struck);
            }
        }
        if hurts.is_empty() {
            // Parts of a dragon that is itself too far away.
            let rest = parts.drain(..);
            hurts.extend(rest.filter_map(|part| self.strike_part(blast, shapes, part)));
        }
        if hurts.is_empty() {
            self.explosion_scratch.states = walk.reach.shapes.states;
            self.explosion_done(walk.event);
        } else {
            self.output.explosion_hurts.append(&mut hurts);
            self.blast_walk = Some(walk);
        }
    }

    /// The explosion for the clients, once its entities were pushed.
    pub(super) fn explosion_done(&mut self, event: ExplosionEvent) {
        self.output.explosions.push(event);
        self.output
            .order
            .push(crate::state::level::EventKind::Explosion);
    }

    /// The damage of the part of a dragon.
    fn strike_part(
        &mut self,
        blast: &Blast,
        shapes: &mut Shapes,
        (dragon, i): (EntityId, usize),
    ) -> Option<ExplosionHurt> {
        let (at, bb) = {
            let s = self.entities.mob(dragon)?.boss.dragon()?;
            (*s.parts.get(i)?, s.part_box(i))
        };
        let double_radius = f64::from(blast.double_radius);
        let dist = at.distance_to_sqr(blast.center).sqrt() / double_radius;
        if dist > 1.0 {
            return None;
        }
        let pow = (1.0 - dist) * f64::from(self.exposure(shapes, blast.center, bb));
        let amount = ((pow * pow + pow) / 2.0 * 7.0 * double_radius + 1.0) as f32;
        Some(blast.hurt(dragon, amount, Some(i)))
    }

    /// One entity of `hurtEntities`: what its push needs and its damage; `None` when the
    /// explosion does not reach it or destroyed it.
    #[inline]
    fn strike_entity(
        &mut self,
        blast: &Blast,
        shapes: &mut Shapes,
        id: EntityId,
    ) -> Option<(Struck, Option<ExplosionHurt>)> {
        let Blast {
            indirect,
            center,
            double_radius,
            style,
            ..
        } = *blast;
        let entity = self.entities.store.get(id)?;
        let kind = entity.kind();
        let (pos, aabb) = (entity.pos(), entity.aabb());
        // `getEntities(..., NO_SPECTATORS)`.
        if self
            .entities
            .player(id)
            .is_some_and(|p| p.game_mode == soulshale_config::GameMode::Spectator)
        {
            return None;
        }
        let dist = pos.distance_to_sqr(center).sqrt() / f64::from(double_radius);
        if dist > 1.0 {
            return None;
        }
        let target = Target {
            id,
            kind,
            pos,
            aabb,
            dist,
        };
        // `getSeenPercent` once: blocks do not change while the explosion hurts an entity.
        let mut seen = None;
        // `ExplosionDamageCalculator.getEntityDamageAmount`: living entities and boats
        // through the mob system, items here (`ItemEntity.hurtServer`: health 5).
        let is_boat = crate::state::vehicle::BoatKind::of(kind).is_some()
            || crate::state::minecart::MinecartKind::of(kind).is_some();
        // `BlockAttachedEntity`.
        let attached = Game::decoration_ticks(kind) || kind == entity_ids::LEASH_KNOT;
        if self.ignores_explosion(blast, &target, is_boat, attached) {
            return None;
        }
        // `ItemEntity.hurtServer`: a mob's explosion spares items without `mob_griefing`,
        // and `Invulnerable` items take none.
        let mob_spared =
            !self.settings.mob_griefing && indirect.is_some_and(|i| self.entities.mob(i).is_some());
        let invulnerable = crate::entity_nbt::is_invulnerable(&self.entities, id)
            && !indirect
                .and_then(|i| self.entities.player(i))
                .is_some_and(|p| p.game_mode == soulshale_config::GameMode::Creative);
        let mut hurt = None;
        if kind == entity_ids::ITEM && style.damages_entities && !mob_spared && !invulnerable {
            // Plugins see the damage where the mob system applies it, in the order of the
            // entities.
            if self
                .hooks_for(crate::hooks::EventKind::EntityDamage)
                .is_some()
            {
                let exposure = *seen.get_or_insert_with(|| self.exposure(shapes, center, aabb));
                let pow = (1.0 - dist) * f64::from(exposure);
                let amount =
                    ((pow * pow + pow) / 2.0 * 7.0 * f64::from(double_radius) + 1.0) as f32;
                hurt = Some(blast.hurt(id, amount, None));
            } else if self.hurt_item(blast, shapes, &target, &mut seen) {
                return None;
            }
        }
        if kind == entity_ids::EXPERIENCE_ORB
            && style.damages_entities
            && self.hurt_orb(blast, shapes, &target, &mut seen)
        {
            return None;
        }
        let seen = *seen.get_or_insert_with(|| self.exposure(shapes, center, aabb));
        let player = self.entities.player(id);
        let mob = self.entities.mob(id);
        let eye = match mob {
            Some(mob) => Game::eye_height(mob),
            // `getEyeY()`: a player's from its pose (crouching 1.27).
            None if player.is_some() => crate::player_size::player_eye_height(&self.entities, id),
            None => f64::from(kind.info().eye_height),
        };
        let origin = if kind == entity_ids::TNT {
            pos
        } else {
            Vec3::new(pos.x, pos.y + eye, pos.z)
        };
        let direction = (origin - center).normalize();
        let exposure = f64::from(seen);
        // `ExplosionDamageCalculator.getEntityDamageAmount` for the living entities.
        let crystal = kind == entity_ids::END_CRYSTAL;
        if style.damages_entities
            && (player.is_some()
                || crystal
                || mob.is_some_and(crate::state::MobData::is_alive)
                || is_boat
                || attached)
        {
            let double_radius = f64::from(double_radius);
            let pow = (1.0 - dist) * exposure;
            let amount = ((pow * pow + pow) / 2.0 * 7.0 * double_radius + 1.0) as f32;
            hurt = Some(blast.hurt(id, amount, None));
        }
        let struck = Struck {
            id,
            dist,
            exposure,
            direction,
            // Block-attached entities break when pushed; displays and markers do not move.
            fixed: attached || Game::is_decor_kind(kind),
        };
        Some((struck, hurt))
    }

    /// The push of an entity after its damage.
    #[inline]
    fn push_struck(
        &mut self,
        blast: &Blast,
        struck: &Struck,
        hit_players: &mut Vec<(EntityId, EntityId, Vec3)>,
    ) {
        let Struck {
            id,
            dist,
            exposure,
            direction,
            fixed,
        } = *struck;
        if fixed {
            return;
        }
        // `EXPLOSION_KNOCKBACK_RESISTANCE` of any living entity, with its equipment (Blast
        // Protection).
        let name = names::attribute::EXPLOSION_KNOCKBACK_RESISTANCE;
        let resistance = match self.entities.mob(id) {
            Some(m) => Game::attribute(
                self.game_data(),
                m,
                name,
                m.attrs.explosion_knockback_resistance,
            ),
            None => Game::player_attribute(&self.entities, id, name, 0.0),
        };
        let power = (1.0 - dist) * exposure * blast.style.knockback * (1.0 - resistance);
        self.push_from_explosion(blast, id, (power, direction * power), hit_players);
    }

    /// `ignoreExplosion` of boats, minecarts, the Warden, items, armor stands and what is
    /// `attached` to a block: the explosion neither hurts nor pushes them.
    #[inline]
    fn ignores_explosion(
        &self,
        blast: &Blast,
        target: &Target,
        is_boat: bool,
        attached: bool,
    ) -> bool {
        let Blast {
            indirect,
            destroys,
            wind,
            source_in_water,
            ..
        } = *blast;
        let Target { id, kind, .. } = *target;
        // `VehicleEntity.ignoreExplosion`: without `mob_griefing` a mob's explosion
        // neither hurts nor pushes boats and minecarts.
        if is_boat
            && !self.settings.mob_griefing
            && indirect.is_some_and(|i| self.entities.mob(i).is_some())
        {
            return true;
        }
        // `Warden.ignoreExplosion`: not while it digs or emerges.
        if kind == entity_ids::WARDEN && Game::is_digging_or_emerging(&self.entities, id) {
            return true;
        }
        let stand = kind == entity_ids::ARMOR_STAND;
        if !(attached || stand || kind == entity_ids::ITEM) {
            return false;
        }
        // `shouldAffectBlocklikeEntities`: wind charges do not, and with `mob_griefing` off
        // no explosion that keeps the blocks.
        let affects_blocklike = if self.settings.mob_griefing {
            !wind
        } else {
            destroys && !wind
        };
        // Invisible armor stands always, attached entities when the source is in water.
        !affects_blocklike
            || (attached && source_in_water)
            || (stand
                && self
                    .entities
                    .store
                    .get(id)
                    .is_some_and(|e| e.flags().contains(EntityFlags::INVISIBLE)))
    }

    /// `ItemEntity.hurtServer` of an explosion: whether the item was destroyed (and is gone).
    #[inline]
    fn hurt_item(
        &mut self,
        blast: &Blast,
        shapes: &mut Shapes,
        target: &Target,
        seen: &mut Option<f32>,
    ) -> bool {
        let Blast {
            indirect,
            center,
            double_radius,
            ..
        } = *blast;
        let Target {
            id,
            pos,
            aabb,
            dist,
            ..
        } = *target;
        let double_radius = f64::from(double_radius);
        let exposure = *seen.get_or_insert_with(|| self.exposure(shapes, center, aabb));
        let pow = (1.0 - dist) * f64::from(exposure);
        let amount = ((pow * pow + pow) / 2.0 * 7.0 * double_radius + 1.0) as f32;
        let destroyed = self.entities.item_mut(id).is_some_and(|d| {
            // `ItemStack.canBeHurtBy`: the nether star resists explosions
            // (`damage_resistant` with `#is_explosion`).
            if crate::item::damage_resistant(&d.stack)
                == Some(soulshale_data::tags::damage_type::IS_EXPLOSION.name())
            {
                return false;
            }
            let health = (f32::from(d.health) - amount) as i16;
            d.health = health;
            health <= 0
        });
        if self.entities.item(id).is_some_and(|d| {
            crate::item::damage_resistant(&d.stack)
                != Some(soulshale_data::tags::damage_type::IS_EXPLOSION.name())
        }) {
            // `gameEvent(ENTITY_DAMAGE, source.getEntity())`.
            self.game_event(
                crate::game_events::events().entity_damage,
                pos,
                crate::level::game_event::GameEventContext::of(indirect),
            );
        }
        if destroyed {
            // `Item.onDestroyed`: a bundle's or a container item's contents drop.
            let contents = self
                .entities
                .item_mut(id)
                .map(|d| Game::take_destroyed_contents(&mut d.stack))
                .unwrap_or_default();
            for stack in contents {
                crate::block::drops::spawn_item_moving(self, pos, stack, None, 0, None);
            }
            self.despawn_for(id, crate::gameplay_actions::remove_cause::DEATH);
            return true;
        }
        false
    }

    /// `ExperienceOrb.hurtServer` of an explosion: whether the orb was destroyed (and is
    /// gone).
    #[inline]
    fn hurt_orb(
        &mut self,
        blast: &Blast,
        shapes: &mut Shapes,
        target: &Target,
        seen: &mut Option<f32>,
    ) -> bool {
        let Blast {
            center,
            double_radius,
            ..
        } = *blast;
        let Target { id, aabb, dist, .. } = *target;
        // `ExperienceOrb.hurtServer`: the damage wears its health (5) down.
        let double_radius = f64::from(double_radius);
        let exposure = *seen.get_or_insert_with(|| self.exposure(shapes, center, aabb));
        let pow = (1.0 - dist) * f64::from(exposure);
        let amount = ((pow * pow + pow) / 2.0 * 7.0 * double_radius + 1.0) as f32;
        let destroyed = self.entities.experience_orb_mut(id).is_some_and(|d| {
            let health = (d.health as f32 - amount) as i32;
            d.health = health;
            health <= 0
        });
        if destroyed {
            self.despawn_for(id, crate::gameplay_actions::remove_cause::DEATH);
            return true;
        }
        false
    }

    /// `onExplosionHit`, `hitPlayers` and `pushFromExplosion` of an entity.
    #[inline]
    fn push_from_explosion(
        &mut self,
        blast: &Blast,
        id: EntityId,
        (power, knockback): (f64, Vec3),
        hit_players: &mut Vec<(EntityId, EntityId, Vec3)>,
    ) {
        let Blast {
            source,
            player_wind_charge,
            ..
        } = *blast;
        // `onExplosionHit`: where the explosion hit the player and what caused it; a
        // player's wind charge spares the fall back to that height
        // (`setIgnoreFallDamageFromCurrentImpulse`), other explosions end the grace.
        let Some(at) = self.entities.store.get(id).map(|e| e.pos()) else {
            return;
        };
        if self.entities.player(id).is_some() {
            let cause = source.and_then(|s| {
                crate::advancements::view::snapshot(self.game_data(), &self.entities, s)
            });
            if let Some(p) = self.entities.player_mut(id) {
                crate::advancements::tracking::explosion_hit(p, at, cause);
                let s = &mut p.survival;
                if player_wind_charge {
                    s.impulse_grace = s.impulse_grace.max(40);
                    s.impulse_impact = Some(at);
                } else {
                    s.impulse_grace = 0;
                }
            }
        }
        // `isPushedByExplosions`: passengers stay, and so do creative players who fly.
        if self.entities.vehicle_of(id).is_some()
            || self.entities.player(id).is_some_and(|p| {
                p.game_mode == soulshale_config::GameMode::Creative && p.survival.flying
            })
        {
            return;
        }
        let knockback = self.explosion_knockback(blast, id, power, knockback);
        // `getControllingPassengerOrSelf() instanceof ServerPlayer`: that player's client
        // gets the knockback (`ClientboundAddEntityMotionPacket`); the server pushes it too
        // when it can simulate it (`canSimulateMovement`: a player always, its server-side
        // motion; a vehicle its client moves never).
        let controller = if self.entities.player(id).is_some() {
            Some(id)
        } else {
            self.entities
                .passengers_of(id)
                .first()
                .copied()
                .filter(|&p| self.entities.player(p).is_some())
        };
        if let Some(controller) = controller {
            hit_players.push((controller, id, knockback));
            if controller != id {
                return;
            }
        }
        // `pushFromExplosion`; `AbstractArrow.push` does nothing in the ground (arrows and
        // tridents).
        let stuck = self.entities.arrow(id).is_some_and(|a| a.in_ground)
            || self.entities.missile(id).is_some_and(|d| {
                d.kind == crate::state::mob::missile::MissileKind::Trident && d.in_ground
            });
        if !stuck
            && let Some(mut entity) = self.entities.store.get_mut(id)
            && knockback.x.is_finite()
            && knockback.y.is_finite()
            && knockback.z.is_finite()
        {
            let velocity = entity.as_ref().velocity() + knockback;
            entity.set_velocity(velocity);
            entity.set_flags(EntityFlags::HAS_IMPULSE, true);
        }
    }

    /// The plugins' `KNOCKBACK` of the entity `id` the explosion is about to push: the push it
    /// gets, none when cancelled. Living entities have the event even where nothing reaches them
    /// (as on Paper), others only when they move.
    fn explosion_knockback(&self, blast: &Blast, id: EntityId, power: f64, push: Vec3) -> Vec3 {
        use crate::gameplay_actions::{Action, action, kind_of, knockback_cause};
        let ents = &self.entities;
        let Some(hooks) = ents.hooks_for(kind_of(action::KNOCKBACK)) else {
            return push;
        };
        let living = ents.player(id).is_some() || ents.mob(id).is_some();
        if !living && push == Vec3::ZERO {
            return push;
        }
        let Some(a) = Action::of(ents, action::KNOCKBACK, id) else {
            return push;
        };
        let velocity = ents.store.get(id).map_or(Vec3::ZERO, |e| e.velocity());
        // Also of a crystal that left the level before its explosion.
        let by = ents.damager(blast.indirect.or(blast.source));
        let a = match blast.source.and_then(|s| ents.damager_ident(s)) {
            Some((uuid, kind)) => a.other(uuid, kind.name()),
            None => a,
        };
        let fired = a
            .holder(by.unwrap_or_default())
            .cause(knockback_cause::EXPLOSION)
            .amount(power)
            .from(velocity, 0.0, 0.0)
            .to(push, 0.0, 0.0)
            .fire(&*hooks, crate::hooks::HookWorld::of(self));
        if fired.cancelled {
            Vec3::ZERO
        } else {
            crate::physics::plugin_motion(fired.to)
        }
    }
}

impl Level {
    /// [`Self::seen_percent`], shared by the explosions of a tick while no block changed on
    /// the rays ([`super::exposure`]).
    fn exposure(&mut self, shapes: &mut Shapes, center: Vec3, bb: Aabb) -> f32 {
        let key = self.chunks.view().read_key();
        let time = self.game_time;
        if let Some(seen) = self.explosion_scratch.exposures.get(time, key, center, &bb) {
            return seen;
        }
        let seen = self.seen_percent(shapes, center, bb);
        self.explosion_scratch
            .exposures
            .insert(key, center, &bb, seen);
        seen
    }

    /// `ServerExplosion.getSeenPercent(center, entity)`: the share of points on the entity's box
    /// from which the line to the centre hits no block.
    fn seen_percent(&self, shapes: &mut Shapes, center: Vec3, bb: Aabb) -> f32 {
        let xs = 1.0 / ((bb.max_x - bb.min_x) * 2.0 + 1.0);
        let ys = 1.0 / ((bb.max_y - bb.min_y) * 2.0 + 1.0);
        let zs = 1.0 / ((bb.max_z - bb.min_z) * 2.0 + 1.0);
        let x_offset = (1.0 - (1.0 / xs).floor() * xs) / 2.0;
        let z_offset = (1.0 - (1.0 / zs).floor() * zs) / 2.0;
        if xs < 0.0 || ys < 0.0 || zs < 0.0 {
            return 0.0;
        }
        let mut hits = 0;
        let mut count = 0;
        let mut xx = 0.0;
        while xx <= 1.0 {
            let mut yy = 0.0;
            while yy <= 1.0 {
                let mut zz = 0.0;
                while zz <= 1.0 {
                    let x = lerp(xx, bb.min_x, bb.max_x);
                    let y = lerp(yy, bb.min_y, bb.max_y);
                    let z = lerp(zz, bb.min_z, bb.max_z);
                    let from = Vec3::new(x + x_offset, y, z + z_offset);
                    if !self.clip_hits(shapes, from, center, bb.min_y) {
                        hits += 1;
                    }
                    count += 1;
                    zz += zs;
                }
                yy += ys;
            }
            xx += xs;
        }
        hits as f32 / count as f32
    }

    /// `clip(new ClipContext(from, to, COLLIDER, NONE, entity)).getType() != MISS`: whether a
    /// collision shape lies on the line (`BlockGetter.traverseBlocks`).
    fn clip_hits(&self, shapes: &mut Shapes, from: Vec3, to: Vec3, bottom: f64) -> bool {
        if from == to {
            return false;
        }
        let to_x = lerp(-1.0e-7, to.x, from.x);
        let to_y = lerp(-1.0e-7, to.y, from.y);
        let to_z = lerp(-1.0e-7, to.z, from.z);
        let from_x = lerp(-1.0e-7, from.x, to.x);
        let from_y = lerp(-1.0e-7, from.y, to.y);
        let from_z = lerp(-1.0e-7, from.z, to.z);
        let mut bx = floor(from_x);
        let mut by = floor(from_y);
        let mut bz = floor(from_z);
        let pos = BlockPos::new(bx, by, bz);
        if shapes.clips(self, pos, from, to, bottom) {
            return true;
        }
        let dx = to_x - from_x;
        let dy = to_y - from_y;
        let dz = to_z - from_z;
        let sign = |d: f64| -> i32 {
            if d == 0.0 {
                0
            } else if d > 0.0 {
                1
            } else {
                -1
            }
        };
        let (sx, sy, sz) = (sign(dx), sign(dy), sign(dz));
        let t_delta = |s: i32, d: f64| {
            if s == 0 { f64::MAX } else { f64::from(s) / d }
        };
        let (tdx, tdy, tdz) = (t_delta(sx, dx), t_delta(sy, dy), t_delta(sz, dz));
        let start = |s: i32, f: f64| if s > 0 { 1.0 - frac(f) } else { frac(f) };
        let mut tx = tdx * start(sx, from_x);
        let mut ty = tdy * start(sy, from_y);
        let mut tz = tdz * start(sz, from_z);
        while tx <= 1.0 || ty <= 1.0 || tz <= 1.0 {
            if tx < ty {
                if tx < tz {
                    bx += sx;
                    tx += tdx;
                } else {
                    bz += sz;
                    tz += tdz;
                }
            } else if ty < tz {
                by += sy;
                ty += tdy;
            } else {
                bz += sz;
                tz += tdz;
            }
            let pos = BlockPos::new(bx, by, bz);
            if shapes.clips(self, pos, from, to, bottom) {
                return true;
            }
        }
        false
    }
}

/// `VoxelShape.clip(from, to, pos) != null` for the collision shape of `state` at `pos`.
pub(super) fn shape_clips(
    state: BlockState,
    pos: BlockPos,
    from: Vec3,
    to: Vec3,
    bottom: f64,
) -> bool {
    let shape = crate::physics::context_shape(state, f64::from(pos.y), Some(bottom));
    if shape.is_empty() {
        return false;
    }
    // Bamboo and the speleothems collide where their random offset moves them.
    let mut moved = Vec::new();
    let offset = crate::physics::collision_offset(state, pos.x, pos.z);
    let shape = crate::physics::moved_shape(shape, offset, &mut moved);
    let diff = to - from;
    if diff.length_sqr() < 1.0e-7 {
        return false;
    }
    let origin = [f64::from(pos.x), f64::from(pos.y), f64::from(pos.z)];
    let test = from + diff * 0.001;
    let test = [test.x - origin[0], test.y - origin[1], test.z - origin[2]];
    if shape
        .iter()
        .any(|b| (0..3).all(|a| b[a] <= test[a] && test[a] < b[a + 3]))
    {
        return true;
    }
    // `AABB.clip(boxes, from, to, pos)`.
    let from = [from.x, from.y, from.z];
    let d = [diff.x, diff.y, diff.z];
    let mut scale = 1.0;
    let mut hit = false;
    for b in shape {
        let min = [b[0] + origin[0], b[1] + origin[1], b[2] + origin[2]];
        let max = [b[3] + origin[0], b[4] + origin[1], b[5] + origin[2]];
        // X, then Y, then Z, as `getDirection`.
        for (a, (b1, c1)) in [(0, (1, 2)), (1, (2, 0)), (2, (0, 1))] {
            let plane = if d[a] > 1.0e-7 {
                min[a]
            } else if d[a] < -1.0e-7 {
                max[a]
            } else {
                continue;
            };
            let s = (plane - from[a]) / d[a];
            let pb = from[b1] + s * d[b1];
            let pc = from[c1] + s * d[c1];
            if 0.0 < s
                && s < scale
                && min[b1] - 1.0e-7 < pb
                && pb < max[b1] + 1.0e-7
                && min[c1] - 1.0e-7 < pc
                && pc < max[c1] + 1.0e-7
            {
                scale = s;
                hit = true;
            }
        }
    }
    hit
}
