//! Particle options (`ParticleTypes.CODEC`): the options of a particle type read like the
//! types' map codecs (from NBT, the `/particle` argument and data pack JSON converted to NBT)
//! and written like their stream codecs, and back to NBT for saved particles.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "Vanilla's numeric casts: `as` truncates, saturates and rounds like Java's primitive conversions"
)]

use soulshale_base::BlockPos;
use soulshale_base::Vec3;
use soulshale_data::block::{BlockId, BlockState};
use soulshale_data::names;
use soulshale_data::registry::qualify;
use soulshale_item::item::ItemStack;
use soulshale_item::item_nbt;
use soulshale_nbt::{Compound, List, Tag};
use soulshale_protocol::codec::{Decode, Encode, Reader, write_varint};
use soulshale_protocol::components_nbt;
use soulshale_protocol::packets::play::clientbound::LevelParticles;
use soulshale_protocol::packets::play::clientbound::Particle;

/// Why particle options do not read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OptionsError {
    /// The particle type is unknown.
    NotFound,
    /// The options do not fit the type (the codec's message).
    Invalid(String),
}

fn invalid(message: String) -> OptionsError {
    OptionsError::Invalid(message)
}

/// The options compound of a particle and its SNBT for error messages.
struct Options<'a> {
    map: &'a Compound,
}

impl Options<'_> {
    fn snbt(&self) -> String {
        soulshale_nbt::snbt::to_string(&Tag::Compound(self.map.clone()))
    }

    /// `fieldOf(key)`.
    fn get(&self, key: &str) -> Result<&Tag, OptionsError> {
        self.map
            .get(key)
            .ok_or_else(|| invalid(format!("No key {key} in MapLike[{}]", self.snbt())))
    }
}

fn number(tag: &Tag) -> Result<f64, OptionsError> {
    match *tag {
        Tag::Byte(v) => Ok(f64::from(v)),
        Tag::Short(v) => Ok(f64::from(v)),
        Tag::Int(v) => Ok(f64::from(v)),
        // `Number.doubleValue` of a long; precision loss is Java's too.
        Tag::Long(v) => Ok(v as f64),
        Tag::Float(v) => Ok(f64::from(v)),
        Tag::Double(v) => Ok(v),
        _ => Err(invalid(format!(
            "Not a number: {}",
            soulshale_nbt::snbt::to_string(tag)
        ))),
    }
}

/// `Codec.FLOAT`.
fn float(tag: &Tag) -> Result<f32, OptionsError> {
    number(tag).map(|v| v as f32)
}

/// `Codec.INT` (`Number.intValue`: Java's narrowing casts).
fn int(tag: &Tag) -> Result<i32, OptionsError> {
    match *tag {
        Tag::Byte(v) => Ok(i32::from(v)),
        Tag::Short(v) => Ok(i32::from(v)),
        Tag::Int(v) => Ok(v),
        Tag::Long(v) => Ok(v as i32),
        Tag::Float(v) => Ok(v as i32),
        Tag::Double(v) => Ok(v as i32),
        _ => Err(invalid(format!(
            "Not a number: {}",
            soulshale_nbt::snbt::to_string(tag)
        ))),
    }
}

/// `ExtraCodecs.POSITIVE_INT`.
fn positive_int(tag: &Tag) -> Result<i32, OptionsError> {
    let v = int(tag)?;
    if v > 0 {
        Ok(v)
    } else {
        Err(invalid(format!("Value must be positive: {v}")))
    }
}

/// A list of exactly `n` numbers (`Util.fixedSize`).
fn numbers(tag: &Tag, n: usize) -> Result<Vec<f64>, OptionsError> {
    let items: Vec<&Tag> = match tag {
        Tag::List(List(items)) => items.iter().collect(),
        _ => {
            return Err(invalid(format!(
                "Not a list: {}",
                soulshale_nbt::snbt::to_string(tag)
            )));
        }
    };
    if items.len() != n {
        return Err(invalid(format!(
            "Input is not a list of {n} elements: {}",
            soulshale_nbt::snbt::to_string(tag)
        )));
    }
    items.into_iter().map(number).collect()
}

/// `ARGB.as8BitChannel`: `floor(v * 255)` in the low byte.
fn channel(v: f64) -> i32 {
    let v = (v as f32 * 255.0).floor();
    (v as i32) & 0xFF
}

/// `ARGB.colorFromFloat(alpha, red, green, blue)`.
fn color_from_floats(a: f64, r: f64, g: f64, b: f64) -> i32 {
    (channel(a) << 24) | (channel(r) << 16) | (channel(g) << 8) | channel(b)
}

/// `ExtraCodecs.RGB_COLOR_CODEC`: an int or `[r, g, b]`.
fn rgb(tag: &Tag) -> Result<i32, OptionsError> {
    if let Ok(v) = int(tag) {
        return Ok(v);
    }
    match numbers(tag, 3)?.as_slice() {
        [r, g, b] => Ok(color_from_floats(1.0, *r, *g, *b)),
        _ => Err(invalid("Not a color".to_owned())),
    }
}

/// `ExtraCodecs.ARGB_COLOR_CODEC`: an int or `[r, g, b, a]`.
fn argb(tag: &Tag) -> Result<i32, OptionsError> {
    if let Ok(v) = int(tag) {
        return Ok(v);
    }
    match numbers(tag, 4)?.as_slice() {
        [r, g, b, a] => Ok(color_from_floats(*a, *r, *g, *b)),
        _ => Err(invalid("Not a color".to_owned())),
    }
}

/// `ScalableParticleOptionsBase.SCALE`.
fn scale(tag: &Tag) -> Result<f32, OptionsError> {
    let v = float(tag)?;
    if (0.01..=4.0).contains(&v) {
        Ok(v)
    } else {
        Err(invalid(format!(
            "Value must be within range [0.01;4.0]: {v}"
        )))
    }
}

/// `BlockParticleOption.BLOCK_STATE_CODEC`: a state compound or a block id.
fn block_state(tag: &Tag) -> Result<u16, OptionsError> {
    let unknown = |name: &str| {
        invalid(format!(
            "Unknown registry key in ResourceKey[minecraft:root / minecraft:block]: {name}"
        ))
    };
    match tag {
        Tag::String(name) => BlockId::by_name(name)
            .map(|b| b.default_state().0)
            .ok_or_else(|| unknown(name)),
        Tag::Compound(c) => {
            // `id` and `properties`, or the `Name` and `Properties` of before 26.4.
            let old = c.get("id").is_none();
            let name = c
                .get(if old { "Name" } else { "id" })
                .and_then(Tag::as_str)
                .ok_or_else(|| invalid("No key id in MapLike".to_owned()))?;
            if BlockId::by_name(name).is_none() {
                return Err(unknown(name));
            }
            let mut fixed = c.clone();
            if let Some(properties) = c.get("properties").filter(|_| !old) {
                fixed.insert("Properties", properties.clone());
            }
            fixed.insert("Name", Tag::String(qualify(name).into_owned()));
            Ok(soulshale_block::read_block_state(&fixed).0)
        }
        _ => Err(invalid(format!(
            "Not a block state: {}",
            soulshale_nbt::snbt::to_string(tag)
        ))),
    }
}

/// `ItemStackTemplate.CODEC` written by its stream codec.
fn item(tag: &Tag, out: &mut Vec<u8>) -> Result<(), OptionsError> {
    let (id, count, components) = match tag {
        Tag::String(id) => (id.clone(), 1, None),
        Tag::Compound(c) => {
            let id = c
                .get("id")
                .and_then(Tag::as_str)
                .ok_or_else(|| invalid("No key id in MapLike".to_owned()))?;
            let count = match c.get("count") {
                Some(t) => int(t)?,
                None => 1,
            };
            if !(1..=99).contains(&count) {
                return Err(invalid(format!("Value {count} outside of range [1:99]")));
            }
            (id.to_owned(), count, c.get("components"))
        }
        _ => {
            return Err(invalid(format!(
                "Not an item: {}",
                soulshale_nbt::snbt::to_string(tag)
            )));
        }
    };
    let item = soulshale_data::registry::ITEM.id(&id).ok_or_else(|| {
        invalid(format!(
            "Unknown registry key in ResourceKey[minecraft:root / minecraft:item]: {id}"
        ))
    })?;
    let mut stack = ItemStack::new(item, count);
    match components {
        None => {}
        Some(Tag::Compound(changes)) => component_changes(changes, &mut stack)?,
        Some(other) => {
            return Err(invalid(format!(
                "Not a map: {}",
                soulshale_nbt::snbt::to_string(other)
            )));
        }
    }
    if stack.is_empty() {
        return Err(invalid("Item must be non-empty".to_owned()));
    }
    stack.encode_template(out);
    Ok(())
}

/// `DataComponentPatch.CODEC` onto `stack`: one component that does not read refuses all.
fn component_changes(changes: &Compound, stack: &mut ItemStack) -> Result<(), OptionsError> {
    for (key, value) in changes.iter() {
        let name = key.strip_prefix('!');
        let kind = components_nbt::type_by_name(name.unwrap_or(key))
            .filter(|kind| !components_nbt::is_transient(*kind))
            .ok_or_else(|| invalid(format!("No component with type: '{key}'")))?;
        if name.is_some() {
            stack.remove_component(kind);
        } else {
            let wire = item_nbt::component_from_nbt(kind, value)
                .ok_or_else(|| invalid(format!("Malformed '{key}' component")))?;
            stack.set_component(kind, wire);
        }
    }
    Ok(())
}

/// `VibrationParticleOption`: a block destination (entity sources are refused) and the
/// arrival time.
fn vibration(options: &Options<'_>, out: &mut Vec<u8>) -> Result<(), OptionsError> {
    let Tag::Compound(destination) = options.get("destination")? else {
        return Err(invalid("Not a map".to_owned()));
    };
    let kind = destination
        .get("type")
        .and_then(Tag::as_str)
        .map(qualify)
        .ok_or_else(|| invalid("No key type in MapLike".to_owned()))?;
    if kind == names::command_argument_type::ENTITY {
        return Err(invalid(
            "Entity position sources are not allowed".to_owned(),
        ));
    }
    if kind != names::particle_type::BLOCK {
        return Err(invalid(format!(
            "Unknown registry key in ResourceKey[minecraft:root / minecraft:position_source_type]: {kind}"
        )));
    }
    let pos: Vec<i32> = match destination.get("pos") {
        Some(Tag::IntArray(v)) => v.clone(),
        Some(Tag::List(List(v))) => v.iter().map(int).collect::<Result<_, _>>()?,
        _ => return Err(invalid("No key pos in MapLike".to_owned())),
    };
    let [x, y, z] = pos.as_slice() else {
        return Err(invalid(format!("Input is not a list of 3 ints: {pos:?}")));
    };
    let arrival = int(options.get("arrival_in_ticks")?)?;
    write_varint(out, 0);
    BlockPos::new(*x, *y, *z).as_long().encode(out);
    write_varint(out, arrival);
    Ok(())
}

/// The particle type `id` names; the type looked up last answers again without a search, as
/// plugins send one particle many times in a row.
fn particle_type(id: &str) -> Option<u16> {
    thread_local! {
        static LAST: std::cell::Cell<Option<(&'static str, u16)>> = const { std::cell::Cell::new(None) };
    }
    if let Some((name, kind)) = LAST.get()
        && name == id
    {
        return Some(kind);
    }
    let kind = soulshale_data::registry::PARTICLE_TYPE.id(id)?;
    if let Some(name) = soulshale_data::registry::PARTICLE_TYPE.name(kind)
        && name == id
    {
        LAST.set(Some((name, kind)));
    }
    Some(kind)
}

/// The path of a particle type's name.
fn path_of(kind: u16) -> &'static str {
    let name = soulshale_data::registry::PARTICLE_TYPE
        .name(kind)
        .unwrap_or_default();
    name.strip_prefix("minecraft:").unwrap_or(name)
}

/// `ParticleArgument.readParticle`: the type's map codec over the options (an empty compound
/// when none are given), written by its stream codec.
pub fn from_options(id: &str, given: Option<&Compound>) -> Result<Particle, OptionsError> {
    let kind = particle_type(id).ok_or(OptionsError::NotFound)?;
    let empty = Compound::new();
    let o = Options {
        map: given.unwrap_or(&empty),
    };
    let mut out = Vec::new();
    match path_of(kind) {
        "block" | "block_marker" | "falling_dust" | "dust_pillar" | "block_crumble" => {
            write_varint(&mut out, i32::from(block_state(o.get("block_state")?)?));
        }
        "entity_effect" | "tinted_leaves" | "flash" => argb(o.get("color")?)?.encode(&mut out),
        "dust" => {
            rgb(o.get("color")?)?.encode(&mut out);
            scale(o.get("scale")?)?.encode(&mut out);
        }
        "dust_color_transition" => {
            rgb(o.get("from_color")?)?.encode(&mut out);
            rgb(o.get("to_color")?)?.encode(&mut out);
            scale(o.get("scale")?)?.encode(&mut out);
        }
        "effect" | "instant_effect" => {
            let color = o.map.get("color").map_or(Ok(-1), rgb)?;
            let power = o.map.get("power").map_or(Ok(1.0), float)?;
            color.encode(&mut out);
            power.encode(&mut out);
        }
        "dragon_breath" => o.map.get("power").map_or(Ok(1.0), float)?.encode(&mut out),
        "geyser" | "geyser_plume" => positive_int(o.get("water_blocks")?)?.encode(&mut out),
        "geyser_base" | "geyser_poof" => {
            positive_int(o.get("water_blocks")?)?.encode(&mut out);
            float(o.get("burst_impulse_base")?)?.encode(&mut out);
        }
        "sculk_charge" => float(o.get("roll")?)?.encode(&mut out),
        "shriek" => write_varint(&mut out, int(o.get("delay")?)?),
        "trail" => {
            for v in numbers(o.get("target")?, 3)? {
                v.encode(&mut out);
            }
            rgb(o.get("color")?)?.encode(&mut out);
            write_varint(&mut out, positive_int(o.get("duration")?)?);
        }
        "vibration" => vibration(&o, &mut out)?,
        "item" => item(o.get("item")?, &mut out)?,
        _ => {}
    }
    Ok(Particle {
        kind: i32::from(kind),
        options: out,
    })
}

/// `ParticleTypes.CODEC` read: the `type` and its options in one compound.
pub fn from_nbt(tag: &Tag) -> Result<Particle, OptionsError> {
    let Tag::Compound(map) = tag else {
        return Err(invalid("Not a map".to_owned()));
    };
    let options = Options { map };
    let id = options.get("type")?.as_str();
    from_options(id.ok_or(OptionsError::NotFound)?, Some(map))
}

/// `ParticleTypes.CODEC` written: what [`from_nbt`] reads. `None` for bytes that are no options
/// of the type.
pub fn to_nbt(particle: &Particle) -> Option<Compound> {
    let kind = u16::try_from(particle.kind).ok()?;
    let mut c = Compound::new();
    c.insert("type", soulshale_data::registry::PARTICLE_TYPE.name(kind)?);
    options_to_nbt(path_of(kind), &mut Reader::new(&particle.options), &mut c).ok()?;
    Some(c)
}

fn options_to_nbt(
    path: &str,
    r: &mut Reader<'_>,
    c: &mut Compound,
) -> soulshale_protocol::Result<()> {
    match path {
        "block" | "block_marker" | "falling_dust" | "dust_pillar" | "block_crumble" => {
            let state = u16::try_from(r.varint()?)
                .ok()
                .map(BlockState)
                .filter(|s| s.is_valid())
                .ok_or(soulshale_protocol::Error::Invalid("block state"))?;
            c.insert("block_state", soulshale_block::write_state_codec(state));
        }
        "entity_effect" | "tinted_leaves" | "flash" => c.insert("color", i32::decode(r)?),
        "dust" => {
            c.insert("color", i32::decode(r)?);
            c.insert("scale", f32::decode(r)?);
        }
        "dust_color_transition" => {
            c.insert("from_color", i32::decode(r)?);
            c.insert("to_color", i32::decode(r)?);
            c.insert("scale", f32::decode(r)?);
        }
        "effect" | "instant_effect" => {
            c.insert("color", i32::decode(r)?);
            c.insert("power", f32::decode(r)?);
        }
        "dragon_breath" => c.insert("power", f32::decode(r)?),
        "geyser" | "geyser_plume" => c.insert("water_blocks", i32::decode(r)?),
        "geyser_base" | "geyser_poof" => {
            c.insert("water_blocks", i32::decode(r)?);
            c.insert("burst_impulse_base", f32::decode(r)?);
        }
        "sculk_charge" => c.insert("roll", f32::decode(r)?),
        "shriek" => c.insert("delay", r.varint()?),
        "trail" => {
            let target = [f64::decode(r)?, f64::decode(r)?, f64::decode(r)?];
            c.insert("target", List(target.map(Tag::Double).to_vec()));
            c.insert("color", i32::decode(r)?);
            c.insert("duration", r.varint()?);
        }
        "vibration" => {
            // Only block destinations read ([`vibration`]).
            if r.varint()? != 0 {
                return Err(soulshale_protocol::Error::Invalid("position source"));
            }
            let pos = BlockPos::from_long(i64::decode(r)?);
            let mut destination = Compound::new();
            destination.insert("type", names::particle_type::BLOCK);
            destination.insert("pos", vec![pos.x, pos.y, pos.z]);
            c.insert("destination", destination);
            c.insert("arrival_in_ticks", r.varint()?);
        }
        "item" => {
            let stack = ItemStack::decode_template(r)?;
            let mut item = item_nbt::stack_to_nbt(&stack);
            if stack.count == 1 {
                item.remove("count");
            }
            c.insert("item", item);
        }
        _ => {}
    }
    Ok(())
}

/// The packet of `sendParticles(particle, false, false, x, y, z, count, xDist, yDist, zDist,
/// speed)`.
pub fn packet(particle: Particle, pos: Vec3, count: i32, dist: Vec3, speed: f64) -> LevelParticles {
    let speed = speed as f32;
    LevelParticles {
        particle,
        override_limiter: false,
        always_show: false,
        x: pos.x,
        y: pos.y,
        z: pos.z,
        x_dist: dist.x as f32,
        y_dist: dist.y as f32,
        z_dist: dist.z as f32,
        x_max_speed: speed,
        y_max_speed: speed,
        z_max_speed: speed,
        count,
        randomization: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `BlockState.CODEC`: an id, `{id, properties}`, or `{Name, Properties}` as before 26.4.
    #[test]
    fn block_states_in_both_forms() {
        let log = soulshale_data::block::ids::OAK_LOG;
        let sideways = log.default_state().with_by_name("axis", "x").unwrap().0;
        for (id, properties) in [("id", "properties"), ("Name", "Properties")] {
            let mut axis = Compound::new();
            axis.insert("axis", "x");
            let mut state = Compound::new();
            state.insert(id, "minecraft:oak_log");
            assert_eq!(
                block_state(&Tag::Compound(state.clone())).ok(),
                Some(log.default_state().0)
            );
            state.insert(properties, axis);
            assert_eq!(block_state(&Tag::Compound(state)).ok(), Some(sideways));
        }
    }

    /// Every particle type with its options in the form Vanilla saves them reads and writes back
    /// unchanged; short forms are written out.
    #[test]
    fn particles_survive_saving() {
        let parse = |s: &str| Tag::Compound(soulshale_nbt::snbt::parse_compound(s).unwrap());
        let forms = [
            (
                "block block_marker falling_dust dust_pillar block_crumble",
                "block_state:{id:'minecraft:oak_log',properties:{axis:'x'}}",
            ),
            ("entity_effect tinted_leaves flash", "color:-65536"),
            ("dust", "color:255,scale:1.5f"),
            (
                "dust_color_transition",
                "from_color:255,to_color:65280,scale:4.0f",
            ),
            ("effect instant_effect", "color:255,power:0.5f"),
            ("dragon_breath", "power:0.5f"),
            ("geyser geyser_plume", "water_blocks:3"),
            (
                "geyser_base geyser_poof",
                "water_blocks:3,burst_impulse_base:0.5f",
            ),
            ("sculk_charge", "roll:0.5f"),
            ("shriek", "delay:300"),
            ("trail", "target:[1.5d,-2.0d,3.0d],color:255,duration:300"),
            (
                "vibration",
                "destination:{type:'minecraft:block',pos:[I;1,-60,-3]},arrival_in_ticks:300",
            ),
            (
                "item",
                "item:{id:'minecraft:diamond',count:2,components:{'minecraft:max_stack_size':16,'!minecraft:rarity':{}}}",
            ),
        ];
        let types = &soulshale_data::registry::PARTICLE_TYPE;
        for kind in 0..types.len() {
            let name = types.name(u16::try_from(kind).unwrap()).unwrap();
            let path = name.strip_prefix("minecraft:").unwrap();
            let options = forms
                .iter()
                .find(|(types, _)| types.split(' ').any(|t| t == path))
                .map_or(String::new(), |(_, options)| format!(",{options}"));
            let saved = parse(&format!("{{type:'{name}'{options}}}"));
            let particle = from_nbt(&saved).unwrap();
            assert_eq!(usize::try_from(particle.kind).unwrap(), kind);
            assert_eq!(options.is_empty(), particle.options.is_empty(), "{name}");
            assert_eq!(to_nbt(&particle).map(Tag::Compound), Some(saved));
        }
        for (short, long) in [
            (
                "{type:'item',item:'diamond'}",
                "{type:'minecraft:item',item:{id:'minecraft:diamond'}}",
            ),
            (
                "{type:':block',block_state:{id:'stone'}}",
                "{type:'minecraft:block',block_state:'minecraft:stone'}",
            ),
        ] {
            let particle = from_nbt(&parse(short)).unwrap();
            assert_eq!(to_nbt(&particle).map(Tag::Compound), Some(parse(long)));
        }
        for broken in [
            "{}",
            "{type:3}",
            "{type:'nope'}",
            "{type:'dust'}",
            "{type:'block',block_state:'nope'}",
            "{type:'item',item:'air'}",
            "{type:'item',item:{id:'diamond',components:{nope:1}}}",
        ] {
            assert!(from_nbt(&parse(broken)).is_err(), "{broken}");
        }
    }
}
