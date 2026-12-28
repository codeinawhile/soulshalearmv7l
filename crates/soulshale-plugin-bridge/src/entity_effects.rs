//! The effects of living entities for plugins: reading them with the hidden ones, checking those
//! a plugin gives, and taking them away.

use soulshale_abi::entities::{ActiveEffect, EffectSpec, effect_flag};
use soulshale_abi::status;
use soulshale_game::effect::{EffectInstance, MobEffect};
use soulshale_game::entities::Entities;
use soulshale_plugin_host::api::{self, Error, keys};

use super::ReadWorld;
use super::entity_props::lent_player;
use super::player_props::any_entity;

type Result<T> = std::result::Result<T, i32>;

/// Calls `out` for each effect of a living entity, the hidden ones after the one that hides them.
pub(super) fn effects(
    w: &impl ReadWorld,
    entity: u128,
    out: &mut dyn FnMut(&ActiveEffect),
) -> api::Result<()> {
    let entities = w.entities()?;
    let id = any_entity(entities, entity)?;
    let active = match lent_player(w, entities, id, entity) {
        Some(lent) => &lent.survival.effects,
        None => entities.effects(id).ok_or(status::INVALID_ARGUMENT)?,
    };
    for shown in active.iter() {
        let effect = keys::intern(&shown.effect.key())?;
        let chain = std::iter::successors(Some(shown), |e| e.hidden.as_deref());
        for (hidden, e) in (0..).zip(chain) {
            out(&ActiveEffect {
                size: soulshale_abi::size_of::<ActiveEffect>(),
                effect,
                duration_ticks: e.duration,
                amplifier: e.amplifier(),
                flags: effect_flags(e),
                hidden,
            });
        }
    }
    Ok(())
}

/// The [`effect_flag`]s of an effect.
fn effect_flags(e: &EffectInstance) -> u32 {
    let bit = |on: bool, flag: u32| if on { flag } else { 0 };
    bit(e.ambient, effect_flag::AMBIENT)
        | bit(!e.visible, effect_flag::HIDE_PARTICLES)
        | bit(!e.show_icon, effect_flag::HIDE_ICON)
}

pub(super) fn effect_instance(effect: &EffectSpec) -> api::Result<EffectInstance> {
    if (effect.size as usize) < size_of::<EffectSpec>()
        || effect.duration_ticks < -1
        || !(0..=255).contains(&effect.amplifier)
        || effect.flags > 7
    {
        return Err(Error::invalid("the effect spec is out of range"));
    }
    let name = keys::require(effect.effect)?;
    instance_of(name, effect.duration_ticks, effect.amplifier, effect.flags).map_err(Error::code)
}

fn instance_of(effect: &str, duration: i32, amplifier: i32, flags: u32) -> Result<EffectInstance> {
    use soulshale_game::effect::instance::INFINITE;
    let known = effect_flag::AMBIENT | effect_flag::HIDE_PARTICLES | effect_flag::HIDE_ICON;
    if (duration <= 0 && duration != INFINITE)
        || !(0..=255).contains(&amplifier)
        || flags & !known != 0
    {
        return Err(status::INVALID_ARGUMENT);
    }
    let effect = mob_effect(effect)?;
    Ok(EffectInstance::with_flags(
        effect,
        duration,
        amplifier,
        flags & effect_flag::AMBIENT != 0,
        flags & effect_flag::HIDE_PARTICLES == 0,
        flags & effect_flag::HIDE_ICON == 0,
    ))
}

/// A `minecraft:mob_effect` by id.
fn mob_effect(name: &str) -> Result<MobEffect> {
    soulshale_data::registry::MOB_EFFECT
        .id(name)
        .and_then(|id| MobEffect::from_id(i32::from(id)))
        .ok_or(status::INVALID_ARGUMENT)
}

/// `/effect give`: `INVALID_ARGUMENT` for an entity that cannot have the effect. A weaker
/// effect than the one it has changes nothing, as in Vanilla.
pub(super) fn effect_target(
    entities: &Entities,
    data: Option<&soulshale_gamedata::GameData>,
    entity: u128,
    instance: &EffectInstance,
) -> Result<soulshale_world::entity::EntityId> {
    let id = any_entity(entities, entity)?;
    let kind = entities.store.get(id).ok_or(status::NOT_FOUND)?.kind();
    if entities.effects(id).is_none()
        || !soulshale_game::effect::can_be_affected(data, kind, instance.effect)
        || soulshale_game::effect::refuses_all_effects(kind)
    {
        return Err(status::INVALID_ARGUMENT);
    }
    Ok(id)
}

/// `/effect clear`: one effect or all of them; removing what the entity does not have is no
/// error.
pub(super) fn remove_effect(
    effects: &mut soulshale_game::effect::ActiveEffects,
    effect: Option<&str>,
) -> Result<()> {
    let only = effect.map(mob_effect).transpose()?;
    match only {
        Some(effect) => effects.remove(effect),
        None => effects.clear(),
    };
    Ok(())
}
