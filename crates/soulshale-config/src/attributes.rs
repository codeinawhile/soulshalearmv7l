//! The highest values of attributes (`[attributes.max]`): what a server owner raises or lowers
//! of Vanilla's `RangedAttribute` maxima. The minima are Vanilla's and stay.

use soulshale_data::entity::{ATTRIBUTE_RANGES, ATTRIBUTES};
use soulshale_toml::kind;

use crate::SOULSHALE_FILE;

/// The maxima the operator set, by attribute (the index into [`ATTRIBUTES`]); the others keep
/// Vanilla's.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AttributeMaxima(Vec<(u8, f64)>);

impl AttributeMaxima {
    /// The set maxima, by registry id.
    pub fn iter(&self) -> impl Iterator<Item = (u8, f64)> + '_ {
        self.0.iter().copied()
    }

    /// Reads the `[attributes]` table.
    pub(crate) fn from_toml(section: Option<toml::Value>) -> Result<AttributeMaxima, String> {
        let mut out = AttributeMaxima::default();
        let Some(section) = section else {
            return Ok(out);
        };
        let toml::Value::Table(section) = section else {
            return Err(format!(
                "attributes: expected a table, found {}",
                kind(&section)
            ));
        };
        for (key, value) in section {
            if key != "max" {
                log::warn!("{SOULSHALE_FILE}: unknown key \"attributes.{key}\" is ignored");
                continue;
            }
            let toml::Value::Table(maxima) = value else {
                return Err(format!(
                    "attributes.max: expected a table, found {}",
                    kind(&value)
                ));
            };
            for (name, value) in maxima {
                out.read(&name, &value).map_err(|reason| {
                    format!("attributes.max.{}: {reason}", toml_edit::Key::new(&name))
                })?;
            }
        }
        Ok(out)
    }

    fn read(&mut self, name: &str, value: &toml::Value) -> Result<(), String> {
        let id = attribute_id(name)
            .ok_or("there is no attribute with this name (they are named as in /attribute)")?;
        let max = match value {
            toml::Value::Float(f) => *f,
            #[allow(
                clippy::cast_precision_loss,
                clippy::as_conversions,
                reason = "an integer written for a number option means its nearest double"
            )]
            toml::Value::Integer(i) => *i as f64,
            _ => return Err(format!("expected a number, found {}", kind(value))),
        };
        self.set(id, max)
    }

    /// Sets the maximum of the attribute `id`; refused when it is no finite number, below the
    /// attribute's minimum or set already.
    pub(crate) fn set(&mut self, id: u8, max: f64) -> Result<(), String> {
        let (min, _) = ATTRIBUTE_RANGES
            .get(usize::from(id))
            .ok_or("there is no such attribute")?;
        if !max.is_finite() {
            return Err("expected a finite number".to_owned());
        }
        if max < *min {
            return Err(format!("below the attribute's minimum of {min}"));
        }
        if self.0.iter().any(|(a, _)| *a == id) {
            return Err("set twice (\"minecraft:\" may be left out)".to_owned());
        }
        self.0.push((id, max));
        self.0.sort_by_key(|(a, _)| *a);
        Ok(())
    }
}

/// The registry id of an attribute by its name, with or without `minecraft:`.
pub(crate) fn attribute_id(name: &str) -> Option<u8> {
    ATTRIBUTES
        .iter()
        .position(|a| soulshale_data::registry::is_identifier(a.name, name))
        .and_then(|i| u8::try_from(i).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Result<AttributeMaxima, String> {
        let mut table = soulshale_toml::parse(text).unwrap();
        AttributeMaxima::from_toml(table.remove("attributes")).map_err(|e| crate::located(text, e))
    }

    #[test]
    fn maxima_are_read_by_registry_name() {
        let health = attribute_id("max_health").unwrap();
        let armor = attribute_id("minecraft:armor").unwrap();
        let maxima =
            read("[attributes.max]\nmax_health = 100000\n\"minecraft:armor\" = 5.5\n").unwrap();
        assert_eq!(
            maxima.iter().collect::<Vec<_>>(),
            [(armor, 5.5), (health, 100_000.0)]
        );
        assert_eq!(read("").unwrap(), AttributeMaxima::default());
    }

    #[test]
    fn mistakes_are_refused_with_their_line() {
        for (line, reason) in [
            ("max_helth = 5", "there is no attribute"),
            ("max_health = nan", "finite"),
            ("max_health = inf", "finite"),
            ("max_health = 0.5", "minimum of 1"),
            ("max_health = \"a\"", "expected a number, found a string"),
            (
                "\"minecraft:max_health\" = 2000\nmax_health = 2000",
                "set twice",
            ),
        ] {
            let error = read(&format!("# x\n[attributes.max]\n{line}\n")).unwrap_err();
            assert!(error.contains(reason), "{line}: {error}");
            assert!(error.starts_with("line "), "{line}: {error}");
        }
        let error = read("[attributes.max]\n\narmor = -1\n").unwrap_err();
        assert_eq!(
            error,
            "line 3: attributes.max.armor: below the attribute's minimum of 0"
        );
    }
}
