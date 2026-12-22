//! What a mob looks like: size, variant, colours and the lasting flags of its appearance.
//!
//! One row of [`MOBS`] per Java mob: the size of adults and babies on Bedrock and the Java
//! entity data its look follows from. A new mob or data value must be entered here (a test
//! compares the table with Vanilla's entity data); looks Bedrock reads from entity properties
//! are in [`crate::properties`].
//!
//! Sizes and variant numbers are those of Mojang's vanilla packs
//! (<https://github.com/Mojang/bedrock-samples>, equal from 1.26.40 to 1.26.70): `minecraft:scale`,
//! `minecraft:variant`, `minecraft:mark_variant` and `minecraft:color` of
//! `behavior_pack/entities`, in the order of the texture arrays in
//! `resource_pack/render_controllers`. The client does not scale by itself: its models undo the
//! scale the server must send (`scripts.scale`, e.g. `query.is_baby ? 2.0 : 1.0` for a baby
//! sent at 0.5), so without it babies and rabbits are too large.

use crate::packets::{Metadata, meta};

/// Most Java entity data values the look of one mob follows from.
const MAX_DATA: usize = 4;

/// Most entity data values of a look besides its scale and flags.
const MAX_VALUES: usize = 4;

/// The Java entity data values at the indices in [`Mob::data`] (`None`: not sent, the Java
/// default).
pub type JavaData = [Option<i32>; MAX_DATA];

#[derive(Debug, Clone, Copy, PartialEq)]
enum Value {
    Int(i32),
    Byte(u8),
    Short(i16),
    /// A Java block state, sent as the Bedrock block.
    Block(i32),
}

/// The look of an entity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    /// The scale without the `scale` attribute.
    pub scale: f32,
    /// Bits of the first and the second word of actor flags.
    pub flags: i64,
    pub flags_two: i64,
    values: [Option<(u32, Value)>; MAX_VALUES],
}

impl Default for Look {
    fn default() -> Self {
        Self {
            scale: 1.0,
            flags: 0,
            flags_two: 0,
            values: [None; MAX_VALUES],
        }
    }
}

impl Look {
    fn value(mut self, key: u32, v: Value) -> Self {
        if let Some(free) = self.values.iter_mut().find(|v| v.is_none()) {
            *free = Some((key, v));
        }
        self
    }

    fn int(self, key: u32, v: i32) -> Self {
        self.value(key, Value::Int(v))
    }

    fn color(self, key: u32, dye: i32) -> Self {
        self.value(key, Value::Byte(dye.to_le_bytes()[0] & 0x0f))
    }

    fn variant(self, v: i32) -> Self {
        self.int(meta::VARIANT, v)
    }

    fn flag(mut self, flag: u32, on: bool) -> Self {
        if on {
            self.flags |= 1i64.wrapping_shl(flag);
        }
        self
    }

    fn flag_two(mut self, flag: u32, on: bool) -> Self {
        if on {
            self.flags_two |= 1i64.wrapping_shl(flag);
        }
        self
    }

    /// Adds everything but the flags to `m`: `attribute` is the `scale` attribute, `block` gives
    /// the Bedrock block of a Java state.
    pub fn write(&self, mut m: Metadata, attribute: f32, block: impl Fn(i32) -> u32) -> Metadata {
        for (key, v) in self.values.into_iter().flatten() {
            m = match v {
                Value::Int(v) => m.int(key, v),
                Value::Byte(v) => m.byte(key, v),
                Value::Short(v) => m.short(key, v),
                Value::Block(v) => m.int(key, i32::try_from(block(v)).unwrap_or(0)),
            };
        }
        m.float(meta::SCALE, self.scale * attribute)
    }
}

/// The look of a mob.
#[derive(Debug)]
pub struct Mob {
    name: &'static str,
    /// The scale of an adult.
    adult: f32,
    /// The index of the baby flag and the scale of a baby.
    baby: Option<(u8, f32)>,
    /// The indices of the Java entity data the look follows from.
    data: &'static [u8],
    /// The other indices of the mob: not visible, a short gesture, or read elsewhere (owner and
    /// collar of pets, the sulfur cube's fuse). Those of the properties are not repeated.
    other: &'static [u8],
    show: fn(&JavaData, Look) -> Look,
}

const fn mob(name: &'static str) -> Mob {
    const fn plain(_: &JavaData, look: Look) -> Look {
        look
    }
    Mob {
        name,
        adult: 1.0,
        baby: None,
        data: &[],
        other: &[],
        show: plain,
    }
}

/// `AgeableMob.DATA_BABY_ID`, `Zombie.DATA_BABY_ID` and `Zoglin.DATA_BABY_ID`.
const BABY: u8 = 16;

/// Rows of the horse family: the flags at 18 (standing on the hind legs) and for some a chest.
const HORSE_FLAGS: u8 = 18;
const CHEST: u8 = 19;

impl Mob {
    const fn adult(mut self, scale: f32) -> Self {
        self.adult = scale;
        self
    }

    const fn baby(self, scale: f32) -> Self {
        self.baby_at(BABY, scale)
    }

    const fn baby_at(mut self, index: u8, scale: f32) -> Self {
        self.baby = Some((index, scale));
        self
    }

    const fn show(mut self, data: &'static [u8], show: fn(&JavaData, Look) -> Look) -> Self {
        self.data = data;
        self.show = show;
        self
    }

    const fn other(mut self, indices: &'static [u8]) -> Self {
        self.other = indices;
        self
    }

    /// The data index of the baby flag.
    pub fn baby_index(&self) -> Option<u8> {
        self.baby.map(|(i, _)| i)
    }

    /// Records the Java entity data value at `index` if the look needs it.
    pub fn read(&self, data: &mut JavaData, index: u8, value: i32) {
        if let Some(i) = self.data.iter().position(|d| *d == index)
            && let Some(d) = data.get_mut(i)
        {
            *d = Some(value);
        }
    }

    /// The look of an entity.
    pub fn look(&self, data: &JavaData, baby: bool) -> Look {
        let scale = match self.baby {
            Some((_, scale)) if baby => scale,
            _ => self.adult,
        };
        let look = Look {
            scale,
            ..Look::default()
        };
        (self.show)(data, look)
    }
}

/// The row of a Java entity type.
pub fn of(java: &str) -> Option<&'static Mob> {
    let name = java.strip_prefix("minecraft:")?;
    MOBS.iter().find(|m| m.name == name)
}

/// Villager data in one value, read back by [`villager`].
pub fn pack_villager([kind, profession, level]: [i32; 3]) -> i32 {
    (kind & 0xff) | (profession & 0xff) << 8 | (level & 0xff) << 16
}

static MOBS: &[Mob] = &[
    // Dancing, can duplicate.
    mob("allay").other(&[16, 17]),
    mob("armadillo").baby(0.6).other(&[17]),
    mob("axolotl")
        .baby(0.5)
        .show(&[18, 19], |d, l| {
            // `Axolotl.Variant`: lucy, wild, gold, cyan, blue. Bedrock swaps wild and cyan.
            let variant = match int(d, 0) {
                1 => 3,
                3 => 1,
                v => within(v, 5),
            };
            l.variant(variant)
                .flag_two(meta::FLAG2_PLAYING_DEAD, set(d, 1))
        })
        .other(&[17, 20]),
    mob("bat").show(&[16], |d, l| l.flag(meta::FLAG_RESTING, bit(d, 0, 1))),
    mob("bee")
        .baby(0.5)
        // `MARK_VARIANT` 1: it stung and has no stinger any more.
        .show(&[18, 19], |d, l| {
            l.int(meta::MARK_VARIANT, i32::from(bit(d, 0, 4)))
                .flag(meta::FLAG_ANGRY, int(d, 1) > 0)
        })
        .other(&[17]),
    mob("blaze").show(&[16], |d, l| l.flag(meta::FLAG_ON_FIRE, bit(d, 0, 1))),
    mob("bogged").show(&[16], |d, l| l.flag(meta::FLAG_SHEARED, set(d, 0))),
    mob("breeze"),
    mob("camel")
        .baby(0.45)
        .show(&[HORSE_FLAGS], horse_flags)
        .other(&[17, 19, 20]),
    // Never a baby.
    mob("camel_husk")
        .show(&[HORSE_FLAGS], horse_flags)
        .other(&[16, 17, 19, 20]),
    mob("cat")
        .adult(0.8)
        .baby(0.4)
        .show(&[20], |d, l| {
            // Java's default is `black`, Bedrock's tuxedo cat.
            l.variant(holder(d, 0, "minecraft:cat_variant", CATS, 1))
        })
        .other(&[17, 18, 19, 21, 22, 23, 24]),
    // The client draws it at 0.7 itself.
    mob("cave_spider").other(&[16]),
    mob("chicken").baby(0.5).other(&[17, 19]),
    mob("cod").other(&[16]),
    mob("copper_golem"),
    mob("cow").baby(0.5).other(&[17, 19]),
    mob("creaking").other(&[19]),
    mob("creeper").show(&[16, 17, 18], |d, l| {
        l.flag(meta::FLAG_POWERED, set(d, 1))
            .flag(meta::FLAG_IGNITED, int(d, 0) > 0 || set(d, 2))
    }),
    mob("dolphin").baby(0.65).other(&[17, 18, 19]),
    mob("donkey")
        .baby(0.5)
        .show(&[HORSE_FLAGS, CHEST], chested)
        .other(&[17]),
    mob("drowned")
        .baby(0.5)
        .show(&[18, 19], converting)
        .other(&[17]),
    // The client draws it at 2.35 itself.
    mob("elder_guardian")
        .show(&[16], |d, l| {
            l.flag(meta::FLAG_ELDER, true)
                .flag(meta::FLAG_MOVING, set(d, 0))
        })
        .other(&[17]),
    mob("ender_dragon").other(&[16]),
    mob("enderman")
        .show(&[16, 17], |d, l| {
            // The carried block, air without one.
            l.value(meta::CARRIED_BLOCK, Value::Block(int(d, 0)))
                .flag(meta::FLAG_ANGRY, set(d, 1))
        })
        .other(&[18]),
    mob("endermite"),
    mob("evoker").show(&[16, 17], spellcaster),
    mob("fox")
        .baby(0.5)
        .show(&[18, 19], |d, l| {
            l.variant(within(int(d, 0), 2))
                .flag(meta::FLAG_SITTING, bit(d, 1, 1))
                .flag(meta::FLAG_SNEAKING, bit(d, 1, 4))
                .flag(meta::FLAG_INTERESTED, bit(d, 1, 8))
                .flag_two(meta::FLAG2_SLEEPING, bit(d, 1, 32))
        })
        .other(&[17, 20, 21]),
    mob("frog")
        .show(&[18], |d, l| {
            l.variant(holder(d, 0, "minecraft:frog_variant", FROGS, 0))
        })
        .other(&[16, 17, 19]),
    // A baby has a model of its own size.
    mob("frostbite")
        .baby(1.0)
        .show(&[18, 19], converting)
        .other(&[17]),
    mob("ghast").show(&[16], |d, l| {
        l.value(meta::CHARGE_AMOUNT, Value::Byte(u8::from(set(d, 0))))
    }),
    // Bedrock has no giant: a zombie at the size Java gives it.
    mob("giant").adult(6.0),
    mob("glow_squid").baby(0.5).other(&[17, 18]),
    mob("goat")
        .baby(0.5)
        .show(&[18, 19, 20], |d, l| {
            let horns = [1, 2].map(|i| i32::from(int_or(d, i, 1) != 0));
            l.variant(i32::from(set(d, 0))).int(
                meta::GOAT_HORN_COUNT,
                horns.into_iter().fold(0, i32::saturating_add),
            )
        })
        .other(&[17]),
    mob("guardian")
        .show(&[16], |d, l| l.flag(meta::FLAG_MOVING, set(d, 0)))
        .other(&[17]),
    mob("happy_ghast").baby(0.2375).other(&[17, 18, 19]),
    mob("hoglin").baby(0.5).other(&[17, 18]),
    mob("horse")
        .baby(0.5)
        .show(&[HORSE_FLAGS, 19], |d, l| {
            // Colour in the low byte, markings in the next one; the same order on both.
            let v = int(d, 1);
            horse_flags(d, l)
                .variant(within(v & 0xff, 7))
                .int(meta::MARK_VARIANT, within(v.wrapping_shr(8) & 0xff, 5))
        })
        .other(&[17]),
    mob("husk")
        .baby(0.5)
        .show(&[18, 19], converting)
        .other(&[17]),
    // Shown as an evoker.
    mob("illusioner").show(&[16, 17], spellcaster),
    // Its cracks follow from its health.
    mob("iron_golem").other(&[16]),
    mob("llama")
        .baby(0.5)
        .show(&[HORSE_FLAGS, CHEST, 21], |d, l| llama(d, l, 0))
        .other(&[17, 20]),
    mob("magma_cube").show(&[18], cube).other(&[16, 17]),
    mob("mooshroom")
        .baby(0.5)
        .show(&[18], |d, l| l.variant(within(int(d, 0), 2)))
        .other(&[17]),
    mob("mule")
        .baby(0.5)
        .show(&[HORSE_FLAGS, CHEST], chested)
        .other(&[17]),
    // A baby has a model of its own size.
    mob("nautilus").baby(1.0).other(&[17, 18, 19, 20]),
    mob("ocelot").baby(0.5).other(&[17, 18]),
    mob("panda")
        .baby(0.4)
        .show(&[21, 22], |d, l| {
            // `Gene.getVariantFromGenes`: brown and weak only show when both genes agree. The
            // variants are the genes in the same order.
            let [main, hidden] = [int(d, 0), int(d, 1)].map(|g| within(g, 7));
            let recessive = matches!(main, 4 | 5);
            l.variant(if recessive && main != hidden { 0 } else { main })
        })
        .other(&[17, 18, 19, 20, 23]),
    mob("parched"),
    mob("parrot")
        .show(&[20], |d, l| l.variant(within(int(d, 0), 5)))
        .other(&[16, 17, 18, 19]),
    // Bedrock has one size: the larger ones Java's NBT allows grow as in Java.
    mob("phantom").show(&[16], |d, l| Look {
        scale: 1.0 + 0.15 * crate::num::f32_of(f64::from(int(d, 0).clamp(0, 64))),
        ..l
    }),
    mob("pig").baby(0.5).other(&[17, 18, 20]),
    mob("piglin").baby_at(17, 0.5).other(&[16, 18, 19]),
    mob("piglin_brute").other(&[16]),
    mob("pillager").other(&[16, 17]),
    mob("polar_bear").baby(0.5).other(&[17, 18]),
    mob("pufferfish")
        .adult(1.2)
        .show(&[17], |d, l| l.variant(within(int(d, 0), 3)))
        .other(&[16]),
    mob("rabbit")
        .adult(0.6)
        .baby(0.4)
        .show(&[18], |d, l| {
            // Brown, white, black, splotched, gold, salt. Bedrock has no killer bunny (99): white.
            let v = int(d, 0);
            l.variant(if v == 99 { 1 } else { within(v, 6) })
        })
        .other(&[17]),
    mob("ravager").other(&[16]),
    mob("salmon")
        .show(&[17], |d, l| Look {
            scale: match int_or(d, 0, 1) {
                0 => 0.5,
                2 => 1.5,
                _ => 1.0,
            },
            ..l
        })
        .other(&[16]),
    mob("sheep")
        .baby(0.5)
        .show(&[18], |d, l| {
            l.color(meta::COLOR, int(d, 0))
                .flag(meta::FLAG_SHEARED, bit(d, 0, 0x10))
        })
        .other(&[17]),
    mob("shulker").show(&[16, 17, 18], |d, l| {
        // 0-15 are the dyes backwards; 16 is an undyed one on both editions.
        let dye = int_or(d, 2, 16);
        let variant = if (0..16).contains(&dye) {
            15i32.saturating_sub(dye)
        } else {
            16
        };
        let face = u8::try_from(within(int(d, 0), 6)).unwrap_or(0);
        l.variant(variant)
            .value(meta::SHULKER_ATTACH_FACE, Value::Byte(face))
            .int(meta::SHULKER_PEEK, int(d, 1).clamp(0, 100))
    }),
    mob("silverfish"),
    mob("skeleton").show(&[16], |d, l| l.flag(meta::FLAG_SHAKING, set(d, 0))),
    mob("skeleton_horse")
        .baby(0.5)
        .show(&[HORSE_FLAGS], horse_flags)
        .other(&[17]),
    mob("slime").show(&[18], cube).other(&[16, 17]),
    mob("sniffer").baby(0.45).other(&[17, 18, 19]),
    mob("snow_golem").show(&[16], |d, l| {
        l.flag(meta::FLAG_SHEARED, int_or(d, 0, 0x10) & 0x10 == 0)
    }),
    mob("spider").other(&[16]),
    mob("squid").baby(0.5).other(&[17]),
    mob("stray"),
    mob("strider")
        .baby(0.5)
        .show(&[19], |d, l| l.flag(meta::FLAG_SHAKING, set(d, 0)))
        .other(&[17, 18]),
    // Its size only comes from the variant; a baby is a small one.
    mob("sulfur_cube")
        .baby(1.0)
        .show(&[18], |d, l| l.variant(int_or(d, 0, 1).clamp(1, 2)))
        .other(&[17, 19, 20]),
    mob("tadpole").other(&[16, 17]),
    mob("trader_llama")
        .baby(0.5)
        .show(&[HORSE_FLAGS, CHEST, 21], |d, l| llama(d, l, 1))
        .other(&[17, 20]),
    mob("tropical_fish")
        .adult(1.3)
        .show(&[17], |d, l| {
            // `TropicalFish.packVariant`: shape, pattern, base and pattern colour.
            let [shape, pattern, base, colour] = int(d, 0).to_le_bytes().map(i32::from);
            l.variant(within(shape, 2))
                .int(meta::MARK_VARIANT, within(pattern, 6))
                .color(meta::COLOR, base)
                .color(meta::COLOR_TWO, colour)
        })
        .other(&[16]),
    mob("turtle")
        .baby(0.16)
        .show(&[18], |d, l| l.flag(meta::FLAG_PREGNANT, set(d, 0)))
        .other(&[17, 19]),
    mob("vex").show(&[16], |d, l| l.flag(meta::FLAG_CHARGING, bit(d, 0, 1))),
    mob("villager")
        .baby(0.5)
        .show(&[19], |d, l| {
            let tier = int(d, 0).wrapping_shr(16) & 0xff;
            villager(int(d, 0), l).int(meta::TRADE_TIER, tier.saturating_sub(1).clamp(0, 4))
        })
        .other(&[17, 18, 20]),
    mob("vindicator").show(&[AGGRESSIVE, 16], |d, l| {
        // Its arms and axe only show when it attacks or celebrates.
        l.flag(meta::FLAG_ANGRY, bit(d, 0, 4))
            .flag_two(meta::FLAG2_CELEBRATING, set(d, 1))
    }),
    mob("wandering_trader").other(&[16, 17, 18]),
    // Its poses are flags as well.
    mob("warden").other(&[16]),
    mob("witch").other(&[16, 17]),
    mob("wither")
        .show(&[HEALTH, 19], |d, l| {
            // It is armoured (`WitherBoss.isPowered`) at up to half of its 300 health; Bedrock
            // calls the time before its aerial attack.
            let aerial = d.first().copied().flatten().is_none_or(|h| h > 150);
            l.int(meta::WITHER_INVULNERABLE_TICKS, int(d, 1).max(0))
                .value(meta::WITHER_AERIAL_ATTACK, Value::Short(i16::from(aerial)))
        })
        .other(&[16, 17, 18]),
    mob("wither_skeleton").adult(1.2),
    mob("wolf")
        .baby(0.5)
        .show(&[20, 22, 23], |d, l| {
            l.variant(holder(d, 2, "minecraft:wolf_variant", WOLVES, 0))
                .flag(meta::FLAG_INTERESTED, set(d, 0))
                .flag(meta::FLAG_ANGRY, int(d, 1) > 0)
        })
        .other(&[17, 18, 19, 21, 24]),
    mob("zoglin").baby(0.5),
    mob("zombie")
        .baby(0.5)
        .show(&[18, 19], converting)
        .other(&[17]),
    mob("zombie_horse")
        .baby(0.5)
        .show(&[HORSE_FLAGS], horse_flags)
        .other(&[17]),
    // Never a baby.
    mob("zombie_nautilus").other(&[16, 17, 18, 19, 20]),
    mob("zombie_villager")
        .baby(0.5)
        .show(&[18, 19, 20, 21], |d, l| {
            villager(int(d, 3), converting(d, l)).flag(meta::FLAG_SHAKING, set(d, 2))
        })
        .other(&[17, 22]),
    mob("zombified_piglin")
        .baby(0.5)
        .show(&[18, 19], converting)
        .other(&[17]),
    // No mob, but its bottom is a flag of the same kind (Java's default has one).
    mob("end_crystal").show(&[9], |d, l| {
        l.flag(meta::FLAG_SHOW_BOTTOM, int_or(d, 0, 1) != 0)
    }),
];

/// `Mob.DATA_MOB_FLAGS_ID`, whose bit 4 is `Mob.isAggressive`.
const AGGRESSIVE: u8 = 15;

/// `LivingEntity.DATA_HEALTH_ID`, read rounded up.
pub const HEALTH: u8 = 9;

const WOLVES: &[&str] = &[
    "pale", "ashen", "black", "chestnut", "rusty", "snowy", "spotted", "striped", "woods",
];

const CATS: &[&str] = &[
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
];

const FROGS: &[&str] = &["temperate", "cold", "warm"];

fn int_or(d: &JavaData, i: usize, default: i32) -> i32 {
    d.get(i).copied().flatten().unwrap_or(default)
}

fn int(d: &JavaData, i: usize) -> i32 {
    int_or(d, i, 0)
}

fn set(d: &JavaData, i: usize) -> bool {
    int(d, i) != 0
}

fn bit(d: &JavaData, i: usize, bit: i32) -> bool {
    int(d, i) & bit != 0
}

/// `v`, or 0 when it is none of `n` variants.
fn within(v: i32, n: i32) -> i32 {
    if (0..n).contains(&v) { v } else { 0 }
}

/// The position in `order` of a Java variant holder, `default` without one and for variants of
/// data packs, which Bedrock lacks.
fn holder(d: &JavaData, i: usize, registry: &str, order: &[&str], default: i32) -> i32 {
    use soulshale_protocol::components_nbt::RegistryNames;
    d.get(i)
        .copied()
        .flatten()
        .and_then(|v| {
            soulshale_protocol::item::InstalledRegistries
                .entry_name(registry, usize::try_from(v).ok()?)
        })
        .and_then(|n| position(order, &n))
        .unwrap_or(default)
}

fn position(order: &[&str], java: &str) -> Option<i32> {
    let name = java.strip_prefix("minecraft:").unwrap_or(java);
    let i = order.iter().position(|n| *n == name)?;
    i32::try_from(i).ok()
}

fn horse_flags(d: &JavaData, l: Look) -> Look {
    l.flag(meta::FLAG_STANDING, bit(d, 0, 0x20))
}

fn chested(d: &JavaData, l: Look) -> Look {
    horse_flags(d, l).flag(meta::FLAG_CHESTED, set(d, 1))
}

/// Creamy, white, brown and gray on both editions; `mark` 1 has the trader's carpet.
fn llama(d: &JavaData, l: Look, mark: i32) -> Look {
    chested(d, l)
        .variant(within(int(d, 2), 4))
        .int(meta::MARK_VARIANT, mark)
}

/// The size of a slime or magma cube, which the client multiplies its model with.
fn cube(d: &JavaData, l: Look) -> Look {
    l.variant(int_or(d, 0, 1).clamp(1, 127))
}

/// A zombie that turns into another one shakes.
fn converting(d: &JavaData, l: Look) -> Look {
    l.flag(meta::FLAG_SHAKING, set(d, 0) || set(d, 1))
}

fn spellcaster(d: &JavaData, l: Look) -> Look {
    l.flag(meta::FLAG_CASTING, set(d, 1))
        .flag_two(meta::FLAG2_CELEBRATING, set(d, 0))
}

/// Profession and biome of [`pack_villager`] data.
fn villager(packed: i32, l: Look) -> Look {
    let [kind, profession, ..] = packed.to_le_bytes().map(i32::from);
    let (profession, region) = crate::entity::villager_variants([kind, profession, 0]);
    l.variant(profession).int(meta::MARK_VARIANT, region)
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, reason = "tests index the values they build")]
mod tests {
    use super::*;
    use serde_json::Value as Json;

    fn vanilla(file: &str) -> Json {
        let path = std::path::Path::new(soulshale_data::VANILLA_DATA_DIR).join(file);
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn look(name: &str, data: &[(u8, i32)], baby: bool) -> Look {
        let mob = of(name).unwrap();
        let mut java = JavaData::default();
        for &(index, v) in data {
            assert!(mob.data.contains(&index), "{name} does not read {index}");
            mob.read(&mut java, index, v);
        }
        mob.look(&java, baby)
    }

    fn values(l: Look) -> Vec<(u32, i32)> {
        let int = |v| match v {
            Value::Int(v) | Value::Block(v) => v,
            Value::Byte(v) => i32::from(v),
            Value::Short(v) => i32::from(v),
        };
        l.values
            .into_iter()
            .flatten()
            .map(|(k, v)| (k, int(v)))
            .collect()
    }

    fn variant(name: &str, index: u8, v: i32) -> i32 {
        values(look(name, &[(index, v)], false))
            .into_iter()
            .find(|(k, _)| *k == meta::VARIANT)
            .unwrap()
            .1
    }

    /// A new mob, or a new data value of one, fails here: look up what Bedrock's packs do with
    /// it and enter it in [`MOBS`] (or in the properties).
    #[test]
    fn every_mob_and_its_data_are_entered() {
        let known = crate::entity_types();
        let mut mobs = 0;
        for (name, items) in vanilla("entity_data.json")["types"].as_object().unwrap() {
            let items: Vec<(u8, &str, &str)> = items
                .as_array()
                .unwrap()
                .iter()
                .map(|i| {
                    let index = u8::try_from(i[0].as_u64().unwrap()).unwrap();
                    (index, i[1].as_str().unwrap(), i[2].as_str().unwrap())
                })
                .collect();
            if !items.iter().any(|i| i.2.starts_with("Mob.")) {
                continue;
            }
            mobs += 1;
            assert!(
                crate::entity::bedrock_identifier(name, &known).is_some(),
                "{name} has no Bedrock entity"
            );
            let row = of(name).unwrap_or_else(|| panic!("{name} is missing"));
            assert!(row.data.len() <= MAX_DATA, "{name}");
            for &(index, serializer, field) in items.iter().filter(|i| i.0 > AGGRESSIVE) {
                let property = crate::properties::mob(name).is_some_and(|m| m.reads(index));
                let shown =
                    row.data.contains(&index) || row.baby_index() == Some(index) || property;
                assert!(
                    shown || row.other.contains(&index),
                    "{name}: {field} ({index}) is missing"
                );
                assert!(
                    !(shown && row.other.contains(&index)),
                    "{name}: {field} is there twice"
                );
                let look = serializer.ends_with("_variant") && !serializer.contains("sound");
                assert!(shown || !look, "{name}: {field} is not shown");
                if row.baby_index() == Some(index) {
                    assert!(field.ends_with(".DATA_BABY_ID"), "{name}: {field}");
                }
            }
            for index in row.data.iter().chain(row.other) {
                assert!(items.iter().any(|i| i.0 == *index), "{name}: no {index}");
            }
        }
        assert_eq!(mobs + 1, MOBS.len(), "the mobs and the end crystal");
    }

    #[test]
    fn every_variant_of_a_registry_is_entered() {
        let entries = vanilla("dynamic_entries.json");
        for (registry, order) in [
            ("minecraft:wolf_variant", WOLVES),
            ("minecraft:cat_variant", CATS),
            ("minecraft:frog_variant", FROGS),
        ] {
            let names = entries[registry].as_array().unwrap();
            assert_eq!(names.len(), order.len(), "{registry}");
            for n in names {
                let n = n.as_str().unwrap();
                assert!(position(order, n).is_some(), "{registry}: {n}");
            }
        }
    }

    #[test]
    fn sizes_are_those_of_the_bedrock_pack() {
        let sizes = |name: &str| [false, true].map(|baby| look(name, &[], baby).scale);
        assert_eq!(sizes("minecraft:cat"), [0.8, 0.4]);
        assert_eq!(sizes("minecraft:rabbit"), [0.6, 0.4]);
        assert_eq!(sizes("minecraft:cow"), [1.0, 0.5]);
        assert_eq!(sizes("minecraft:turtle"), [1.0, 0.16]);
        // No babies.
        assert_eq!(sizes("minecraft:wither_skeleton"), [1.2, 1.2]);
        assert_eq!(look("minecraft:salmon", &[], false).scale, 1.0);
        assert_eq!(look("minecraft:salmon", &[(17, 2)], false).scale, 1.5);
        assert_eq!(look("minecraft:phantom", &[(16, 2)], false).scale, 1.3);
    }

    #[test]
    fn variants_are_those_of_the_bedrock_pack() {
        assert_eq!(variant("minecraft:fox", 18, 0), 0);
        assert_eq!(variant("minecraft:fox", 18, 1), 1);
        // Lucy, wild, gold, cyan, blue.
        let axolotls = [0, 1, 2, 3, 4].map(|v| variant("minecraft:axolotl", 18, v));
        assert_eq!(axolotls, [0, 3, 2, 1, 4]);
        assert_eq!(variant("minecraft:rabbit", 18, 5), 5);
        assert_eq!(variant("minecraft:rabbit", 18, 99), 1);
        assert_eq!(variant("minecraft:shulker", 18, 0), 15);
        assert_eq!(variant("minecraft:shulker", 18, 16), 16);
        assert_eq!(variant("minecraft:slime", 18, 4), 4);
        // Without data: the Java defaults.
        let default = |name| values(look(name, &[], false))[0];
        assert_eq!(default("minecraft:cat"), (meta::VARIANT, 1));
        assert_eq!(default("minecraft:shulker"), (meta::VARIANT, 16));
        assert_eq!(default("minecraft:slime"), (meta::VARIANT, 1));
        // A dark brown horse with black dots.
        assert_eq!(
            values(look("minecraft:horse", &[(19, 0x0406)], false)),
            [(meta::VARIANT, 6), (meta::MARK_VARIANT, 4)]
        );
        // A large orange fish with the blue pattern 3 (blockfish).
        let fish = i32::from_le_bytes([1, 3, 1, 11]);
        assert_eq!(
            values(look("minecraft:tropical_fish", &[(17, fish)], false)),
            [
                (meta::VARIANT, 1),
                (meta::MARK_VARIANT, 3),
                (meta::COLOR, 1),
                (meta::COLOR_TWO, 11)
            ]
        );
        // Brown and weak pandas need the gene twice.
        let panda =
            |main, hidden| values(look("minecraft:panda", &[(21, main), (22, hidden)], false))[0].1;
        assert_eq!([panda(4, 0), panda(4, 4), panda(1, 4)], [0, 4, 1]);
    }

    #[test]
    fn flags_follow_the_java_data() {
        let flags = |name, data: &[(u8, i32)]| look(name, data, false).flags;
        assert_eq!(flags("minecraft:sheep", &[(18, 0x13)]), 1 << 31);
        assert_eq!(flags("minecraft:snow_golem", &[]), 0);
        assert_eq!(flags("minecraft:snow_golem", &[(16, 0)]), 1 << 31);
        assert_eq!(flags("minecraft:creeper", &[(16, -1), (17, 1)]), 1 << 9);
        assert_eq!(flags("minecraft:donkey", &[(19, 1)]), 1 << 36);
        let horns = |d: &[(u8, i32)]| values(look("minecraft:goat", d, false))[1];
        assert_eq!(horns(&[]), (meta::GOAT_HORN_COUNT, 2));
        assert_eq!(horns(&[(19, 0)]), (meta::GOAT_HORN_COUNT, 1));
    }
}
