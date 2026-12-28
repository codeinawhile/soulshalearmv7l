//! `soulshale.data`: the host side of [`soulshale_abi::data`].

#[allow(
    unused_imports,
    clippy::wildcard_imports,
    reason = "the generated code names the types of the definition"
)]
use soulshale_abi::data::*;
#[allow(
    unused_imports,
    clippy::wildcard_imports,
    reason = "the generated code names the definition's types"
)]
use soulshale_abi::{
    Aabb, BlockBox, BlockPos, BlockState, Bool, Bytes, Ctx, DataValue, Each, In, InOut, ItemStack,
    Items, ItemsMut, Key, Location, Opt, Owner, PluginId, Ptr, Str, Text, Uuid, Value, Vec3,
    WorldHandle,
};

soulshale_abi::soulshale_data!(crate::api::generate::host_interface {
    global DataGlobal, read DataRead, write DataWrite, host DataHost;
});

use std::collections::BTreeSet;
use std::io::Write as _;
use std::path::Path;
use std::sync::PoisonError;

use soulshale_abi::status;

use crate::Plugin;
use crate::api::{Error, HostCall, Result, keys};

/// Largest plugin config read.
const MAX_CONFIG: u64 = 1024 * 1024;

/// A plugin's loaded config.
#[derive(Debug)]
pub(crate) struct Config {
    table: toml::Table,
    /// The file as it was loaded or saved last.
    text: String,
    /// The keys set since then, none of them within another one.
    changed: BTreeSet<Vec<String>>,
}

impl Config {
    /// The path `key` has a new value.
    fn note(&mut self, key: Vec<String>) {
        if (1..=key.len()).any(|n| key.get(..n).is_some_and(|k| self.changed.contains(k))) {
            return;
        }
        let within: Vec<Vec<String>> = self
            .changed
            .range(key.clone()..)
            .take_while(|k| k.starts_with(&key))
            .cloned()
            .collect();
        for k in &within {
            self.changed.remove(k);
        }
        self.changed.insert(key);
    }

    /// `text` with the values that were set.
    fn applied(&self, text: &str) -> std::result::Result<String, String> {
        let changed = self.changed.iter().map(Vec::as_slice);
        soulshale_toml::set(text, changed, &self.table)
    }
}

impl Plugin {
    /// Loads `config.toml` of the plugin's data folder, written from `defaults` first when it
    /// does not exist.
    pub(crate) fn config_load(&self, defaults: &str) -> Result<()> {
        let path = self.data_dir.join("config.toml");
        let exists = if self.parent.is_some() {
            soulshale_platform::fs::symlink_metadata(&path).is_ok()
        } else {
            path.exists()
        };
        if !exists
            && !defaults.is_empty()
            && let Err(e) = self.config_write(&path, defaults)
        {
            log::error!("[{}] Cannot write {}: {e}", self.id(), path.display());
            return Err(Error::new(
                status::ERROR,
                format!("cannot write the config: {e}"),
            ));
        }
        match read_config(&path, self.parent.is_some()) {
            Ok((table, text)) => {
                *self.config.lock().unwrap_or_else(PoisonError::into_inner) = Some(Config {
                    table,
                    text,
                    changed: BTreeSet::new(),
                });
                Ok(())
            }
            Err(e) => {
                log::error!("[{}] {}: {e}", self.id(), path.display());
                Err(Error::invalid(format!("the config is invalid: {e}")))
            }
        }
    }

    /// Converts the value of a dotted key of the loaded config with `f`.
    pub(crate) fn config_value<R>(
        &self,
        key: &str,
        f: impl FnOnce(&toml::Value) -> Result<R>,
    ) -> Result<R> {
        let config = self.config.lock().unwrap_or_else(PoisonError::into_inner);
        let table = &config
            .as_ref()
            .ok_or_else(|| Error::new(status::WRONG_PHASE, "the config is not loaded"))?
            .table;
        let mut parts = key.split('.');
        let first = parts.next().and_then(|k| table.get(k));
        match parts.try_fold(first, |v, k| Some(v.and_then(|v| v.get(k)))) {
            Some(Some(value)) => f(value),
            _ => Err(Error::not_found(format!("the config has no {key}"))),
        }
    }

    /// Sets a dotted key of the loaded config to a value given in TOML.
    pub(crate) fn config_set(&self, key: &str, value: &str) -> Result<()> {
        // A TOML value parses as the value of a one-key document.
        let value = soulshale_toml::parse(&format!("v = {value}"))
            .ok()
            .and_then(|mut doc| doc.remove("v"))
            .ok_or_else(|| Error::invalid("the value is no TOML value"))?;
        let mut config = self.config.lock().unwrap_or_else(PoisonError::into_inner);
        let config = config
            .as_mut()
            .ok_or_else(|| Error::new(status::WRONG_PHASE, "the config is not loaded"))?;
        let parts: Vec<&str> = key.split('.').collect();
        let (last, path) = parts
            .split_last()
            .filter(|_| parts.iter().all(|p| !p.is_empty()))
            .ok_or_else(|| Error::invalid("invalid config key"))?;
        let mut at = &mut config.table;
        for part in path {
            let entry = at
                .entry((*part).to_owned())
                .or_insert_with(|| toml::Value::Table(toml::Table::new()));
            let toml::Value::Table(next) = entry else {
                return Err(Error::invalid(format!("{part} is no table")));
            };
            at = next;
        }
        at.insert((*last).to_owned(), value);
        config.note(parts.iter().map(|p| (*p).to_owned()).collect());
        Ok(())
    }

    /// Writes a config file: a new file takes the place of the old one, so a reader never sees
    /// half of it. A child plugin writes to its folder itself: there whatever has the name
    /// goes, so a link is not followed.
    fn config_write(&self, path: &Path, text: &str) -> std::io::Result<()> {
        use soulshale_platform::fs;
        if self.parent.is_some() {
            return replace_file(path, text);
        }
        let path = crate::canonical(path);
        match replace_file(&path, text) {
            // A folder that takes no new file, or a file that is a mount of its own.
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ResourceBusy
                ) =>
            {
                fs::write(&path, text)
            }
            result => result,
        }
    }

    /// Writes the values that were set to `config.toml`. What the owner changed in the file
    /// since it was loaded stays.
    pub(crate) fn config_save(&self) -> Result<()> {
        let path = self.data_dir.join("config.toml");
        // Held while writing: one save after the other.
        let mut config = self.config.lock().unwrap_or_else(PoisonError::into_inner);
        let config = config
            .as_mut()
            .ok_or_else(|| Error::new(status::WRONG_PHASE, "the config is not loaded"))?;
        let on_disk = read_config(&path, self.parent.is_some())
            .ok()
            .filter(|(_, text)| !text.is_empty())
            .and_then(|(_, text)| config.applied(&text).ok());
        // The file is gone or broken: as it was before.
        let text = match on_disk {
            Some(text) => text,
            None => config
                .applied(&config.text)
                .map_err(|e| Error::new(status::ERROR, e))?,
        };
        self.config_write(&path, &text).map_err(|e| {
            log::error!("[{}] Cannot write {}: {e}", self.id(), path.display());
            Error::new(status::ERROR, format!("cannot write the config: {e}"))
        })?;
        config.text = text;
        config.changed.clear();
        Ok(())
    }
}

/// Puts a new file with `text` in the place of `path`, with the permissions of the old one.
fn replace_file(path: &Path, text: &str) -> std::io::Result<()> {
    use soulshale_platform::fs;
    let new = path.with_extension("toml.new");
    let _ = fs::remove_file(&new);
    let written = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&new)
        .and_then(|mut file| {
            // Before the text: it may hold a password only the owner may read.
            if let Ok(old) = fs::symlink_metadata(path)
                && old.is_file()
            {
                // Not every file system has permissions.
                let _ = fs::set_permissions(&new, old.permissions());
            }
            file.write_all(text.as_bytes())?;
            drop(file);
            fs::rename(&new, path)
        });
    if written.is_err() {
        let _ = fs::remove_file(&new);
    }
    written
}

/// Reads a config: its values and its text; `plain`: only a file that is no link.
fn read_config(path: &Path, plain: bool) -> std::result::Result<(toml::Table, String), String> {
    use std::io::Read as _;
    let file = if plain {
        soulshale_platform::fs::open_plain(path)
    } else {
        soulshale_platform::fs::File::open(path)
    };
    let file = match file {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(e) => return Err(e.to_string()),
    };
    let mut text = String::new();
    file.take(MAX_CONFIG)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    Ok((soulshale_toml::parse(&text)?, text))
}

/// The error of a config value of another type.
fn wrong_type(key: &str, ty: &str) -> Error {
    Error::invalid(format!("{key} is no {ty}"))
}

/// A config value as TOML text (a table without its header).
pub(crate) fn toml_text(value: &toml::Value) -> Result<String> {
    match value {
        toml::Value::Table(t) => {
            toml::to_string(t).map_err(|e| Error::new(status::ERROR, e.to_string()))
        }
        v => Ok(v.to_string()),
    }
}

/// A config value as a float (integers convert).
pub(crate) fn float_value(key: &str, value: &toml::Value) -> Result<f64> {
    match value {
        toml::Value::Float(f) => Ok(*f),
        #[allow(
            clippy::cast_precision_loss,
            reason = "a config integer read as a float, as TOML readers do"
        )]
        toml::Value::Integer(i) => Ok(*i as f64),
        _ => Err(wrong_type(key, "number")),
    }
}

impl DataHost for HostCall<'_> {
    fn config_load(&self, defaults: &str) -> Result<()> {
        self.plugin.config_load(defaults)
    }

    fn config_string(&self, key: &str) -> Result<String> {
        self.plugin.config_value(key, |v| match v {
            toml::Value::String(s) => Ok(s.clone()),
            _ => Err(wrong_type(key, "string")),
        })
    }

    fn config_int(&self, key: &str) -> Result<i64> {
        self.plugin.config_value(key, |v| match v {
            toml::Value::Integer(i) => Ok(*i),
            _ => Err(wrong_type(key, "integer")),
        })
    }

    fn config_float(&self, key: &str) -> Result<f64> {
        self.plugin.config_value(key, |v| float_value(key, v))
    }

    fn config_bool(&self, key: &str) -> Result<bool> {
        self.plugin.config_value(key, |v| match v {
            toml::Value::Boolean(b) => Ok(*b),
            _ => Err(wrong_type(key, "boolean")),
        })
    }

    fn config_toml(&self, key: &str) -> Result<String> {
        self.plugin.config_value(key, toml_text)
    }

    fn config_set(&self, key: &str, toml: &str) -> Result<()> {
        self.plugin.config_set(key, toml)
    }

    fn config_save(&self) -> Result<()> {
        self.plugin.config_save()
    }

    fn key(&self, name: &str) -> Result<Key> {
        crate::quota::key(self.plugin, name)?;
        keys::intern(name)
    }

    fn key_name(&self, key: Key) -> Result<String> {
        keys::require(key).map(str::to_owned)
    }

    fn modify_registry(&self, spec: &RegistryModifierSpec) -> Result<()> {
        self.inner.add_registry_modifier(self.plugin, spec)
    }

    fn defer_data_pack(&self, name: &str) -> Result<()> {
        self.inner.defer_data_pack(self.plugin, name)
    }

    fn game(&self, out: &mut dyn FnMut(&GameInfo)) -> Result<()> {
        let settings = &self.inner.settings;
        out(&GameInfo {
            size: soulshale_abi::size_of::<GameInfo>(),
            data_version: settings.data_version,
            protocol: settings.game.protocol,
            minecraft: Str::new(&settings.game.minecraft),
            brand: Str::new(&settings.game.brand),
            version: Str::new(&settings.game.version),
        });
        Ok(())
    }
}
