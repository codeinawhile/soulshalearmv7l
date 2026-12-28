//! How `entities.get` and `get_many` tag the properties the bridge reads as numbers.

use soulshale_abi::entities::prop;
use soulshale_abi::{Str, Uuid, Value, Vec3, key, value_tag};

/// The value type ([`value_tag`]) of a property.
fn prop_tag(p: u32) -> u32 {
    match p {
        prop::NO_GRAVITY
        | prop::SILENT
        | prop::GLOWING
        | prop::INVULNERABLE
        | prop::NO_AI
        | prop::PERSISTENT
        | prop::CUSTOM_NAME_VISIBLE
        | prop::INVISIBLE
        | prop::ON_GROUND
        | prop::SNEAKING
        | prop::SPRINTING
        | prop::GLIDING
        | prop::SWIMMING
        | prop::TAMED
        | prop::PLAYING_DEAD
        | prop::SHIVERING
        | prop::CHARGING
        | prop::NPC_AI
        | prop::NAVIGATING
        | prop::JUMP
        | prop::NPC_LISTED
        | prop::PLAYER_FLYING
        | prop::PLAYER_MAY_FLY
        | prop::PLAYER_SLEEPING_IGNORED
        | prop::PLAYER_TIME_FIXED
        | prop::VISIBLE_BY_DEFAULT
        | prop::READY_TO_SHEAR
        | prop::COLLIDABLE
        | prop::AWARE
        | prop::MOB_PICKUP
        | prop::ARMOR_STAND_TICKS
        | prop::ARMOR_STAND_MOVES
        | prop::MINECART_SLOW_WHEN_EMPTY
        | prop::SAVED => value_tag::BOOL,
        prop::FIRE_TICKS
        | prop::FREEZE_TICKS
        | prop::AIR
        | prop::AGE
        | prop::TICKS_LIVED
        | prop::PORTAL_COOLDOWN
        | prop::NETWORK_ID
        | prop::POSE
        | prop::ITEM_USE_HAND
        | prop::ITEM_USE_REMAINING
        | prop::ITEM_USE_START
        | prop::ITEM_USE_END
        | prop::NO_DAMAGE_TICKS
        | prop::MAX_NO_DAMAGE_TICKS
        | prop::PLAYER_FOOD
        | prop::PLAYER_XP_LEVEL
        | prop::PLAYER_XP_TOTAL
        | prop::PLAYER_GAME_MODE
        | prop::PLAYER_SELECTED_SLOT
        | prop::PLAYER_TIME
        | prop::PLAYER_WEATHER
        | prop::INCENDIARY
        | prop::MAX_AIR
        | prop::MAX_DOMESTICATION
        | prop::PLAYER_SATURATED_REGEN_RATE
        | prop::PLAYER_UNSATURATED_REGEN_RATE
        | prop::PLAYER_STARVATION_RATE
        | prop::SPELL
        | prop::ANGER_END => value_tag::INT,
        _ => value_tag::FLOAT,
    }
}

/// A property's value as a tagged value.
#[allow(
    clippy::cast_possible_truncation,
    reason = "integer properties are whole numbers far inside i64"
)]
pub(crate) fn tagged(p: u32, v: f64) -> Value {
    let tag = prop_tag(p);
    Value {
        tag,
        i: if tag == value_tag::FLOAT { 0 } else { v as i64 },
        f: v,
        v: Vec3 {
            x: 0.0,
            y: 0.0,
            z: 0.0,
        },
        uuid: Uuid::NIL,
        key: key::NONE,
        text: Str::new(""),
    }
}
