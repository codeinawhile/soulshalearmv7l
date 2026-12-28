//! JSON values as NBT.
//!
//! [`convert`] is Vanilla's `JsonOps.convertTo(NbtOps, …)` (`Dynamic.convert`), what
//! `CompoundTag.CODEC` and every other pass-through NBT field (`custom_data`, entity and block
//! entity data, `set_custom_data`, NBT predicates, `append_static`) produce from a data pack:
//! a whole number takes the smallest of byte, short, int and long that holds it, any other
//! number a float if that is exact, else a double.
//!
//! [`to_nbt`] is for values a typed codec reads back (component values, registry entries,
//! world generation settings): whole numbers as int (long when too large), others as double.
//! The codecs read any numeric type, and data the server writes keeps the usual int and double
//! forms there.
//!
//! Both read `null` as an empty compound and booleans as bytes.

use std::cell::Cell;

use serde_json::{Map, Number, Value};

use crate::{Compound, List, Tag};

/// Vanilla's `JsonOps` → `NbtOps` conversion of a pass-through NBT value.
pub fn convert(json: &Value) -> Tag {
    match json {
        Value::Number(n) => smallest(n),
        other => structure(other, convert),
    }
}

/// JSON for a typed codec: whole numbers as int or long, other numbers as double.
pub fn to_nbt(json: &Value) -> Tag {
    match json {
        Value::Number(n) => match n.as_i64() {
            Some(v) => i32::try_from(v).map_or(Tag::Long(v), Tag::Int),
            None => Tag::Double(n.as_f64().unwrap_or(0.0)),
        },
        other => structure(other, to_nbt),
    }
}

fn structure(json: &Value, number: fn(&Value) -> Tag) -> Tag {
    match json {
        Value::Null => Tag::Compound(Compound::new()),
        Value::Bool(b) => Tag::Byte(i8::from(*b)),
        Value::String(s) => Tag::String(s.clone()),
        Value::Array(items) => Tag::List(List(items.iter().map(number).collect())),
        Value::Object(map) => {
            let entries = map.iter().map(|(k, v)| (k.clone(), number(v)));
            Tag::Compound(Compound::from_unique(entries.collect()))
        }
        Value::Number(_) => number(json),
    }
}

/// The JSON a codec reads `tag` as (`NbtOps` → `JsonOps`), the way back from [`to_nbt`].
pub fn from_nbt(tag: &Tag) -> Value {
    match tag {
        Tag::Byte(v) => Value::from(*v),
        Tag::Short(v) => Value::from(*v),
        Tag::Int(v) => Value::from(*v),
        Tag::Long(v) => Value::from(*v),
        Tag::Float(v) => Value::from(*v),
        Tag::Double(v) => Value::from(*v),
        Tag::String(s) => Value::from(s.as_str()),
        Tag::ByteArray(a) => a.iter().copied().map(Value::from).collect(),
        Tag::IntArray(a) => a.iter().copied().map(Value::from).collect(),
        Tag::LongArray(a) => a.iter().copied().map(Value::from).collect(),
        Tag::List(l) => l.0.iter().map(from_nbt).collect(),
        Tag::Compound(c) => {
            let entries = c.iter().map(|(k, v)| (k.to_string(), from_nbt(v)));
            Value::Object(entries.collect())
        }
    }
}

thread_local! {
    /// Whether the JSON being parsed on this thread was NBT ([`reading_nbt`]).
    static READING_NBT: Cell<bool> = const { Cell::new(false) };
}

/// Fields that hold a compound as it is (`TagParser.LENIENT_CODEC`,
/// `CustomData.COMPOUND_TAG_CODEC`): `set_custom_data`, NBT predicates and the pass-through
/// components.
const RAW_NBT: [&str; 6] = [
    "tag",
    "nbt",
    "custom_data",
    "entity_data",
    "block_entity_data",
    "bucket_entity_data",
];

/// A value written as NBT in a command or an item, as JSON for the data pack parsers; parse it
/// inside [`reading_nbt`]. Compounds that are passed on as NBT become SNBT text, which their
/// codecs also read: as JSON they would lose their number types.
pub fn inline(tag: &Tag) -> Value {
    match tag {
        Tag::List(l) => l.0.iter().map(inline).collect(),
        Tag::Compound(c) => {
            let entries = c.iter().map(|(k, v)| {
                let raw = RAW_NBT.contains(&k.strip_prefix("minecraft:").unwrap_or(k));
                let value = match v {
                    Tag::Compound(inner) if raw && !inner.is_empty() => {
                        Value::String(crate::snbt::to_string(v))
                    }
                    _ => inline(v),
                };
                (k.to_string(), value)
            });
            Value::Object(entries.collect())
        }
        other => from_nbt(other),
    }
}

/// Runs `parse`, during which [`as_bool`] reads booleans as `NbtOps` does.
pub fn reading_nbt<R>(parse: impl FnOnce() -> R) -> R {
    reading(true, parse)
}

/// Runs `parse`, during which [`as_bool`] reads booleans as `NbtOps` (`nbt`) or `JsonOps` does:
/// a data pack entry that a value from NBT refers to is JSON again.
pub fn reading<R>(nbt: bool, parse: impl FnOnce() -> R) -> R {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            READING_NBT.set(self.0);
        }
    }
    let _restore = Restore(READING_NBT.replace(nbt));
    parse()
}

/// `Codec.BOOL`: only a boolean in JSON (`JsonOps`); within [`reading_nbt`] also a number, true
/// unless zero (`NbtOps`).
pub fn as_bool(v: &Value) -> Option<bool> {
    v.as_bool().or_else(|| {
        let n = v.as_f64().filter(|_| READING_NBT.get())?;
        Some(n != 0.0)
    })
}

/// `Codec.BOOL.optionalFieldOf(key)`: a value that is no boolean ([`as_bool`]) is an error.
pub fn flag(o: &Map<String, Value>, key: &str) -> Result<Option<bool>, String> {
    o.get(key)
        .map(|v| as_bool(v).ok_or_else(|| format!("`{key}` is not a boolean: {v}")))
        .transpose()
}

/// `BigDecimal.longValueExact()` narrowed to byte, short, int or long; a number with a
/// fraction or beyond a long is a float when `(float) d == d`, else a double.
#[allow(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "Java's narrowing casts and exactness checks, as documented"
)]
fn smallest(n: &Number) -> Tag {
    // 2^63, the first double beyond a long.
    const LONG: f64 = 9_223_372_036_854_775_808.0;
    let whole = n.as_i64().or_else(|| {
        let d = n.as_f64()?;
        (d.fract() == 0.0 && (-LONG..LONG).contains(&d)).then_some(d as i64)
    });
    if let Some(l) = whole {
        return if let Ok(b) = i8::try_from(l) {
            Tag::Byte(b)
        } else if let Ok(s) = i16::try_from(l) {
            Tag::Short(s)
        } else {
            i32::try_from(l).map_or(Tag::Long(l), Tag::Int)
        };
    }
    let d = n.as_f64().unwrap_or(0.0);
    let f = d as f32;
    if f64::from(f) == d {
        Tag::Float(f)
    } else {
        Tag::Double(d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conv(json: &str) -> Tag {
        convert(&serde_json::from_str(json).unwrap_or(Value::Null))
    }

    #[test]
    fn convert_takes_the_smallest_type_like_json_ops() {
        assert_eq!(conv("1"), Tag::Byte(1));
        assert_eq!(conv("-128"), Tag::Byte(-128));
        assert_eq!(conv("200"), Tag::Short(200));
        assert_eq!(conv("40000"), Tag::Int(40000));
        assert_eq!(conv("3000000000"), Tag::Long(3_000_000_000));
        assert_eq!(conv("2.0"), Tag::Byte(2));
        assert_eq!(conv("0.5"), Tag::Float(0.5));
        assert_eq!(conv("0.1"), Tag::Double(0.1));
        assert_eq!(conv("1e20"), Tag::Double(1e20));
        assert_eq!(
            conv("1180591620717411303424"),
            Tag::Float(1_180_591_620_717_411_303_424.0)
        );
        assert_eq!(conv("true"), Tag::Byte(1));
        let Tag::Compound(c) = conv(r#"{"a": 1, "b": [1, 300]}"#) else {
            panic!("compound");
        };
        assert_eq!(c.get("a"), Some(&Tag::Byte(1)));
        assert_eq!(
            c.get("b"),
            Some(&Tag::List(List(vec![Tag::Byte(1), Tag::Short(300)])))
        );
    }

    #[test]
    fn to_nbt_keeps_ints_and_doubles() {
        let v = |s: &str| to_nbt(&serde_json::from_str(s).unwrap_or(Value::Null));
        assert_eq!(v("1"), Tag::Int(1));
        assert_eq!(v("3000000000"), Tag::Long(3_000_000_000));
        assert_eq!(v("0.5"), Tag::Double(0.5));
        assert_eq!(v("null"), Tag::Compound(Compound::new()));
    }
}
