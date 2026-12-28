//! Entity type facts and attributes.

pub use crate::generated::entities::{ATTRIBUTES, ENTITY_TYPES, ids};

/// An entity type (registry id of `minecraft:entity_type`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct EntityTypeId(pub u16);

/// Static facts of an entity type.
#[derive(Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the independent flags of Vanilla's `EntityType` builder"
)]
pub struct EntityTypeInfo {
    pub name: &'static str,
    /// Mob category (`monster`, `creature`, `misc`, …).
    pub category: &'static str,
    pub width: f32,
    pub height: f32,
    pub eye_height: f32,
    pub fixed_size: bool,
    pub fire_immune: bool,
    pub summonable: bool,
    pub can_spawn_far_from_player: bool,
    /// Client tracking range in chunks.
    pub tracking_range: u32,
    /// Ticks between movement updates (`i32::MAX` = never).
    pub update_interval: i32,
    pub track_deltas: bool,
    /// Default attribute base values: (attribute id, base value).
    pub attributes: &'static [(u16, f64)],
    /// The passenger points of the type's dimensions (`EntityAttachment.PASSENGER`; the
    /// fallback is the top of the box).
    pub passenger_attachments: &'static [[f64; 3]],
    /// The vehicle point (`EntityAttachment.VEHICLE`, the feet unless set).
    pub vehicle_attachment: [f64; 3],
    /// `BABY_DIMENSIONS` of the type's class, when it has its own (else a baby is the type's
    /// dimensions at the age scale).
    pub baby: Option<BabyDimensions>,
}

/// Own dimensions of a baby (`BABY_DIMENSIONS`) with their attachment points.
#[derive(Debug)]
pub struct BabyDimensions {
    pub width: f32,
    pub height: f32,
    pub eye_height: f32,
    pub passenger_attachments: &'static [[f64; 3]],
    pub vehicle_attachment: [f64; 3],
}

/// An attribute (registry id of `minecraft:attribute`) with its default.
#[derive(Debug)]
pub struct AttributeInfo {
    pub name: &'static str,
    pub default: f64,
    pub syncable: bool,
    /// `Attribute.Sentiment` in lower case: `positive`, `neutral` or `negative`.
    pub sentiment: &'static str,
}

/// `RangedAttribute` minimum and maximum in Vanilla, by registry id like [`ATTRIBUTES`].
pub const ATTRIBUTE_RANGES: [(f64, f64); 40] = [
    (0.0, 2048.0),     // air_drag_modifier
    (0.0, 30.0),       // armor
    (0.0, 20.0),       // armor_toughness
    (0.0, 2048.0),     // attack_damage
    (0.0, 5.0),        // attack_knockback
    (0.0, 1024.0),     // attack_speed
    (0.0, 512.0),      // below_name_distance
    (0.0, 1024.0),     // block_break_speed
    (0.0, 64.0),       // block_interaction_range
    (0.0, 1.0),        // bounciness
    (0.0, 1024.0),     // burning_time
    (0.0, 32.0),       // camera_distance
    (0.0, 1.0),        // explosion_knockback_resistance
    (0.0, 64.0),       // entity_interaction_range
    (0.0, 100.0),      // fall_damage_multiplier
    (0.0, 1024.0),     // flying_speed
    (0.0, 2048.0),     // follow_range
    (0.0, 2048.0),     // friction_modifier
    (-1.0, 1.0),       // gravity
    (0.0, 32.0),       // jump_strength
    (-2.0, 1.0),       // knockback_resistance
    (-1024.0, 1024.0), // luck
    (0.0, 2048.0),     // max_absorption
    (1.0, 1024.0),     // max_health
    (0.0, 1024.0),     // mining_efficiency
    (0.0, 1.0),        // movement_efficiency
    (0.0, 1024.0),     // movement_speed
    (0.0, 512.0),      // name_tag_distance
    (0.0, 1024.0),     // oxygen_bonus
    (-1024.0, 1024.0), // safe_fall_distance
    (0.0625, 16.0),    // scale
    (0.0, 1.0),        // sneaking_speed
    (0.0, 1.0),        // spawn_reinforcements
    (0.0, 10.0),       // step_height
    (0.0, 20.0),       // submerged_mining_speed
    (0.0, 1.0),        // sweeping_damage_ratio
    (0.0, 2048.0),     // tempt_range
    (0.0, 1.0),        // water_movement_efficiency
    (0.0, 6.0e7),      // waypoint_transmit_range
    (0.0, 6.0e7),      // waypoint_receive_range
];

impl EntityTypeId {
    #[inline]
    pub fn info(self) -> &'static EntityTypeInfo {
        &ENTITY_TYPES[usize::from(self.0)]
    }

    #[inline]
    pub fn name(self) -> &'static str {
        self.info().name
    }

    /// `entity instanceof LivingEntity` by type: exactly the types with attributes (players,
    /// armor stands, mannequins, every mob, also the `misc` ones like villagers and golems).
    #[inline]
    pub fn is_living(self) -> bool {
        !self.info().attributes.is_empty()
    }

    /// Looks an entity type up by its registry name.
    pub fn by_name(name: &str) -> Option<Self> {
        crate::registry::ENTITY_TYPE.id(name).map(Self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base(entity: &str, attribute: &str) -> f64 {
        let id = ATTRIBUTES
            .iter()
            .position(|a| a.name == attribute)
            .and_then(|i| u16::try_from(i).ok())
            .expect("attribute");
        let info = EntityTypeId::by_name(entity).expect("entity").info();
        info.attributes
            .iter()
            .find(|(a, _)| *a == id)
            .map(|&(_, v)| v)
            .expect("base value")
    }

    /// Float attribute values Vanilla widens to double (`0.23F`, `0.42F`) reach the tables
    /// bit-exactly: the data pipeline parses the extractor's 17 digits correctly rounded.
    #[test]
    fn float_attributes_are_bit_exact() {
        assert_eq!(
            base("minecraft:sheep", "minecraft:movement_speed").to_bits(),
            f64::from(0.23_f32).to_bits()
        );
        assert_eq!(
            base("minecraft:sheep", "minecraft:jump_strength").to_bits(),
            f64::from(0.42_f32).to_bits()
        );
    }
}
