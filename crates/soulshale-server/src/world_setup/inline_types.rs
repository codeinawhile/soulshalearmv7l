//! Dimension types written into a dimension instead of the key of a registry entry
//! (`DimensionType.CODEC` takes both). The client knows types only by their registry id, so
//! Vanilla loads such a dimension, but its login and respawn packets fail for it. Here the type
//! becomes an entry of its own behind those of the data packs, and everything else, clients
//! included, finds it by its key.
//!
//! Servers before that took the type with the key of the dimension. Chunks they generated may
//! not fit the build limits of the right type: then the dimension keeps the old type.

use std::path::{Path, PathBuf};

use serde_json::Value;
use serde_json::value::RawValue;
use soulshale_data::names;
use soulshale_datapack::LoadedPacks;
use soulshale_storage::stored_heights::{Bounds, HeightCheck};

use super::WorldGen;
use crate::server::StartError;

/// The booleans of a dimension type outside its attributes.
const BOOLEANS: [&str; 4] = [
    "has_fixed_time",
    "has_skylight",
    "has_ceiling",
    "has_ender_dragon_fight",
];

/// The booleans of a dimension type that was NBT, where they are numbers. Data pack entries are
/// JSON, and everything that reads them expects that.
pub(super) fn restore_booleans(json: &mut Value) {
    for key in BOOLEANS {
        if let Some(value) = json.get_mut(key)
            && let Some(n) = value.as_f64()
        {
            *value = Value::Bool(n != 0.0);
        }
    }
}

/// The key a dimension's own type gets.
fn own_key(dimension: &str) -> String {
    format!("soulshale:{}", dimension.replacen(':', "/", 1))
}

/// The build limits of a dimension type, read as [`super::world_info`] does.
fn bounds(json: &Value) -> Result<Bounds, String> {
    let int = |key: &str| json.get(key).and_then(Value::as_i64);
    let min_y = int("min_y").and_then(|v| i32::try_from(v).ok());
    let height = int("height").and_then(|v| u32::try_from(v).ok());
    let min_y = min_y.ok_or("`min_y` is missing or no whole number")?;
    let height = height.ok_or("`height` is missing or no whole number")?;
    crate::dimensions::check_bounds(min_y, height)?;
    Ok(Bounds { min_y, height })
}

fn entry(packs: &LoadedPacks, kind: &str) -> Option<Value> {
    let entry = packs.registry(names::registry::DIMENSION_TYPE)?.get(kind)?;
    serde_json::from_str(entry.json.get()).ok()
}

/// The registry entry that is the same type as `inline`.
fn same_entry(packs: &LoadedPacks, inline: &Value) -> Option<String> {
    packs
        .registry(names::registry::DIMENSION_TYPE)?
        .entries()
        .iter()
        .find(|e| serde_json::from_str::<Value>(e.json.get()).is_ok_and(|json| json == *inline))
        .map(|e| e.id.clone())
}

/// The height check of a dimension whose type differs in height from the one older versions
/// took, for [`WorldGen::renew_checks`].
#[derive(Debug, Clone)]
pub(super) struct Checked {
    dimension: String,
    /// The folder of an extra world's chunks.
    extra: Option<PathBuf>,
    check: HeightCheck,
}

impl WorldGen {
    /// Gives the types written into the dimensions their keys, the matching entry's or a new
    /// one's in `packs`. `stored_dir` is where a dimension's chunks are now.
    pub(crate) fn name_types(
        &mut self,
        packs: Option<&mut LoadedPacks>,
        stored_dir: impl Fn(&str) -> Result<PathBuf, StartError>,
    ) -> Result<(), StartError> {
        let Some(packs) = packs else {
            return Ok(());
        };
        let mut added = Vec::new();
        for stem in &mut self.stems {
            let Some(inline) = stem.inline_type.take() else {
                continue;
            };
            let id = &stem.id;
            let error = |e: String| StartError::Io(format!("dimension {id}: its `type`: {e}"));
            let right = bounds(&inline).map_err(error)?;
            let old = entry(packs, id).and_then(|json| bounds(&json).ok());
            if let Some(old) = old
                && old != right
            {
                let dir = stored_dir(id)?;
                let check = HeightCheck::run(&dir, &[right, old])
                    .map_err(|e| StartError::io(&dir, &e))?
                    .ok_or_else(|| fits_neither(id, &dir, right, old))?;
                let used = check.used();
                self.checked.push(Checked {
                    dimension: id.clone(),
                    extra: None,
                    check,
                });
                if used == old {
                    log::warn!(
                        "Dimension {id}: older versions generated its chunks with the dimension \
                         type {id} ({} blocks high from y {}) instead of its own ({} from y {}). \
                         It keeps {id}, because its chunks would lose blocks or not load",
                        old.height,
                        old.min_y,
                        right.height,
                        right.min_y
                    );
                    continue;
                }
            }
            if let Some(same) = same_entry(packs, &inline) {
                stem.kind = same;
                continue;
            }
            let key = own_key(id);
            let json = RawValue::from_string(inline.to_string());
            added.push((key.clone(), json.map_err(|e| error(e.to_string()))?));
            stem.kind = key;
        }
        if added.is_empty() {
            return Ok(());
        }
        packs
            .add_entries(names::registry::DIMENSION_TYPE, added)
            .map_err(|e| StartError::Io(format!("dimension types: {e}")))
    }

    /// The dimension type of the extra world `key`, whose settings are `saved` and whose chunks
    /// are in `dir`. Clients that are online know no new types, so a type of its own needs a
    /// matching entry; without one the world keeps the type older versions took, unless that
    /// would cut chunks.
    pub(crate) fn extra_world_type(
        &mut self,
        key: &str,
        saved: &WorldGen,
        packs: Option<&LoadedPacks>,
        dir: &Path,
    ) -> Result<String, StartError> {
        let stem = saved.stems.iter().find(|s| s.id == key);
        let old = stem.map(|s| s.kind.clone()).unwrap_or_default();
        let (Some(packs), Some(inline)) = (packs, stem.and_then(|s| s.inline_type.as_ref())) else {
            return Ok(old);
        };
        let help = "Put the type into a data pack (data/<namespace>/dimension_type/<name>.json) \
                    and write its name into the world's world_gen_settings.dat";
        let refused = |e: &str| {
            StartError::Io(format!(
                "world {key}: its dimension type is written into the world, which only works for \
                 the dimensions of the main world: {e}. {help}"
            ))
        };
        let same = same_entry(packs, inline);
        let right = bounds(inline).map_err(|e| refused(&e))?;
        let old_bounds = entry(packs, &old).and_then(|json| bounds(&json).ok());
        let mut used = right;
        // The old type is unknown when the world got another key, but its chunks may have it.
        if old_bounds != Some(right) && (same.is_some() || old_bounds.is_some()) {
            // Without an entry the right type cannot be used.
            let candidates: Vec<Bounds> = (same.is_some().then_some(right).into_iter())
                .chain(old_bounds)
                .collect();
            let check = HeightCheck::run(dir, &candidates)
                .map_err(|e| StartError::io(dir, &e))?
                .ok_or_else(|| match (&same, old_bounds) {
                    (Some(_), Some(old)) => fits_neither(key, dir, right, old),
                    (Some(same), None) => StartError::Io(format!(
                        "world {key}: its chunks in {} do not fit its dimension type {same} ({} \
                         blocks high from y {}) and would lose blocks or not load. Nothing was \
                         changed. Write the name of the type they were generated with into the \
                         world's world_gen_settings.dat",
                        dir.display(),
                        right.height,
                        right.min_y
                    )),
                    (None, _) => refused(&format!(
                        "with {old} instead its chunks would lose blocks or not load"
                    )),
                })?;
            used = check.used();
            self.checked.push(Checked {
                dimension: key.to_owned(),
                extra: Some(dir.to_owned()),
                check,
            });
        }
        match same {
            Some(same) if used == right => return Ok(same),
            Some(same) => log::warn!(
                "World {key}: older versions generated its chunks with the dimension type {old} \
                 instead of {same}. It keeps {old}, because its chunks would lose blocks or not \
                 load"
            ),
            None if old_bounds.is_none() => {
                return Err(refused(&format!("there is no type {old} to take instead")));
            }
            None => log::warn!(
                "World {key}: its own dimension type is not used, it runs with {old}. {help}"
            ),
        }
        Ok(old)
    }

    /// Forgets the check of the extra world `key`, which is opened or created anew.
    pub(crate) fn forget_check(&mut self, key: &str) {
        self.checked.retain(|c| c.dimension != key);
    }

    /// Renews the notes of the height checks after everything is saved, so that the next start
    /// need not read the chunks again. `dir` is where a dimension of the main world is,
    /// `is_open` whether an extra world is still open.
    pub(crate) fn renew_checks(
        &self,
        dir: impl Fn(&str) -> PathBuf,
        is_open: impl Fn(&str) -> bool,
    ) {
        for checked in &self.checked {
            match &checked.extra {
                Some(extra) if is_open(&checked.dimension) => checked.check.renew(extra),
                Some(_) => {}
                None => checked.check.renew(&dir(&checked.dimension)),
            }
        }
    }
}

/// With either type some chunks in `dir` would lose blocks.
fn fits_neither(dimension: &str, dir: &Path, right: Bounds, old: Bounds) -> StartError {
    StartError::Io(format!(
        "{dimension}: its chunks in {} were stored with different world heights. Its own dimension \
         type is {} blocks high from y {}, the type that older versions took is {} from y {}, and \
         with either some chunks would lose blocks. Nothing was changed. In an Anvil world, \
         write a type into the dimension that is high enough for all of them. Chunks in the own \
         format load only with the height they were stored with: restore a backup from before the \
         older version ran",
        dir.display(),
        right.height,
        right.min_y,
        old.height,
        old.min_y,
    ))
}

#[cfg(test)]
mod tests;
