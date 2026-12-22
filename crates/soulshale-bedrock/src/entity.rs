//! Java entities as Bedrock actors: type identifiers and the entity data (metadata) that has a
//! Bedrock counterpart.

use rustc_hash::FxHashSet;
use soulshale_protocol::codec::Reader;
use soulshale_protocol::item::ItemStack;

/// Java entity names whose Bedrock identifier differs (all others keep their name when the
/// client knows it).
const RENAMED: &[(&str, &str)] = &[
    ("minecraft:experience_orb", "minecraft:xp_orb"),
    ("minecraft:zombified_piglin", "minecraft:zombie_pigman"),
    ("minecraft:end_crystal", "minecraft:ender_crystal"),
    ("minecraft:eye_of_ender", "minecraft:eye_of_ender_signal"),
    ("minecraft:firework_rocket", "minecraft:fireworks_rocket"),
    ("minecraft:experience_bottle", "minecraft:xp_bottle"),
    ("minecraft:fishing_bobber", "minecraft:fishing_hook"),
    ("minecraft:evoker_fangs", "minecraft:evocation_fang"),
    ("minecraft:evoker", "minecraft:evocation_illager"),
    ("minecraft:villager", "minecraft:villager_v2"),
    ("minecraft:zombie_villager", "minecraft:zombie_villager_v2"),
    ("minecraft:trident", "minecraft:thrown_trident"),
    ("minecraft:spectral_arrow", "minecraft:arrow"),
    ("minecraft:potion", "minecraft:splash_potion"),
    ("minecraft:snow_golem", "minecraft:snow_golem"),
    ("minecraft:mooshroom", "minecraft:mooshroom"),
    (
        "minecraft:command_block_minecart",
        "minecraft:command_block_minecart",
    ),
    ("minecraft:furnace_minecart", "minecraft:minecart"),
    ("minecraft:spawner_minecart", "minecraft:minecart"),
    ("minecraft:illusioner", "minecraft:evocation_illager"),
    ("minecraft:giant", "minecraft:zombie"),
    ("minecraft:wind_charge", "minecraft:wind_charge_projectile"),
    (
        "minecraft:breeze_wind_charge",
        "minecraft:breeze_wind_charge_projectile",
    ),
];

/// The Bedrock identifier of a Java entity type, if the client knows one.
pub fn bedrock_identifier(java: &str, known: &FxHashSet<String>) -> Option<String> {
    let name = bedrock_name(java)?;
    known.contains(&name).then_some(name)
}

/// The Bedrock identifier a Java entity type would have.
pub fn bedrock_name(java: &str) -> Option<String> {
    RENAMED
        .iter()
        .find(|(j, _)| *j == java)
        .map(|(_, b)| (*b).to_owned())
        .or_else(|| {
            let base = java.strip_prefix("minecraft:")?;
            if base.ends_with("_chest_boat") {
                Some("minecraft:chest_boat".to_owned())
            } else if base.ends_with("_boat") || base.ends_with("_raft") {
                Some("minecraft:boat".to_owned())
            } else {
                Some(java.to_owned())
            }
        })
}

/// Java's shared entity flags (data index 0).
pub mod shared {
    pub const ON_FIRE: u8 = 0x01;
    pub const CROUCHING: u8 = 0x02;
    pub const SPRINTING: u8 = 0x08;
    pub const SWIMMING: u8 = 0x10;
    pub const INVISIBLE: u8 = 0x20;
    pub const FALL_FLYING: u8 = 0x80;
}

/// The Java entity data values the frontend translates.
#[derive(Debug, Clone, Default, PartialEq)]
#[allow(
    clippy::option_option,
    reason = "an update of entity data: `None` leaves a field, `Some(None)` clears it"
)]
pub struct Data {
    pub flags: Option<u8>,
    pub custom_name: Option<Option<String>>,
    pub name_visible: Option<bool>,
    pub item: Option<ItemStack>,
    /// `AgeableMob.DATA_BABY_ID` (index 16, a boolean on mobs).
    pub baby: Option<bool>,
    /// Fuse of primed TNT (index 8) or a sulfur cube (index 19, -1: not lit).
    pub fuse: Option<i32>,
    /// `FishingHook.DATA_HOOKED_ENTITY` (index 8): the hooked entity's id + 1 (0: none).
    pub hooked: Option<i32>,
    /// `LivingEntity.DATA_EFFECT_PARTICLES` (index 10) as one RGB colour (0: none).
    pub effect_color: Option<i32>,
    /// `Sheep.DATA_WOOL_ID` (index 18; 17 is `AgeableMob.AGE_LOCKED`): colour and the sheared bit.
    pub wool: Option<u8>,
    /// `VillagerData`: type, profession and level ids.
    pub villager: Option<[i32; 3]>,
    /// The item of an item frame (index 9).
    pub frame_item: Option<ItemStack>,
    /// The item rotation of an item frame (index 10, 0-7).
    pub frame_rotation: Option<i32>,
    /// The `painting_variant` id of a painting (index 9).
    pub painting: Option<i32>,
    /// The text of a text display (index 23), plain.
    pub text: Option<String>,
    /// The width and height of an interaction (indices 8 and 9).
    pub width: Option<f32>,
    pub height: Option<f32>,
    /// The client flags of an armor stand (index 15: small, arms, no base plate, marker).
    pub stand_flags: Option<u8>,
    /// `DATA_NO_GRAVITY` (index 5).
    pub no_gravity: Option<bool>,
    /// `DATA_POSE` (index 6), the `Pose` id.
    pub pose: Option<u8>,
    /// `DATA_LIVING_ENTITY_FLAGS` (index 8 of living entities: using an item, off hand,
    /// spin attack).
    pub living_flags: Option<u8>,
    /// `SLEEPING_POS_ID` (index 14 of living entities): the bed of a sleeping entity.
    pub sleeping_pos: Option<Option<[i32; 3]>>,
    /// `DATA_PLAYER_ABSORPTION_ID` (index 17 of players).
    pub absorption: Option<f32>,
    /// `DATA_TICKS_FROZEN` (index 7).
    pub frozen: Option<i32>,
    /// The parrot variants on the left and right shoulder of a player (indices 19 and 20).
    pub shoulders: [Option<Option<i32>>; 2],
    /// `DATA_ATTACHED_TO_TARGET` (index 9 of firework rockets): the entity a rocket boosts.
    pub attached: Option<Option<i32>>,
    /// `DATA_HEALTH_ID` (index 9 of living entities).
    pub health: Option<f32>,
    /// `TamableAnimal.DATA_FLAGS_ID` (index 18 of a [`Pet`]: [`pet::SITTING`], [`pet::TAME`]).
    pub tame: Option<u8>,
    /// `TamableAnimal.DATA_OWNERUUID_ID` (index 19 of a [`Pet`]).
    pub owner: Option<Option<u128>>,
    /// The collar `DyeColor` id of a wolf or cat.
    pub collar: Option<u8>,
    /// The Java variant id of a [`Pet`] (a registry id, a parrot's `Parrot.Variant`).
    pub variant: Option<i32>,
    /// What the entity properties of a mob come from ([`crate::properties`]).
    pub mob: crate::properties::JavaData,
}

/// The tamable animals whose sitting, variant and collar Bedrock shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pet {
    Wolf,
    Cat,
    Parrot,
}

/// `TamableAnimal` flags and the collar colour of a new pet.
pub mod pet {
    pub const SITTING: u8 = 0x01;
    pub const TAME: u8 = 0x04;
    /// `DyeColor.RED`, the collar a pet is tamed with.
    pub const DEFAULT_COLLAR: u8 = 14;
}

impl Pet {
    /// The pet of a Java entity type.
    pub fn of(kind: &str) -> Option<Self> {
        match kind {
            "minecraft:wolf" => Some(Self::Wolf),
            "minecraft:cat" => Some(Self::Cat),
            "minecraft:parrot" => Some(Self::Parrot),
            _ => None,
        }
    }

    /// The data indices of the collar and the variant.
    fn indices(self) -> (Option<u8>, u8) {
        match self {
            Self::Wolf => (Some(21), 23),
            Self::Cat => (Some(23), 20),
            Self::Parrot => (None, 20),
        }
    }

    /// Whether the pet wears a collar when tame.
    pub fn has_collar(self) -> bool {
        self.indices().0.is_some()
    }

    /// The Java variant registry (`None`: a parrot's plain id).
    pub fn registry(self) -> Option<&'static str> {
        match self {
            Self::Wolf => Some("minecraft:wolf_variant"),
            Self::Cat => Some("minecraft:cat_variant"),
            Self::Parrot => None,
        }
    }

    /// The Bedrock `VARIANT` of the Java default variant, which Java does not send
    /// (`pale` wolf, `black` cat, `red_blue` parrot).
    pub fn default_variant(self) -> i32 {
        match self {
            Self::Cat => 1,
            Self::Wolf | Self::Parrot => 0,
        }
    }

    /// The Bedrock `VARIANT` of a Java wolf or cat variant name, or of a parrot's variant id
    /// (the same order on both editions).
    pub fn bedrock_variant(self, java: &str, id: i32) -> Option<i32> {
        let name = java.strip_prefix("minecraft:").unwrap_or(java);
        let order: &[&str] = match self {
            Self::Parrot => return (0..=4).contains(&id).then_some(id),
            Self::Wolf => &[
                "pale", "ashen", "black", "chestnut", "rusty", "snowy", "spotted", "striped",
                "woods",
            ],
            Self::Cat => &[
                "white",
                "black",
                "red",
                "siamese",
                "british_shorthair",
                "calico",
                "persian",
                "ragdoll",
                "tabby",
                "all_black",
                "jellie",
            ],
        };
        order
            .iter()
            .position(|n| *n == name)
            .and_then(|i| i32::try_from(i).ok())
    }

    /// Records an int-like value (int, registry holder, dye colour) at `index`.
    fn read(self, d: &mut Data, index: u8, v: i32) {
        let (collar, variant) = self.indices();
        if collar == Some(index) {
            d.collar = u8::try_from(v).ok().filter(|c| *c < 16);
        } else if variant == index {
            d.variant = Some(v);
        }
    }
}

/// The data index of the baby flag of an entity type: 16, where some mobs have another flag
/// (a pillager celebrates, a ghast charges, a creaking can move ...).
fn baby_index(kind: &str) -> Option<u8> {
    match kind.strip_prefix("minecraft:")? {
        "piglin" => Some(17),
        "allay" | "bogged" | "cod" | "creaking" | "elder_guardian" | "evoker" | "ghast"
        | "guardian" | "illusioner" | "item" | "piglin_brute" | "pillager" | "pufferfish"
        | "ravager" | "salmon" | "skeleton" | "tadpole" | "tropical_fish" | "vindicator"
        | "witch" => None,
        _ => Some(16),
    }
}

/// `ArmadilloState.SCARED`.
pub const SCARED: i32 = 2;

/// `Pose.SWIMMING` (also crawling).
pub const POSE_SWIMMING: u8 = 3;

/// `Pose.SLEEPING`.
pub const POSE_SLEEPING: u8 = 2;

/// `Pose.FALL_FLYING`.
pub const POSE_FALL_FLYING: u8 = 1;

/// `Pose.SPIN_ATTACK`.
pub const POSE_SPIN_ATTACK: u8 = 4;

/// `Pose.CROUCHING`.
pub const POSE_CROUCHING: u8 = 5;

/// `Pose.DYING`.
pub const POSE_DYING: u8 = 7;

/// `Pose.ROARING` of a warden.
pub const POSE_ROARING: u8 = 11;

/// `Pose.SNIFFING` of a warden.
pub const POSE_SNIFFING: u8 = 12;

/// `Pose.EMERGING` of a warden.
pub const POSE_EMERGING: u8 = 13;

/// `Pose.DIGGING` of a warden.
pub const POSE_DIGGING: u8 = 14;

/// Serializer ids (`EntityDataSerializers` registration order of 26.3) read here.
mod serializer {
    pub const BYTE: i32 = 0;
    pub const INT: i32 = 1;
    pub const LONG: i32 = 2;
    pub const FLOAT: i32 = 3;
    pub const STRING: i32 = 4;
    pub const COMPONENT: i32 = 5;
    pub const OPTIONAL_COMPONENT: i32 = 6;
    pub const ITEM_STACK: i32 = 7;
    pub const BOOLEAN: i32 = 8;
    pub const ROTATIONS: i32 = 9;
    pub const BLOCK_POS: i32 = 10;
    pub const OPTIONAL_BLOCK_POS: i32 = 11;
    pub const DIRECTION: i32 = 12;
    pub const OPTIONAL_LIVING_ENTITY_REFERENCE: i32 = 13;
    pub const BLOCK_STATE: i32 = 14;
    pub const OPTIONAL_BLOCK_STATE: i32 = 15;
    pub const PARTICLE: i32 = 16;
    pub const PARTICLES: i32 = 17;
    pub const VILLAGER_DATA: i32 = 18;
    pub const OPTIONAL_UNSIGNED_INT: i32 = 19;
    pub const POSE: i32 = 20;
    /// 21-32: registry holders of the mob variants (cat ... zombie nautilus), a VarInt id.
    pub const FIRST_VARIANT: i32 = 21;
    pub const LAST_VARIANT: i32 = 32;
    pub const OPTIONAL_GLOBAL_POS: i32 = 33;
    pub const PAINTING_VARIANT: i32 = 34;
    /// 35-38: sniffer, armadillo, copper golem and weathering copper states.
    pub const FIRST_STATE: i32 = 35;
    pub const LAST_STATE: i32 = 38;
    pub const VECTOR3: i32 = 39;
    pub const QUATERNION: i32 = 40;
    pub const HUMANOID_ARM: i32 = 42;
    pub const DYE_COLOR: i32 = 43;
}

/// Reads a particle list (`PARTICLES`) and returns the colour of its first
/// `minecraft:entity_effect` (0 when there is none).
fn effect_particles(r: &mut Reader<'_>) -> soulshale_protocol::codec::Result<i32> {
    use soulshale_protocol::codec::Decode;
    let n = r.varint()?;
    if !(0..=256).contains(&n) {
        return Err(soulshale_protocol::codec::Error::Invalid("particle count"));
    }
    let effect = soulshale_data::registry::PARTICLE_TYPE.id("minecraft:entity_effect");
    let mut color = 0;
    for _ in 0..n {
        let p = soulshale_protocol::packets::play::clientbound::Particle::decode(r)?;
        if color == 0
            && effect.is_some_and(|e| i32::from(e) == p.kind)
            && let Some(argb) = p.options.first_chunk::<4>()
        {
            color = i32::from_be_bytes(*argb) & 0x00ff_ffff;
        }
    }
    Ok(color)
}

/// Reads the values of a Java `set_entity_data` of an entity of type `kind` (Java name) up to
/// the first value of a serializer it does not know (the rest is skipped).
#[allow(
    clippy::too_many_lines,
    reason = "one arm per entity data serializer, in protocol order"
)]
pub fn read_data(raw: &[u8], kind: &str) -> Data {
    use soulshale_protocol::codec::Decode;
    let is_item = kind == "minecraft:item";
    let is_tnt = kind == "minecraft:tnt";
    let is_sulfur = kind == "minecraft:sulfur_cube";
    let is_hook = kind == "minecraft:fishing_bobber";
    let is_sheep = kind == "minecraft:sheep";
    let is_frame = kind == "minecraft:item_frame" || kind == "minecraft:glow_item_frame";
    let is_text = kind == "minecraft:text_display";
    let is_interaction = kind == "minecraft:interaction";
    let is_stand = kind == "minecraft:armor_stand";
    let is_player = kind == "minecraft:player";
    let is_rocket = kind == "minecraft:firework_rocket";
    let pet = Pet::of(kind);
    let mob = crate::properties::mob(kind);
    let baby = baby_index(kind);
    let mut d = Data::default();
    let mut r = Reader::new(raw);
    for _ in 0..64 {
        let Ok(index) = r.u8() else {
            break;
        };
        if index == 0xff {
            break;
        }
        let Ok(serializer) = r.varint() else {
            break;
        };
        let ok = match serializer {
            serializer::BYTE => r.u8().map(|v| match index {
                0 => d.flags = Some(v),
                8 => d.living_flags = Some(v),
                18 if is_sheep => d.wool = Some(v),
                15 if is_stand => d.stand_flags = Some(v),
                18 if pet.is_some() => d.tame = Some(v),
                _ => {
                    if let Some(m) = mob {
                        m.read(&mut d.mob, index, i32::from(v));
                    }
                }
            }),
            serializer::INT => r.varint().map(|v| {
                if index == 7 {
                    d.frozen = Some(v);
                }
                if index == 8 && is_tnt || index == 19 && is_sulfur {
                    d.fuse = Some(v);
                }
                if index == 8 && is_hook {
                    d.hooked = Some(v);
                }
                if index == 10 && is_frame {
                    d.frame_rotation = Some(v);
                }
                if let Some(p) = pet {
                    p.read(&mut d, index, v);
                }
            }),
            serializer::LONG => r.varlong().map(|_| ()),
            serializer::FLOAT => r.f32().map(|v| match index {
                8 if is_interaction => d.width = Some(v),
                9 if is_interaction => d.height = Some(v),
                17 if is_player => d.absorption = Some(v),
                9 => d.health = Some(v),
                _ => {}
            }),
            serializer::STRING => r.string(32_767).map(|_| ()),
            serializer::COMPONENT => component(&mut r).map(|c| {
                if index == 23 && is_text {
                    d.text = Some(c.plain());
                }
            }),
            serializer::OPTIONAL_COMPONENT => match r.u8() {
                Ok(0) => {
                    if index == 2 {
                        d.custom_name = Some(None);
                    }
                    Ok(())
                }
                Ok(_) => component(&mut r).map(|c| {
                    if index == 2 {
                        d.custom_name = Some(Some(c.plain()));
                    }
                }),
                Err(e) => Err(e),
            },
            serializer::ITEM_STACK => ItemStack::decode_plain(&mut r).map(|s| {
                if index == 8 && is_item {
                    d.item = Some(s);
                } else if index == 9 && is_frame {
                    d.frame_item = Some(s);
                } else if let Some(m) = mob {
                    m.read(&mut d.mob, index, i32::from(s.item));
                }
            }),
            serializer::BOOLEAN => r.u8().map(|v| match index {
                3 => d.name_visible = Some(v != 0),
                5 => d.no_gravity = Some(v != 0),
                _ if baby == Some(index) => d.baby = Some(v != 0),
                _ => {
                    if let Some(m) = mob {
                        m.read(&mut d.mob, index, i32::from(v));
                    }
                }
            }),
            serializer::ROTATIONS => r.take(12).map(|_| ()),
            serializer::BLOCK_POS => r.i64().map(|_| ()),
            serializer::OPTIONAL_BLOCK_POS => match r.u8() {
                Ok(0) => {
                    if index == 14 {
                        d.sleeping_pos = Some(None);
                    }
                    Ok(())
                }
                Ok(_) => r.i64().map(|v| {
                    if index == 14 {
                        let p = soulshale_protocol::types::BlockPos::from_long(v);
                        d.sleeping_pos = Some(Some([p.x, p.y, p.z]));
                    }
                }),
                Err(e) => Err(e),
            },
            serializer::OPTIONAL_LIVING_ENTITY_REFERENCE => match r.u8() {
                Ok(0) => {
                    if index == 19 && pet.is_some() {
                        d.owner = Some(None);
                    }
                    Ok(())
                }
                Ok(_) => r.take(16).map(|b| {
                    if index == 19 && pet.is_some() {
                        d.owner = Some(b.try_into().ok().map(u128::from_be_bytes));
                    }
                }),
                Err(e) => Err(e),
            },
            serializer::PARTICLE => {
                soulshale_protocol::packets::play::clientbound::Particle::decode(&mut r).map(|_| ())
            }
            serializer::PARTICLES => effect_particles(&mut r).map(|c| {
                if index == 10 {
                    d.effect_color = Some(c);
                }
            }),
            serializer::VILLAGER_DATA => {
                (|| Ok([r.varint()?, r.varint()?, r.varint()?]))().map(|v| d.villager = Some(v))
            }
            serializer::OPTIONAL_GLOBAL_POS => match r.u8() {
                Ok(0) => Ok(()),
                Ok(_) => r.string(32_767).and_then(|_| r.i64()).map(|_| ()),
                Err(e) => Err(e),
            },
            // A holder: registry id + 1, 0 for an inline variant (not sent by the server).
            serializer::PAINTING_VARIANT => match r.varint() {
                Ok(0) => break,
                Ok(v) => {
                    d.painting = Some(v.wrapping_sub(1));
                    Ok(())
                }
                Err(e) => Err(e),
            },
            serializer::VECTOR3 => r.take(12).map(|_| ()),
            serializer::QUATERNION => r.take(16).map(|_| ()),
            serializer::POSE => r.varint().map(|v| {
                if index == 6 {
                    d.pose = u8::try_from(v).ok();
                }
            }),
            // Absent (0) or the value + 1.
            serializer::OPTIONAL_UNSIGNED_INT => r.varint().map(|v| {
                if is_rocket && index == 9 {
                    d.attached = Some((v > 0).then(|| v.saturating_sub(1)));
                }
                if is_player && (index == 19 || index == 20) {
                    let side = usize::from(index == 20);
                    if let Some(s) = d.shoulders.get_mut(side) {
                        *s = Some((v > 0).then(|| v.saturating_sub(1)));
                    }
                }
            }),
            serializer::FIRST_VARIANT..=serializer::LAST_VARIANT
            | serializer::FIRST_STATE..=serializer::LAST_STATE
            | serializer::DYE_COLOR => r.varint().map(|v| {
                if let Some(p) = pet {
                    p.read(&mut d, index, v);
                } else if let Some(m) = mob {
                    m.read(&mut d.mob, index, v);
                }
            }),
            serializer::DIRECTION
            | serializer::BLOCK_STATE
            | serializer::OPTIONAL_BLOCK_STATE
            | serializer::HUMANOID_ARM => r.varint().map(|_| ()),
            _ => break,
        };
        if ok.is_err() {
            break;
        }
    }
    d
}

/// Bedrock `VARIANT` (profession) and `MARK_VARIANT` (biome type) of Java villager data.
/// The Bedrock motif of a Java painting variant: the motifs before 1.21 in CamelCase, the
/// newer ones by their Java name.
pub fn painting_title(java: &str) -> String {
    const OLD: [&str; 30] = [
        "Kebab",
        "Aztec",
        "Alban",
        "Aztec2",
        "Bomb",
        "Plant",
        "Wasteland",
        "Wanderer",
        "Graham",
        "Pool",
        "Courbet",
        "Sunset",
        "Sea",
        "Creebet",
        "Match",
        "Bust",
        "Stage",
        "Void",
        "SkullAndRoses",
        "Wither",
        "Fighters",
        "Skeleton",
        "DonkeyKong",
        "Pointer",
        "Pigscene",
        "BurningSkull",
        "Earth",
        "Wind",
        "Water",
        "Fire",
    ];
    let path = java.strip_prefix("minecraft:").unwrap_or(java);
    let flat: String = path.chars().filter(|c| *c != '_').collect();
    OLD.iter()
        .find(|o| o.eq_ignore_ascii_case(&flat))
        .map_or_else(|| path.to_owned(), |o| (*o).to_owned())
}

pub fn villager_variants(data: [i32; 3]) -> (i32, i32) {
    use soulshale_data::registry::Registry;
    const PROFESSIONS: &[&str] = &[
        "none",
        "farmer",
        "fisherman",
        "shepherd",
        "fletcher",
        "librarian",
        "cartographer",
        "cleric",
        "armorer",
        "weaponsmith",
        "toolsmith",
        "butcher",
        "leatherworker",
        "mason",
        "nitwit",
    ];
    const TYPES: &[&str] = &[
        "plains", "desert", "jungle", "savanna", "snow", "swamp", "taiga",
    ];
    let name = |registry: &str, id: i32| {
        u16::try_from(id)
            .ok()
            .and_then(|i| Registry::by_name(registry)?.name(i))
            .map(|n| n.strip_prefix("minecraft:").unwrap_or(n))
    };
    let index = |list: &[&str], n: Option<&str>| {
        n.and_then(|n| list.iter().position(|p| *p == n))
            .and_then(|i| i32::try_from(i).ok())
            .unwrap_or(0)
    };
    (
        index(PROFESSIONS, name("minecraft:villager_profession", data[1])),
        index(TYPES, name("minecraft:villager_type", data[0])),
    )
}

/// Reads a network text component (NBT).
pub fn component(
    r: &mut Reader<'_>,
) -> soulshale_protocol::codec::Result<soulshale_protocol::text::Component> {
    <soulshale_protocol::text::Component as soulshale_protocol::codec::DecodeLimited>::decode_limited(
        r,
        1 << 18,
    )
}

/// Bedrock effect id of a Java mob effect name.
pub fn effect_id(java: &str) -> Option<i32> {
    let name = java.strip_prefix("minecraft:").unwrap_or(java);
    let i = EFFECT_NAMES.iter().position(|e| *e == name)?;
    i32::try_from(i).ok()?.checked_add(1)
}

/// Bedrock effect ids - 1 by Java effect name.
const EFFECT_NAMES: &[&str] = &[
    "speed",
    "slowness",
    "haste",
    "mining_fatigue",
    "strength",
    "instant_health",
    "instant_damage",
    "jump_boost",
    "nausea",
    "regeneration",
    "resistance",
    "fire_resistance",
    "water_breathing",
    "invisibility",
    "blindness",
    "night_vision",
    "hunger",
    "weakness",
    "poison",
    "wither",
    "health_boost",
    "absorption",
    "saturation",
    "levitation",
    "fatal_poison",
    "conduit_power",
    "slow_falling",
    "bad_omen",
    "hero_of_the_village",
    "darkness",
    "trial_omen",
    "wind_charged",
    "weaving",
    "oozing",
    "infested",
    "raid_omen",
];

/// The Java `mob_effect` registry id of a Bedrock effect id (0: none).
pub fn java_effect(bedrock: i32) -> Option<i32> {
    let i = usize::try_from(bedrock.checked_sub(1)?).ok()?;
    let java = EFFECT_NAMES.get(i)?;
    let id = soulshale_data::registry::Registry::by_name("minecraft:mob_effect")?.id(java)?;
    Some(i32::from(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapped_entities_exist_in_the_bedrock_data() {
        let known = crate::entity_types();
        for (java, bedrock) in RENAMED {
            assert!(
                known.contains(*bedrock) || *java == "minecraft:snow_golem",
                "{java} -> {bedrock} unknown"
            );
        }
        let r = soulshale_data::registry::Registry::by_name("minecraft:entity_type");
        let names: Vec<&str> = r
            .map(|r| {
                (0..r.len())
                    .filter_map(|i| r.name(u16::try_from(i).ok()?))
                    .collect()
            })
            .unwrap_or_default();
        let mapped = names
            .iter()
            .filter(|n| bedrock_identifier(n, &known).is_some())
            .count();
        // Nearly all Java entities have a Bedrock actor (displays, markers and the like do not).
        assert!(
            mapped * 10 >= names.len() * 8,
            "{mapped} of {}",
            names.len()
        );
        for n in [
            "minecraft:zombie",
            "minecraft:cow",
            "minecraft:tnt",
            "minecraft:falling_block",
            "minecraft:item",
            "minecraft:oak_boat",
        ] {
            assert!(bedrock_identifier(n, &known).is_some(), "{n}");
        }
        assert_eq!(effect_id("minecraft:speed"), Some(1));
        assert_eq!(effect_id("minecraft:raid_omen"), Some(36));
    }

    #[test]
    fn reads_flags_names_and_items() {
        let mut raw = vec![0u8, 0, shared::CROUCHING];
        raw.extend_from_slice(&[16, 8, 1]);
        raw.push(0xff);
        let d = read_data(&raw, "minecraft:zombie");
        assert_eq!(d.flags, Some(shared::CROUCHING));
        assert_eq!(d.baby, Some(true));
        // A charging ghast is no baby; a piglin has the flag after another one.
        assert_eq!(read_data(&[16, 8, 1, 0xff], "minecraft:ghast").baby, None);
        let d = read_data(&[16, 8, 1, 17, 8, 0, 0xff], "minecraft:piglin");
        assert_eq!(d.baby, Some(false));
    }

    #[test]
    fn reads_and_maps_tamed_pets() {
        let owner = 0x0123_4567_89ab_cdef_0011_2233_4455_6677u128;
        // Wolf: tame and sitting, owner, collar (blue) and the `woods` variant holder.
        let mut raw = vec![18u8, 0, pet::TAME | pet::SITTING, 19, 13, 1];
        raw.extend_from_slice(&owner.to_be_bytes());
        raw.extend_from_slice(&[21, 1, 11, 23, 23, 8, 0xff]);
        let d = read_data(&raw, "minecraft:wolf");
        assert_eq!(d.tame, Some(pet::TAME | pet::SITTING));
        assert_eq!(d.owner, Some(Some(owner)));
        assert_eq!(d.collar, Some(11));
        assert_eq!(d.variant, Some(8));
        // Cat: variant at 20, collar at 23; a horse's byte 18 is no tame flag.
        let d = read_data(
            &[18, 0, pet::TAME, 20, 21, 3, 23, 1, 4, 0xff],
            "minecraft:cat",
        );
        assert_eq!(
            (d.tame, d.variant, d.collar),
            (Some(pet::TAME), Some(3), Some(4))
        );
        assert_eq!(read_data(&[18, 0, 4, 0xff], "minecraft:horse").tame, None);
        let d = read_data(&[18, 0, 1, 20, 1, 3, 0xff], "minecraft:parrot");
        assert_eq!((d.tame, d.variant, d.collar), (Some(1), Some(3), None));

        assert_eq!(Pet::Wolf.bedrock_variant("minecraft:pale", 3), Some(0));
        assert_eq!(Pet::Wolf.bedrock_variant("minecraft:ashen", 0), Some(1));
        assert_eq!(Pet::Wolf.bedrock_variant("minecraft:woods", 8), Some(8));
        assert_eq!(Pet::Cat.bedrock_variant("minecraft:tabby", 9), Some(8));
        assert_eq!(Pet::Cat.bedrock_variant("minecraft:black", 1), Some(1));
        assert_eq!(Pet::Cat.bedrock_variant("minecraft:all_black", 0), Some(9));
        assert_eq!(Pet::Cat.bedrock_variant("minecraft:jellie", 4), Some(10));
        assert_eq!(Pet::Parrot.bedrock_variant("", 4), Some(4));
        assert_eq!(Pet::Wolf.bedrock_variant("minecraft:unknown", 9), None);
        // Every Java wolf and cat variant (26.3) has its own Bedrock one.
        let wolves = [
            "ashen", "black", "chestnut", "pale", "rusty", "snowy", "spotted", "striped", "woods",
        ];
        let cats = [
            "all_black",
            "black",
            "british_shorthair",
            "calico",
            "jellie",
            "persian",
            "ragdoll",
            "red",
            "siamese",
            "tabby",
            "white",
        ];
        for (p, names) in [(Pet::Wolf, &wolves[..]), (Pet::Cat, &cats[..])] {
            let mut seen: Vec<i32> = names
                .iter()
                .filter_map(|n| p.bedrock_variant(&format!("minecraft:{n}"), 0))
                .collect();
            seen.sort_unstable();
            seen.dedup();
            assert_eq!(seen.len(), names.len(), "{p:?}");
        }
    }

    #[test]
    fn sheep_wool_is_index_18() {
        // Index 17 (AGE_LOCKED) must not be read as wool; index 18 carries colour and sheared bit.
        let raw = [17u8, 0, 1, 18, 0, 0x13, 0xff];
        let d = read_data(&raw, "minecraft:sheep");
        assert_eq!(d.wool, Some(0x13));
        let raw = [17u8, 0, 1, 0xff];
        assert_eq!(read_data(&raw, "minecraft:sheep").wool, None);
    }
}
