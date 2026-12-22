//! The enchantments of a hurt player's equipment: their damage protection and immunity
//! (`EnchantmentHelper`), moved out of the parent module to keep it within the file size limit.

use soulshale_gamedata::predicate::EntityFacts;
use soulshale_world::entity::{EntityId, EntityMut};

use super::Env;
use crate::state::PlayerData;
use crate::state::damage::{Attackers, DamageSource, tag};

/// What the hurt of a player reads of the entities behind its damage source.
#[derive(Clone, Copy, Default)]
pub struct HitFacts<'a> {
    /// The armour effectiveness of the source's weapon (Breach, see
    /// [`crate::mob::attack::armor_effectiveness`]).
    pub armor: Option<&'a dyn Fn(f32) -> f32>,
    /// `None` when no enchantment of the player asks for them.
    pub attackers: Option<&'a Attackers>,
}

impl std::fmt::Debug for HitFacts<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HitFacts")
            .field("attackers", &self.attackers)
            .finish_non_exhaustive()
    }
}

/// `EnchantmentHelper.getDamageProtection` of a player's equipment.
pub(super) fn protection(
    entity: &EntityMut<'_>,
    player: &PlayerData,
    env: &mut Env<'_>,
    source: &DamageSource,
    attackers: Option<&Attackers>,
) -> f32 {
    let data = env.data;
    with_damage_context(
        entity,
        player,
        env,
        source,
        attackers,
        |enchants, equipment, cx, random| enchants.damage_protection(data, equipment, cx, random),
    )
    .unwrap_or(0.0)
}

/// [`protection`] for the plugins' damage event, before the damage: 0 for damage that
/// bypasses effects or enchantments; chance conditions count as met and the level random is
/// left alone.
pub(super) fn protection_preview(
    entity: &EntityMut<'_>,
    player: &PlayerData,
    env: &mut Env<'_>,
    source: &DamageSource,
    attackers: Option<&Attackers>,
) -> f32 {
    let data = env.data;
    let types = env.types;
    if types.is(source.kind, tag::BYPASSES_EFFECTS)
        || types.is(source.kind, tag::BYPASSES_ENCHANTMENTS)
    {
        return 0.0;
    }
    with_damage_context(
        entity,
        player,
        env,
        source,
        attackers,
        |enchants, equipment, cx, _| {
            enchants.damage_protection(
                data,
                equipment,
                cx,
                &mut soulshale_gamedata::enchant::MetChances,
            )
        },
    )
    .unwrap_or(0.0)
}

/// `EnchantmentHelper.isImmuneToDamage` of a player's equipment (Frost Walker on magma).
pub(super) fn immune_to_damage(
    entity: &EntityMut<'_>,
    player: &PlayerData,
    env: &mut Env<'_>,
    source: &DamageSource,
    attackers: Option<&Attackers>,
) -> bool {
    let data = env.data;
    with_damage_context(
        entity,
        player,
        env,
        source,
        attackers,
        |enchants, equipment, cx, random| enchants.immune_to_damage(data, equipment, cx, random),
    )
    .unwrap_or(false)
}

/// Runs `f` with the enchantment context of `source` hurting the player and its non-empty
/// equipment; `None` without equipment.
fn with_damage_context<R>(
    entity: &EntityMut<'_>,
    player: &PlayerData,
    env: &mut Env<'_>,
    source: &DamageSource,
    attackers: Option<&Attackers>,
    f: impl FnOnce(
        &soulshale_gamedata::enchant::Enchantments,
        &[(crate::item::EquipmentSlot, &crate::item::ItemStack)],
        &soulshale_gamedata::enchant::EnchantContext<'_>,
        &mut dyn soulshale_gamedata::enchant::FloatRandom,
    ) -> R,
) -> Option<R> {
    let data = env.data?;
    let equipment: Vec<(crate::item::EquipmentSlot, &crate::item::ItemStack)> =
        crate::entity_data::EQUIPMENT_SLOTS
            .iter()
            .map(|&s| (s, player.inventory.equipment(s)))
            .filter(|(_, s)| !s.is_empty())
            .collect();
    if equipment.is_empty() {
        return None;
    }
    let this = crate::state::player::facts::player_facts(entity, player);
    // The player hurts itself (`damage_entity` of its own item).
    let own = entity.as_ref().id();
    let of = |id: Option<EntityId>, facts: Option<EntityFacts>| {
        if id == Some(own) { Some(this) } else { facts }
    };
    let cause = of(source.cause, attackers.and_then(|a| a.cause));
    let direct = of(source.direct, attackers.and_then(|a| a.direct));
    let cx = soulshale_gamedata::enchant::EnchantContext {
        types: env.types,
        tags: data,
        this: Some(this),
        attacker: cause,
        direct_attacker: direct,
        attacking_player: cause.filter(|c| c.player.is_some()),
        source: Some(soulshale_gamedata::predicate::SourceFacts {
            kind: source.kind,
            is_direct: source.is_direct(),
            direct,
            cause,
        }),
        raining: env.level.is_some_and(crate::state::Level::is_raining),
        thundering: env.level.is_some_and(crate::state::Level::is_thundering),
        location: env.level.map(|l| {
            let level: &dyn soulshale_gamedata::enchant::LocationWorld = l;
            (entity.as_ref().pos(), level)
        }),
        enchantment_active: None,
        block_state: None,
    };
    Some(f(&data.enchants, &equipment, &cx, env.random))
}
