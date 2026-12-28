//! A mob's computed attribute values within the server's limits.

use super::{apply_mob_modifiers, attr_field};
use crate::effect::attribute::{Attribute, Modifiers};
use crate::effect::limits::AttributeLimits;
use crate::state::mob::Attrs;

/// The attributes with a field in [`Attrs`].
const FIELDS: [Attribute; 19] = [
    Attribute::AIR_DRAG_MODIFIER,
    Attribute::ARMOR_TOUGHNESS,
    Attribute::ATTACK_KNOCKBACK,
    Attribute::EXPLOSION_KNOCKBACK_RESISTANCE,
    Attribute::FLYING_SPEED,
    Attribute::FRICTION_MODIFIER,
    Attribute::MOVEMENT_EFFICIENCY,
    Attribute::STEP_HEIGHT,
    Attribute::WATER_MOVEMENT_EFFICIENCY,
    Attribute::MOVEMENT_SPEED,
    Attribute::ATTACK_DAMAGE,
    Attribute::MAX_HEALTH,
    Attribute::SAFE_FALL_DISTANCE,
    Attribute::FOLLOW_RANGE,
    Attribute::KNOCKBACK_RESISTANCE,
    Attribute::ARMOR,
    Attribute::GRAVITY,
    Attribute::JUMP_STRENGTH,
    Attribute::FALL_DAMAGE_MULTIPLIER,
];

/// `attrs` with every value in its attribute's range.
pub(super) fn clamped(attrs: &Attrs, limits: &Modifiers) -> Attrs {
    let mut out = *attrs;
    for a in FIELDS {
        if let Some(field) = attr_field(&mut out, a) {
            *field = limits.sanitize(a, *field);
        }
    }
    out
}

/// A mob gets the highest attribute values of the server when it is loaded or enters a world;
/// where they are below what it started with, its values and its health follow.
pub(crate) fn enter_world(m: &mut crate::state::MobData, limits: &AttributeLimits) {
    m.effects.modifiers.set_limits(limits);
    if m.base_attrs.is_none() && clamped(&m.attrs, &m.effects.modifiers) != m.attrs {
        apply_mob_modifiers(m, &FIELDS);
    }
}
