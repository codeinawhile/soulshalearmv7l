//! `settings.attribute.<name>.max` of `spigot.yml`: the highest values of four attributes.

use std::fmt::Write as _;

use soulshale_data::entity::ATTRIBUTE_RANGES;

use super::{Entry, Migrator, SPIGOT_YML, Yaml};
use crate::attributes::{AttributeMaxima, attribute_id};

/// The names of `spigot.yml` and those of the registry.
const NAMES: [(&str, &str); 4] = [
    ("maxHealth", "max_health"),
    ("movementSpeed", "movement_speed"),
    ("attackDamage", "attack_damage"),
    ("maxAbsorption", "max_absorption"),
];

impl Migrator {
    /// Takes the maxima over that differ from Vanilla's.
    pub(super) fn attribute_maxima(&mut self, spigot: &Yaml) {
        for (name, attribute) in NAMES {
            let Some(value) = spigot.at(&["settings", "attribute", name, "max"]) else {
                continue;
            };
            let path = format!("settings.attribute.{name}.max");
            self.mark(SPIGOT_YML, &path);
            let Some(id) = attribute_id(attribute) else {
                continue;
            };
            let max = value.text().and_then(|t| t.trim().parse::<f64>().ok());
            let checked = max
                .ok_or_else(|| "expected a number".to_owned())
                .and_then(|max| AttributeMaxima::default().set(id, max).map(|()| max));
            match checked {
                Ok(max) if is_vanilla(id, max) => {}
                Ok(max) => {
                    let entry = Entry {
                        value: toml::Value::Float(max),
                        source: format!("{SPIGOT_YML} {path}: {}", value.describe()),
                    };
                    self.attributes.insert(attribute, entry);
                }
                Err(e) => self
                    .problems
                    .push(format!("{SPIGOT_YML}: {path} is not migrated: {e}")),
            }
        }
    }

    /// Appends the `[attributes.max]` section, if there is any.
    pub(super) fn render_attributes(&self, out: &mut String) {
        if self.attributes.is_empty() {
            return;
        }
        out.push_str("\n[attributes.max]\n");
        for (name, entry) in &self.attributes {
            let _ = writeln!(out, "# Migrated from {}.", entry.source);
            let _ = writeln!(out, "{name} = {}", entry.value);
        }
    }
}

/// Whether `max` is Vanilla's maximum of the attribute `id`.
fn is_vanilla(id: u8, max: f64) -> bool {
    ATTRIBUTE_RANGES
        .get(usize::from(id))
        .is_some_and(|(_, vanilla)| vanilla.to_bits() == max.to_bits())
}
