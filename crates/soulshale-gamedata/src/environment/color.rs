//! The colour attributes of `EnvironmentAttributes` (types `rgb_color` and `argb_color`), read
//! for `environment_attribute_check`. The server draws nothing with them.

use serde_json::Value;
use soulshale_data::names::environment_attribute as attribute;
use soulshale_data::registry::qualify;

use super::keyframes::Keyframes;
use super::{Easing, EnvironmentAttributes, Sample, number};

/// A colour as red, green, blue and alpha (`Vector4f`); the alpha of an `rgb_color` is 1.
pub type Color = [f32; 4];

/// A colour attribute; all are positional.
#[derive(Debug)]
pub struct ColorAttribute {
    /// Registry id, e.g. `minecraft:visual/cloud_color`.
    pub name: &'static str,
    /// Type `argb_color`, else `rgb_color`.
    argb: bool,
    pub default: Color,
}

const fn argb(name: &'static str, default: u32) -> ColorAttribute {
    ColorAttribute {
        name,
        argb: true,
        default: from_argb(default),
    }
}

const fn rgb(name: &'static str, default: u32) -> ColorAttribute {
    ColorAttribute {
        name,
        argb: false,
        default: from_rgb(default),
    }
}

/// `ARGB.vector4fFromARGB32`.
const fn from_argb(color: u32) -> Color {
    let [a, r, g, b] = color.to_be_bytes();
    [
        r as f32 / 255.0,
        g as f32 / 255.0,
        b as f32 / 255.0,
        a as f32 / 255.0,
    ]
}

/// `ARGB.vector3fFromRGB24`.
const fn from_rgb(color: u32) -> Color {
    from_argb(color | 0xff00_0000)
}

/// The colour attributes in registry order.
pub static COLOR_ATTRIBUTES: [ColorAttribute; 9] = [
    rgb(attribute::VISUAL_FOG_COLOR, 0),
    rgb(attribute::VISUAL_WATER_FOG_COLOR, 0x05_0533),
    rgb(attribute::VISUAL_SKY_COLOR, 0),
    argb(attribute::VISUAL_SUNRISE_SUNSET_COLOR, 0),
    argb(attribute::VISUAL_CLOUD_COLOR, 0),
    rgb(attribute::VISUAL_BLOCK_LIGHT_TINT, 0xff_d88c),
    rgb(attribute::VISUAL_SKY_LIGHT_COLOR, 0xff_ffff),
    rgb(attribute::VISUAL_NIGHT_VISION_COLOR, 0x99_9999),
    rgb(attribute::VISUAL_AMBIENT_LIGHT_COLOR, 0),
];

/// The index of a colour attribute (a name without namespace is `minecraft:`).
pub fn color_attribute(name: &str) -> Option<u16> {
    let name = qualify(name);
    COLOR_ATTRIBUTES
        .iter()
        .position(|a| a.name == name)
        .and_then(|i| u16::try_from(i).ok())
}

/// A value of the colour attribute `index` (`STRING_RGB_VEC3_COLOR`, `STRING_ARGB_VEC4_COLOR`):
/// `#` and hex digits, a list of floats or an int.
pub fn parse_color(index: u16, v: &Value) -> Option<Color> {
    color(COLOR_ATTRIBUTES.get(usize::from(index))?.argb, v)
}

fn color(argb: bool, v: &Value) -> Option<Color> {
    let int = |c: u32| if argb { from_argb(c) } else { from_rgb(c) };
    match v {
        Value::String(s) => {
            let hex = s.strip_prefix('#')?;
            let digits = if argb { 8 } else { 6 };
            (hex.len() == digits && hex.bytes().all(|b| b.is_ascii_hexdigit()))
                .then(|| u32::from_str_radix(hex, 16).ok().map(int))?
        }
        Value::Array(list) => {
            let list: Vec<f32> = list.iter().map(number).collect::<Option<_>>()?;
            match (argb, list.as_slice()) {
                (true, &[r, g, b, a]) => Some([r, g, b, a]),
                (false, &[r, g, b]) => Some([r, g, b, 1.0]),
                _ => None,
            }
        }
        // `Codec.INT`: the low 32 bits of a negative number are the colour, too.
        v => {
            let v = v
                .as_i64()
                .or_else(|| v.as_f64().map(|f| i64::from(f as i32)))?;
            i32::try_from(v).ok().map(|v| int(v.cast_unsigned()))
        }
    }
}

/// `ARGB.srgbLerp`.
fn lerp(delta: f32, from: Color, to: Color) -> Color {
    std::array::from_fn(|i| super::lerp(delta, from[i], to[i]))
}

/// The operation of a colour modifier (`AttributeModifier.RGB_COLOR_LIBRARY`,
/// `ARGB_COLOR_LIBRARY` and `override`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Op {
    Override,
    AlphaBlend,
    Add,
    Subtract,
    Multiply,
    /// Its argument is `[brightness, factor, 0, 0]`.
    BlendToGray,
}

impl Op {
    fn parse(modifier: Option<&Value>) -> Option<Op> {
        Some(match modifier {
            None => Op::Override,
            Some(name) => match name.as_str()? {
                "override" => Op::Override,
                "alpha_blend" => Op::AlphaBlend,
                "add" => Op::Add,
                "subtract" => Op::Subtract,
                "multiply" => Op::Multiply,
                "blend_to_gray" => Op::BlendToGray,
                _ => return None,
            },
        })
    }

    fn argument(self, argb: bool, v: &Value) -> Option<Color> {
        match self {
            Op::Override | Op::Multiply => color(argb, v),
            Op::AlphaBlend => color(true, v),
            Op::Add | Op::Subtract => color(false, v),
            Op::BlendToGray => Some([
                number(v.get("brightness")?)?,
                number(v.get("factor")?)?,
                0.0,
                0.0,
            ]),
        }
    }

    /// `apply(subject, argument)` (`ARGB`).
    #[allow(
        clippy::float_cmp,
        reason = "Vanilla's own comparisons with exactly 0 and 1"
    )]
    fn apply(self, argb: bool, subject: Color, argument: Color) -> Color {
        let [r, g, b, a] = subject;
        let [x, y, z, w] = argument;
        match self {
            Op::Override => argument,
            Op::AlphaBlend if w == 0.0 => subject,
            Op::AlphaBlend if !argb => lerp(w, subject, [x, y, z, a]),
            Op::AlphaBlend if w == 1.0 => argument,
            Op::AlphaBlend => {
                let alpha = w + a * (1.0 - w);
                let channel = |to: f32, from: f32| (from * w + to * (alpha - w)) / alpha;
                [channel(r, x), channel(g, y), channel(b, z), alpha]
            }
            Op::Add => [(r + x).min(1.0), (g + y).min(1.0), (b + z).min(1.0), a],
            Op::Subtract => [(r - x).max(0.0), (g - y).max(0.0), (b - z).max(0.0), a],
            Op::Multiply => [r * x, g * y, b * z, a * w],
            Op::BlendToGray => {
                let gray = ((r * 0.3 + g * 0.59 + b * 0.11) * x).clamp(0.0, 1.0);
                lerp(y, subject, [gray, gray, gray, a])
            }
        }
    }
}

/// An attribute map entry of a colour attribute.
pub(super) type Entry = (Op, Color);

/// The colour attributes of an attribute map (`attributes` of a dimension type or a biome):
/// plain values (override) or `{modifier, argument}`.
pub(super) fn color_map(v: Option<&Value>) -> Box<[(u16, Entry)]> {
    let entry = |index: u16, v: &Value| -> Option<Entry> {
        if let Some(value) = parse_color(index, v) {
            return Some((Op::Override, value));
        }
        let op = Op::parse(v.get("modifier"))?;
        let argb = COLOR_ATTRIBUTES.get(usize::from(index))?.argb;
        Some((op, op.argument(argb, v.get("argument")?)?))
    };
    v.and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| {
            let index = color_attribute(k)?;
            Some((index, entry(index, v)?))
        })
        .collect()
}

/// A timeline's track of a colour attribute.
#[derive(Clone, Debug)]
pub(super) struct ColorTrack {
    op: Op,
    keyframes: Keyframes<Color>,
    clock: usize,
}

/// The colour tracks of a timeline.
pub(super) fn color_tracks(
    timeline: &Value,
    period: Option<i32>,
    clock: usize,
) -> Box<[(u16, ColorTrack)]> {
    let track = |index: u16, v: &Value| -> Option<ColorTrack> {
        let argb = COLOR_ATTRIBUTES.get(usize::from(index))?.argb;
        let op = Op::parse(v.get("modifier"))?;
        let keyframes: Vec<(i32, Color)> = v
            .get("keyframes")?
            .as_array()?
            .iter()
            .map(|k| {
                let ticks = i32::try_from(k.get("ticks")?.as_i64()?).ok()?;
                Some((ticks, op.argument(argb, k.get("value")?)?))
            })
            .collect::<Option<_>>()?;
        Some(ColorTrack {
            op,
            keyframes: Keyframes::bake(Easing::of_track(v)?, &keyframes, period)?,
            clock,
        })
    };
    timeline
        .get("tracks")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| {
            let index = color_attribute(k)?;
            Some((index, track(index, v)?))
        })
        .collect()
}

/// The weather layers (`WeatherAttributes.RAIN`, `THUNDER`) of the colour attributes.
fn weather_entry(attribute: &str, thunder: bool) -> Option<Entry> {
    // `ARGB.colorFromFloat(1.0F, 0.5F, 0.5F, 0.6F)`, for thunder half of it.
    let dark = from_rgb(if thunder { 0x3f_3f4c } else { 0x7f_7f99 });
    let gray = |brightness, factor| (Op::BlendToGray, [brightness, factor, 0.0, 0.0]);
    Some(match attribute {
        attribute::VISUAL_SKY_COLOR if thunder => gray(0.24, 0.94),
        attribute::VISUAL_SKY_COLOR => gray(0.6, 0.75),
        attribute::VISUAL_CLOUD_COLOR if thunder => gray(0.095, 0.94),
        attribute::VISUAL_CLOUD_COLOR => gray(0.24, 0.5),
        attribute::VISUAL_FOG_COLOR | attribute::VISUAL_SUNRISE_SUNSET_COLOR => {
            (Op::Multiply, dark)
        }
        attribute::VISUAL_SKY_LIGHT_COLOR => (
            Op::AlphaBlend,
            from_argb(if thunder { 0x867a_7aff } else { 0x4f7a_7aff }),
        ),
        _ => return None,
    })
}

fn find<T>(map: &[(u16, T)], attribute: u16) -> Option<&T> {
    map.iter().find(|(a, _)| *a == attribute).map(|(_, v)| v)
}

impl EnvironmentAttributes {
    /// `EnvironmentAttributeSystem.getValue` (with a biome) or `getDimensionValue` (without)
    /// of the colour attribute `attribute`.
    pub fn color_value(&self, attribute: u16, at: &Sample<'_>) -> Color {
        let Some(def) = COLOR_ATTRIBUTES.get(usize::from(attribute)) else {
            return [0.0; 4];
        };
        let dimension = self.dimension_types.get(at.dimension_type);
        let mut value = def.default;
        let biome = at.biome.and_then(|b| self.color_biomes.get(b));
        for map in [dimension.map(|d| &d.colors), biome].into_iter().flatten() {
            if let Some((op, argument)) = find(map, attribute) {
                value = op.apply(def.argb, value, *argument);
            }
        }
        for &t in dimension.map_or(&[][..], |d| &d.timelines) {
            let track = self
                .timelines
                .get(t)
                .and_then(|t| find(&t.colors, attribute));
            if let Some(track) = track
                && let Some(argument) = track.keyframes.sample((at.clock_ticks)(track.clock), lerp)
            {
                value = track.op.apply(def.argb, value, argument);
            }
        }
        if let Some((rain, thunder)) = at.weather {
            for (level, thunder) in [(rain - thunder, false), (thunder, true)] {
                if level > 0.0
                    && let Some((op, argument)) = weather_entry(def.name, thunder)
                {
                    value = lerp(level, value, op.apply(def.argb, value, argument));
                }
            }
        }
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cloud colour of the overworld as Vanilla 26.4 ships it: never 0, dark at night and
    /// gray in rain; a dimension without clouds has the default 0.
    #[test]
    fn cloud_color_layers() {
        let day: Value = serde_json::from_str(
            r##"{"clock":"minecraft:overworld","period_ticks":24000,"tracks":{
            "minecraft:visual/cloud_color":{"keyframes":[{"ticks":133,"value":"#ffffffff"},{"ticks":11867,"value":"#ffffffff"},{"ticks":13670,"value":"#ff191926"},{"ticks":22330,"value":"#ff191926"}],"modifier":"multiply"}}}"##,
        )
        .expect("json");
        let overworld = serde_json::json!({"timelines": "minecraft:day",
            "attributes": {"minecraft:visual/cloud_color": "#ccffffff"}});
        let nether = serde_json::json!({});
        let env = EnvironmentAttributes::load(
            [("overworld", &overworld), ("nether", &nether)],
            [],
            [("minecraft:day", &day, 0)],
            &|_| Vec::new(),
        );
        let cloud = color_attribute("visual/cloud_color").expect("attribute");
        let at = |dimension_type, ticks: i64, weather| {
            let clock = move |_: usize| ticks;
            env.color_value(
                cloud,
                &Sample {
                    dimension_type,
                    biome: None,
                    clock_ticks: &clock,
                    weather,
                },
            )
        };
        assert_eq!(parse_color(cloud, &Value::from(0)), Some([0.0; 4]));
        assert_eq!(at("nether", 6000, None), [0.0; 4]);
        let hex = |s: &str| parse_color(cloud, &Value::from(s)).expect("colour");
        assert_eq!(at("overworld", 6000, Some((0.0, 0.0))), hex("#ccffffff"));
        assert_eq!(at("overworld", 18000, Some((0.0, 0.0))), hex("#cc191926"));
        let [r, g, b, a] = at("overworld", 6000, Some((1.0, 0.0)));
        assert!((r - 0.62).abs() < 1e-6 && r == g && g == b, "{r} {g} {b}");
        assert_eq!(a, hex("#ccffffff")[3]);
    }
}
