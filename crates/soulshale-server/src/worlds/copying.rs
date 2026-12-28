//! The files of a running world's copy (`soulshale.worlds.snapshot`): a world of its own in a
//! dimension folder of the default world, where new extra worlds are created.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use soulshale_nbt::Compound;
use soulshale_plugin_host::api::Result;
use soulshale_storage::level_dat::{GeneratorRecord, LevelData, Spawn};
use soulshale_storage::world_copy;

use super::world_uid;
use crate::dimensions::Environment;
use crate::server::StartError;

/// Where the copy goes.
#[derive(Clone, Debug)]
pub(crate) struct Target {
    /// Its name, as [`super::WorldSpec::name`], and its dimension key.
    pub(crate) name: String,
    pub(crate) key: String,
    /// The default world's folder.
    pub(crate) level_dir: PathBuf,
}

impl Target {
    /// The folder the copy gets.
    pub(crate) fn folder(&self) -> PathBuf {
        soulshale_storage::dimension_dir(&self.level_dir, &self.key)
    }

    /// Refuses a name that belongs to a world or a folder in the server folder `server_dir`,
    /// where a move to it would be refused too.
    pub(crate) fn check_free(&self, server_dir: &Path) -> Result<()> {
        super::moving::check_free(server_dir, &self.level_dir, (&self.name, &self.key), false)
    }
}

/// What a copy needs of its world besides its files, taken at the point in time of its save.
#[derive(Debug)]
pub(crate) struct Source {
    /// The folder of its chunks and saved data.
    pub(crate) dir: PathBuf,
    /// The folder with its format marker, and an extra world's `level.dat`.
    pub(crate) root: PathBuf,
    pub(crate) extra: bool,
    /// Its dimension type.
    pub(crate) kind: String,
    pub(crate) seed: i64,
    pub(crate) generate_structures: bool,
    /// The generator of its dimension as `world_gen_settings.dat` has it.
    pub(crate) generator_json: Option<serde_json::Value>,
    pub(crate) generator: GeneratorRecord,
    /// `None`: the copy searches one when it is loaded.
    pub(crate) spawn: Option<Spawn>,
    /// [`super::level_overrides_defaults`].
    pub(crate) overrides: Compound,
}

impl Source {
    /// Writes the copy's small files into `to`.
    pub(crate) fn write_data(
        self,
        target: &Target,
        to: &Path,
        stop: &AtomicBool,
    ) -> std::result::Result<(), StartError> {
        let error = |e: std::io::Error| StartError::Io(e.to_string());
        world_copy::data(&self.dir, to, stop).map_err(error)?;
        soulshale_storage::format::copy_marker(&self.root, to).map_err(error)?;
        let environment = Environment::of_kind(&self.kind);
        crate::world_setup::WorldGen::create_single(
            to,
            // As in [`crate::server::Server::create_world_files`].
            (environment.map_or(&target.key, |e| e.kind()), &self.kind),
            self.generator_json.as_ref(),
            self.seed,
            // The chest is among its blocks: a spawn it searches gets no second one.
            (self.generate_structures, false),
        )?;
        let saved = if self.extra {
            LevelData::read(&self.root).map_err(error)?
        } else {
            None
        };
        let mut level = saved.unwrap_or_else(|| LevelData::new(&target.name));
        level.level_name.clone_from(&target.name);
        level.spawn = self.spawn.map(|spawn| Spawn {
            dimension: target.key.clone(),
            ..spawn
        });
        level.initialized = level.spawn.is_some();
        level.set_generator(&target.key, &self.generator);
        if let Some(spawn) = &level.spawn {
            super::write_level_overrides(to, &self.overrides, spawn).map_err(error)?;
        }
        world_uid::assign_new(to).map_err(error)?;
        level.set_uuid_in_file(true);
        level.write(to).map_err(error)
    }
}
