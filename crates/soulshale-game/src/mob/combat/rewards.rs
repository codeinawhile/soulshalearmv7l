//! What the killer's enchantments change of a mob's experience and equipment drops.

use super::{DamageSource, Entities, EntityId, Level};

/// `EnchantmentHelper.processMobExperience`: the `mob_experience` effects of a living
/// killer's equipment change the experience of the killed mob.
pub(super) fn mob_experience(
    data: Option<&soulshale_gamedata::GameData>,
    level: Option<&Level>,
    ents: &mut Entities,
    types: &crate::state::damage::DamageTypes,
    killed: EntityId,
    killer: Option<EntityId>,
    amount: i32,
) -> i32 {
    use crate::item::{EquipmentSlot, ItemStack};
    let combat = super::super::attack::combat_data(data);
    let Some(killer) = killer.filter(|_| combat.enchants.has_mob_experience()) else {
        return amount;
    };
    let equipment: Vec<(EquipmentSlot, ItemStack)> = if let Some(p) = ents.player(killer) {
        crate::entity_data::EQUIPMENT_SLOTS
            .iter()
            .map(|&s| (s, p.inventory.equipment(s).clone()))
            .collect()
    } else if let Some(m) = ents.mob(killer) {
        (0..8)
            .filter_map(EquipmentSlot::from_ordinal)
            .map(|s| (s, m.equipment.get(s).clone()))
            .collect()
    } else {
        return amount;
    };
    let equipment: Vec<(EquipmentSlot, &ItemStack)> = equipment
        .iter()
        .filter(|(_, s)| !s.is_empty())
        .map(|(slot, s)| (*slot, s))
        .collect();
    let tags: &dyn soulshale_gamedata::predicate::EntityTags = combat;
    // `Enchantment.entityContext`: only the killed mob and its position.
    let cx = soulshale_gamedata::enchant::EnchantContext {
        types,
        tags,
        this: super::super::attack::facts(data, ents, killed),
        attacker: None,
        direct_attacker: None,
        attacking_player: None,
        source: None,
        raining: level.is_some_and(Level::is_raining),
        thundering: level.is_some_and(Level::is_thundering),
        location: super::super::attack::origin(level, ents, killed),
        enchantment_active: None,
        block_state: None,
    };
    let Some(m) = ents.mob_mut(killed) else {
        return amount;
    };
    combat
        .enchants
        .mob_experience(data, &equipment, &cx, &mut m.random, amount)
}

/// `EnchantmentHelper.processEquipmentDropChance` for each slot with a drop chance: the
/// `equipment_drops` effects (Looting) of a living killer's equipment change the chances.
pub(super) fn equipment_drop_chances(
    data: Option<&soulshale_gamedata::GameData>,
    level: Option<&Level>,
    ents: &mut Entities,
    types: &crate::state::damage::DamageTypes,
    source: &DamageSource,
    chances: [f32; 8],
) -> [f32; 8] {
    use crate::item::{EquipmentSlot, ItemStack};
    let combat = super::super::attack::combat_data(data);
    let Some(killer) = source
        .cause
        .filter(|_| combat.enchants.has_equipment_drops())
    else {
        return chances;
    };
    let equipment: Vec<(EquipmentSlot, ItemStack)> = if let Some(p) = ents.player(killer) {
        crate::entity_data::EQUIPMENT_SLOTS
            .iter()
            .map(|&s| (s, p.inventory.equipment(s).clone()))
            .collect()
    } else if let Some(m) = ents.mob(killer) {
        (0..8)
            .filter_map(EquipmentSlot::from_ordinal)
            .map(|s| (s, m.equipment.get(s).clone()))
            .collect()
    } else {
        return chances;
    };
    let equipment: Vec<(EquipmentSlot, &ItemStack)> = equipment
        .iter()
        .filter(|(_, s)| !s.is_empty())
        .map(|(slot, s)| (*slot, s))
        .collect();
    let tags: &dyn soulshale_gamedata::predicate::EntityTags = combat;
    // `Enchantment.damageContext` with the killer as the entity (as Vanilla passes it).
    let cx = super::super::attack::damage_context(data, level, ents, types, tags, killer, source);
    let random: &mut dyn soulshale_gamedata::enchant::FloatRandom = if ents.player(killer).is_some()
    {
        match ents.player_mut(killer) {
            Some(p) => &mut p.survival.random,
            None => return chances,
        }
    } else {
        match ents.mob_mut(killer) {
            Some(m) => &mut m.random,
            None => return chances,
        }
    };
    chances.map(|c| {
        if c == 0.0 {
            c
        } else {
            combat
                .enchants
                .equipment_drop_chance(data, &equipment, &cx, random, c)
        }
    })
}
