//! Just enough binary NBT for the plugin data of worlds and chunks
//! ([`soulshale_abi::worlds::Worlds::plugin_data`]): the entries of a named root compound with their raw
//! payloads, kept as they are when one entry changes, and the conversion of a payload to and
//! from the bytes of a [`soulshale_abi::DataValue`] (little-endian, UTF-8); and a whole tree
//! ([`Tag`]) for the typed views of block entities.

use soulshale_abi::data_type as t;

use crate::error::{Error, ErrorCode, Result};

const END: u8 = 0;
const COMPOUND: u8 = 10;

/// One entry of a compound: its name, tag id and payload.
pub(crate) struct Entry {
    pub(crate) name: String,
    pub(crate) id: u8,
    pub(crate) payload: Vec<u8>,
}

fn bad() -> Error {
    Error::new(
        ErrorCode::InvalidArgument,
        "the host sent data that is no NBT compound",
    )
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if n > self.0.len() {
            return Err(bad());
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<usize> {
        let b = self.take(2)?;
        Ok(usize::from(u16::from_be_bytes([b[0], b[1]])))
    }

    fn len(&mut self) -> Result<usize> {
        let b = self.take(4)?;
        usize::try_from(i32::from_be_bytes([b[0], b[1], b[2], b[3]]).max(0)).map_err(|_| bad())
    }

    fn name(&mut self) -> Result<String> {
        let n = self.u16()?;
        mutf8_decode(self.take(n)?).ok_or_else(bad)
    }

    /// Skips the payload of a tag, at most `depth` levels deep.
    fn skip(&mut self, id: u8, depth: u32) -> Result<()> {
        if depth > 512 {
            return Err(bad());
        }
        match id {
            1 => drop(self.take(1)?),
            2 => drop(self.take(2)?),
            3 | 5 => drop(self.take(4)?),
            4 | 6 => drop(self.take(8)?),
            7 => {
                let n = self.len()?;
                self.take(n)?;
            }
            8 => {
                let n = self.u16()?;
                self.take(n)?;
            }
            9 => {
                let item = self.u8()?;
                for _ in 0..self.len()? {
                    self.skip(item, depth + 1)?;
                }
            }
            COMPOUND => loop {
                let id = self.u8()?;
                if id == END {
                    break;
                }
                let n = self.u16()?;
                self.take(n)?;
                self.skip(id, depth + 1)?;
            },
            11 => {
                let n = self.len()?;
                self.take(n.checked_mul(4).ok_or_else(bad)?)?;
            }
            12 => {
                let n = self.len()?;
                self.take(n.checked_mul(8).ok_or_else(bad)?)?;
            }
            _ => return Err(bad()),
        }
        Ok(())
    }
}

/// The entries of a named root compound; none for empty bytes.
pub(crate) fn read_compound(nbt: &[u8]) -> Result<Vec<Entry>> {
    if nbt.is_empty() {
        return Ok(Vec::new());
    }
    let mut r = Reader(nbt);
    if r.u8()? != COMPOUND {
        return Err(bad());
    }
    r.name()?;
    let mut entries = Vec::new();
    loop {
        let id = r.u8()?;
        if id == END {
            return Ok(entries);
        }
        let name = r.name()?;
        let start = r.0;
        r.skip(id, 0)?;
        let payload = start[..start.len() - r.0.len()].to_vec();
        entries.push(Entry { name, id, payload });
    }
}

/// A tag of binary NBT, read whole ([`read_tree`]).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Tag {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    Bytes(Vec<i8>),
    String(String),
    List(Vec<Tag>),
    Compound(Vec<(String, Tag)>),
    Ints(Vec<i32>),
    Longs(Vec<i64>),
}

impl Reader<'_> {
    fn array<const N: usize, T>(&mut self, of: fn([u8; N]) -> T) -> Result<Vec<T>> {
        let n = self.len()?;
        let bytes = self.take(n.checked_mul(N).ok_or_else(bad)?)?;
        Ok(bytes.as_chunks::<N>().0.iter().map(|c| of(*c)).collect())
    }

    fn fixed<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.take(N)?.try_into().map_err(|_| bad())
    }

    /// The payload of a tag, at most `depth` levels deep.
    fn tag(&mut self, id: u8, depth: u32) -> Result<Tag> {
        if depth > 512 {
            return Err(bad());
        }
        Ok(match id {
            1 => Tag::Byte(i8::from_be_bytes(self.fixed()?)),
            2 => Tag::Short(i16::from_be_bytes(self.fixed()?)),
            3 => Tag::Int(i32::from_be_bytes(self.fixed()?)),
            4 => Tag::Long(i64::from_be_bytes(self.fixed()?)),
            5 => Tag::Float(f32::from_be_bytes(self.fixed()?)),
            6 => Tag::Double(f64::from_be_bytes(self.fixed()?)),
            7 => Tag::Bytes(self.array(i8::from_be_bytes)?),
            8 => Tag::String(self.name()?),
            9 => {
                let item = self.u8()?;
                let n = self.len()?;
                let mut items = Vec::with_capacity(n.min(1024));
                for _ in 0..n {
                    items.push(self.tag(item, depth + 1)?);
                }
                Tag::List(items)
            }
            COMPOUND => {
                let mut entries = Vec::new();
                loop {
                    let id = self.u8()?;
                    if id == END {
                        break;
                    }
                    let name = self.name()?;
                    entries.push((name, self.tag(id, depth + 1)?));
                }
                Tag::Compound(entries)
            }
            11 => Tag::Ints(self.array(i32::from_be_bytes)?),
            12 => Tag::Longs(self.array(i64::from_be_bytes)?),
            _ => return Err(bad()),
        })
    }
}

impl Tag {
    /// The entry of a compound.
    pub(crate) fn get(&self, name: &str) -> Option<&Tag> {
        match self {
            Tag::Compound(entries) => entries.iter().find(|(n, _)| n == name).map(|(_, t)| t),
            _ => None,
        }
    }

    /// A whole number.
    pub(crate) fn int(&self) -> Option<i64> {
        match *self {
            Tag::Byte(v) => Some(i64::from(v)),
            Tag::Short(v) => Some(i64::from(v)),
            Tag::Int(v) => Some(i64::from(v)),
            Tag::Long(v) => Some(v),
            _ => None,
        }
    }

    /// A string.
    pub(crate) fn str(&self) -> Option<&str> {
        match self {
            Tag::String(v) => Some(v),
            _ => None,
        }
    }

    /// The items of a list (none for another tag).
    pub(crate) fn list(&self) -> &[Tag] {
        match self {
            Tag::List(items) => items,
            _ => &[],
        }
    }

    /// The tag as JSON, as a text component reads: bytes 0 and 1 (the flags) as booleans.
    pub(crate) fn to_json(&self, out: &mut String) {
        let list = |out: &mut String, items: &mut dyn Iterator<Item = String>| {
            out.push('[');
            out.push_str(&items.collect::<Vec<_>>().join(","));
            out.push(']');
        };
        match self {
            Tag::Byte(0) => out.push_str("false"),
            Tag::Byte(1) => out.push_str("true"),
            Tag::Byte(v) => out.push_str(&v.to_string()),
            Tag::Short(v) => out.push_str(&v.to_string()),
            Tag::Int(v) => out.push_str(&v.to_string()),
            Tag::Long(v) => out.push_str(&v.to_string()),
            Tag::Float(v) => out.push_str(&finite(f64::from(*v))),
            Tag::Double(v) => out.push_str(&finite(*v)),
            Tag::Bytes(v) => list(out, &mut v.iter().map(i8::to_string)),
            Tag::Ints(v) => list(out, &mut v.iter().map(i32::to_string)),
            Tag::Longs(v) => list(out, &mut v.iter().map(i64::to_string)),
            Tag::String(v) => json_string(out, v),
            Tag::List(items) => list(
                out,
                &mut items.iter().map(|t| {
                    let mut s = String::new();
                    t.to_json(&mut s);
                    s
                }),
            ),
            Tag::Compound(entries) => {
                out.push('{');
                for (i, (name, tag)) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    json_string(out, name);
                    out.push(':');
                    tag.to_json(out);
                }
                out.push('}');
            }
        }
    }
}

/// A number JSON can hold (0 for infinities and NaN).
fn finite(v: f64) -> String {
    if v.is_finite() {
        v.to_string()
    } else {
        "0".to_owned()
    }
}

/// A JSON (and SNBT) string literal.
pub(crate) fn json_string(out: &mut String, text: &str) {
    use std::fmt::Write as _;
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if u32::from(c) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// The root compound of binary NBT (a named root with any name); an empty compound for empty
/// bytes.
pub(crate) fn read_tree(nbt: &[u8]) -> Result<Tag> {
    if nbt.is_empty() {
        return Ok(Tag::Compound(Vec::new()));
    }
    let mut r = Reader(nbt);
    if r.u8()? != COMPOUND {
        return Err(bad());
    }
    r.name()?;
    r.tag(COMPOUND, 0)
}

/// A named root compound (empty name) of entries; empty bytes for none.
pub(crate) fn write_compound(entries: &[Entry]) -> Result<Vec<u8>> {
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = vec![COMPOUND, 0, 0];
    for e in entries {
        out.push(e.id);
        let name = mutf8_encode(&e.name);
        let len = u16::try_from(name.len())
            .map_err(|_| Error::new(ErrorCode::InvalidArgument, "the key is too long"))?;
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(&name);
        out.extend_from_slice(&e.payload);
    }
    out.push(END);
    Ok(out)
}

/// Reverses the byte order of each `width`-byte number.
fn swap(bytes: &[u8], width: usize) -> Vec<u8> {
    bytes
        .chunks(width)
        .flat_map(|c| c.iter().rev().copied())
        .collect()
}

/// The [`soulshale_abi::DataValue`] kind and bytes of a payload; `None` for lists and compounds (the
/// host passes them as SNBT, which this module does not write).
pub(crate) fn to_value(id: u8, payload: &[u8]) -> Option<(u32, Vec<u8>)> {
    let (kind, width) = match id {
        1 => (t::BYTE, 1),
        2 => (t::SHORT, 2),
        3 => (t::INT, 4),
        4 => (t::LONG, 8),
        5 => (t::FLOAT, 4),
        6 => (t::DOUBLE, 8),
        7 => return Some((t::BYTE_ARRAY, payload.get(4..)?.to_vec())),
        8 => {
            let text = mutf8_decode(payload.get(2..)?)?;
            return Some((t::STRING, text.into_bytes()));
        }
        11 => return Some((t::INT_ARRAY, swap(payload.get(4..)?, 4))),
        12 => return Some((t::LONG_ARRAY, swap(payload.get(4..)?, 8))),
        _ => return None,
    };
    Some((kind, swap(payload, width)))
}

/// The tag id and payload of an [`soulshale_abi::DataValue`]'s kind and bytes.
pub(crate) fn from_value(kind: u32, bytes: &[u8]) -> Result<(u8, Vec<u8>)> {
    let invalid = |m: &str| Error::new(ErrorCode::InvalidArgument, m);
    let fixed = |id: u8, width: usize| {
        (bytes.len() == width)
            .then(|| (id, swap(bytes, width)))
            .ok_or_else(|| invalid("the bytes do not fit the value's type"))
    };
    let array = |id: u8, width: usize| -> Result<(u8, Vec<u8>)> {
        if !bytes.len().is_multiple_of(width) {
            return Err(invalid("the bytes do not fit the value's type"));
        }
        let n = i32::try_from(bytes.len() / width).map_err(|_| invalid("the value is too long"))?;
        let mut out = n.to_be_bytes().to_vec();
        out.extend(swap(bytes, width));
        Ok((id, out))
    };
    match kind {
        t::BYTE => fixed(1, 1),
        t::SHORT => fixed(2, 2),
        t::INT => fixed(3, 4),
        t::LONG => fixed(4, 8),
        t::FLOAT => fixed(5, 4),
        t::DOUBLE => fixed(6, 8),
        t::BYTE_ARRAY => array(7, 1),
        t::INT_ARRAY => array(11, 4),
        t::LONG_ARRAY => array(12, 8),
        t::STRING => {
            let text =
                std::str::from_utf8(bytes).map_err(|_| invalid("the string is not UTF-8"))?;
            let encoded = mutf8_encode(text);
            let len =
                u16::try_from(encoded.len()).map_err(|_| invalid("the string is too long"))?;
            let mut out = len.to_be_bytes().to_vec();
            out.extend(encoded);
            Ok((8, out))
        }
        t::LIST | t::COMPOUND => Err(Error::new(
            ErrorCode::Unsupported,
            "lists and compounds of world and chunk data: raw::worlds::set_plugin_data",
        )),
        _ => Err(invalid("no such data type")),
    }
}

/// Java's modified UTF-8 of a string: NUL as two bytes, characters beyond the BMP as two
/// three-byte surrogates.
fn mutf8_encode(text: &str) -> Vec<u8> {
    // The low byte of a value below 256.
    let byte = |v: u16| v.to_le_bytes()[0];
    let mut out = Vec::with_capacity(text.len());
    for unit in text.encode_utf16() {
        match unit {
            0x0001..=0x007F => out.push(byte(unit)),
            0x0000 | 0x0080..=0x07FF => {
                out.extend([0xC0 | byte(unit >> 6), 0x80 | byte(unit & 0x3F)]);
            }
            _ => out.extend([
                0xE0 | byte(unit >> 12),
                0x80 | byte((unit >> 6) & 0x3F),
                0x80 | byte(unit & 0x3F),
            ]),
        }
    }
    out
}

/// A string of Java's modified UTF-8.
fn mutf8_decode(bytes: &[u8]) -> Option<String> {
    let mut units = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        let cont = |k: usize| bytes.get(i + k).map(|c| u16::from(c & 0x3F));
        let (unit, n) = match b {
            0x00..=0x7F => (u16::from(b), 1),
            0xC0..=0xDF => ((u16::from(b & 0x1F) << 6) | cont(1)?, 2),
            0xE0..=0xEF => ((u16::from(b & 0x0F) << 12) | (cont(1)? << 6) | cont(2)?, 3),
            _ => return None,
        };
        units.push(unit);
        i += n;
    }
    String::from_utf16(&units).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_round_trip_through_a_compound() {
        let values: [(u32, Vec<u8>); 5] = [
            (t::INT, 7i32.to_le_bytes().to_vec()),
            (t::DOUBLE, 1.5f64.to_le_bytes().to_vec()),
            (t::STRING, "a\0b😀".as_bytes().to_vec()),
            (
                t::LONG_ARRAY,
                [1i64, -2].iter().flat_map(|v| v.to_le_bytes()).collect(),
            ),
            (t::BYTE_ARRAY, vec![1, 2, 3]),
        ];
        let entries: Vec<Entry> = values
            .iter()
            .enumerate()
            .map(|(i, (kind, bytes))| {
                let (id, payload) = from_value(*kind, bytes).unwrap();
                Entry {
                    name: format!("p:k{i}"),
                    id,
                    payload,
                }
            })
            .collect();
        let nbt = write_compound(&entries).unwrap();
        assert_eq!(&nbt[..7], &[COMPOUND, 0, 0, 3, 0, 4, b'p']);
        let read = read_compound(&nbt).unwrap();
        for (e, (kind, bytes)) in read.iter().zip(&values) {
            assert_eq!(to_value(e.id, &e.payload), Some((*kind, bytes.clone())));
        }
        assert!(read_compound(&nbt[..nbt.len() - 1]).is_err());
    }

    #[test]
    fn a_tree_reads_and_turns_into_json() {
        // {t:{m:[{text:"a\""},{bold:1b}],g:1b,i:[I;1,-1]}}
        let nbt: Vec<u8> = [
            &[COMPOUND, 0, 0, COMPOUND, 0, 1, b't'][..],
            &[9, 0, 1, b'm', COMPOUND, 0, 0, 0, 2],
            &[8, 0, 4, b't', b'e', b'x', b't', 0, 2, b'a', b'"', END],
            &[1, 0, 4, b'b', b'o', b'l', b'd', 1, END],
            &[1, 0, 1, b'g', 1],
            &[
                11, 0, 1, b'i', 0, 0, 0, 2, 0, 0, 0, 1, 0xFF, 0xFF, 0xFF, 0xFF,
            ],
            &[END, END],
        ]
        .concat();
        let tree = read_tree(&nbt).unwrap();
        let t = tree.get("t").unwrap();
        assert_eq!(t.get("g").and_then(Tag::int), Some(1));
        assert_eq!(t.get("i"), Some(&Tag::Ints(vec![1, -1])));
        let mut json = String::new();
        t.to_json(&mut json);
        assert_eq!(
            json,
            r#"{"m":[{"text":"a\""},{"bold":true}],"g":true,"i":[1,-1]}"#
        );
        assert!(read_tree(&nbt[..nbt.len() - 1]).is_err());
    }
}
