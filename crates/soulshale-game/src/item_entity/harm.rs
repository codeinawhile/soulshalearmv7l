//! What hurts item entities, with the plugins' damage event.

#![allow(
    clippy::cast_possible_truncation,
    reason = "Vanilla's numeric casts: `as` truncates and saturates like Java's primitive conversions"
)]

use std::cell::RefCell;

use soulshale_base::{BlockPos, Vec3};
use soulshale_world::entity::EntityId;

use super::ItemData;
use crate::state::damage::{DamageKind, DamageTypes};

/// An item entity in its tick, which keeps the data apart and the place and motion in locals.
#[derive(Debug)]
pub struct Moving<'a> {
    pub data: &'a mut ItemData,
    pub pos: Vec3,
    pub v: &'a mut Vec3,
}

impl Moving<'_> {
    /// The same item for one more call.
    pub fn again(&mut self) -> Moving<'_> {
        Moving {
            data: self.data,
            pos: self.pos,
            v: self.v,
        }
    }
}

/// The damage plugins leave of an amount of a kind that a block (`None` for burning) deals to
/// the item ([`super::FireWorld::harm`]); `None` when cancelled. They may change the item.
pub type DamageVeto<'a> = dyn Fn(Moving<'_>, DamageKind, f32, Option<BlockPos>) -> Option<f32> + 'a;

/// The world of the item entity `id` for the plugins' events of its tick. Their handlers write
/// the entities at once, as on Paper: a write that waited would put back the stack from before
/// the merge that ends the tick, and could not change what a destroyed item drops.
#[derive(Debug)]
pub struct Lent<'a> {
    level: &'a crate::state::Level,
    entities: RefCell<&'a mut crate::state::Entities>,
    id: EntityId,
}

impl<'a> Lent<'a> {
    pub fn new(
        level: &'a crate::state::Level,
        entities: &'a mut crate::state::Entities,
        id: EntityId,
    ) -> Lent<'a> {
        Lent {
            level,
            entities: RefCell::new(entities),
            id,
        }
    }

    /// Runs `event` with the item as its tick has it now in the entities, then takes over what
    /// the handlers made of it. `None` when a handler removed the item: no event follows then.
    fn event<R>(
        &self,
        item: Moving<'_>,
        event: impl FnOnce(&crate::state::Level, &mut crate::state::Entities) -> R,
    ) -> Option<R> {
        let Moving { data, pos, v } = item;
        let entities = &mut **self.entities.borrow_mut();
        let mut entity = entities.store.get_mut(self.id)?;
        entity.set_pos(pos);
        entity.set_velocity(*v);
        std::mem::swap(entities.item_mut(self.id)?, data);
        let result = event(self.level, entities);
        std::mem::swap(entities.item_mut(self.id)?, data);
        *v = entities.store.get(self.id)?.velocity();
        Some(result)
    }

    /// The plugins' `ENTITY_DAMAGE` ([`super::FireWorld::harm`]).
    pub fn damage(
        &self,
        types: &DamageTypes,
        item: Moving<'_>,
        kind: DamageKind,
        amount: f32,
        block: Option<BlockPos>,
    ) -> Option<f32> {
        let source = crate::state::damage::DamageSource::of_block(kind, block);
        self.event(item, |level, entities| {
            crate::mob::combat::lent_damage(level, entities, types, self.id, &source, amount)
        })?
    }

    /// Paper's `EntityInsideBlockEvent` in the block at `pos` ([`super::FireWorld::veto`]).
    pub fn may_enter(&self, item: Moving<'_>, pos: BlockPos) -> bool {
        self.event(item, |level, entities| {
            crate::gameplay_actions::item_inside_allowed(level, entities, self.id, pos)
        })
        .unwrap_or(false)
    }
}

/// `ItemEntity.hurtServer(source, amount)` of the item entity `target` outside its own tick (a
/// bolt, an explosion), after the plugins' damage event. The caller checks what keeps the damage
/// off besides `damage_resistant`.
pub fn hurt_by(
    level: &crate::state::Level,
    ents: &mut crate::state::Entities,
    env: &mut crate::survival::player::Env<'_>,
    cx: &mut crate::mob::MobContext,
    target: EntityId,
    source: &crate::state::damage::DamageSource,
    amount: f32,
) {
    // One destroyed before in this round is still there.
    let hurts = |d: &mut ItemData| {
        d.health > 0 && crate::item::can_be_hurt_by(&d.stack, env.types, source.kind)
    };
    if !ents.item_mut(target).is_some_and(hurts) {
        return;
    }
    let Some(amount) =
        crate::mob::combat::plugin_damage(Some(level), ents, env, target, source, amount)
    else {
        return;
    };
    let Some(d) = ents.item_mut(target) else {
        return;
    };
    d.health = (f32::from(d.health) - amount) as i16;
    let destroyed = d.health <= 0;
    let contents = if destroyed {
        super::take_destroyed_contents(&mut d.stack)
    } else {
        Vec::new()
    };
    let Some(pos) = ents.store.get(target).map(|e| e.pos()) else {
        return;
    };
    let event = crate::game_events::events().entity_damage;
    crate::output::game_event(env.out, event, pos, source.cause);
    if destroyed {
        // `Item.onDestroyed`: a bundle's or a shulker box's contents drop.
        for stack in contents {
            let (uuid, y_rot, velocity, random) = crate::seeds::new_item_entity(env.seeds);
            env.out.push(crate::output::Effect::DropItem {
                dropper: None,
                random,
                uuid,
                pos,
                velocity,
                y_rot,
                pickup_delay: 0,
                stack,
            });
        }
        // `discard` of a destroyed item: Paper reports its death.
        cx.discard_for(target, crate::gameplay_actions::remove_cause::DEATH);
    }
}
