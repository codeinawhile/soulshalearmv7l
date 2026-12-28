//! The server's data packs (`MinecraftServer.packRepository`): which packs are selected at
//! start (`configurePackRepository`), the repository and what a reload needs to load and swap
//! them in. The reload itself (`reloadResources`) is the server's.

use soulshale_plugin_host::lockcheck::{CheckedMutex, CheckedMutexGuard};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, mpsc};

use soulshale_datapack::repository::{self, DataPackConfig, Pack, PackRepository};
use soulshale_datapack::{LoadedPacks, OpenedPack};
use soulshale_storage::level_dat::LevelData;

use crate::systems::RegistryTags as TagMap;
use soulshale_server_state::parts::WorldState;

fn lock<T>(m: &CheckedMutex<T>) -> CheckedMutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The pack repository and what reloads need.
#[derive(Debug)]
pub struct DataPacks {
    repository: CheckedMutex<PackRepository>,
    /// `WorldData.enabledFeatures`: fixed when the server starts.
    pub features: Vec<String>,
    /// Where zip packs are extracted.
    cache: PathBuf,
    /// What was loaded at start; reloads keep its registries. `None` without the Vanilla pack.
    loaded: Option<Arc<LoadedPacks>>,
    /// Held while a reload or a rebuild of the plugin recipes loads.
    reloading: CheckedMutex<()>,
    /// Disconnected when the last reload that was started has ended ([`DataPacks::spawn`]).
    last_reload: CheckedMutex<Option<mpsc::Receiver<()>>>,
    reloads: CheckedMutex<Reloads>,
    /// Counts the reloads applied: the loaded packs changed (session recordings start anew).
    applied: AtomicU64,
    /// Reloads load on the calling thread (the parity harness, whose ticks must not depend on
    /// how fast a worker loads); they are still applied at the next global pre-phase.
    synchronous: bool,
    /// The recipes plugins added (`soulshale.recipes`), loaded with the packs' recipes.
    pub plugin_recipes: crate::plugin_recipes::PluginRecipes,
}

/// A selection of packs and `level.dat`'s `DataPacks` for it.
#[derive(Clone, Debug)]
struct Selection {
    ids: Vec<String>,
    config: DataPackConfig,
}

/// How far the reloads are.
#[derive(Debug)]
struct Reloads {
    /// The number of the last reload that was started, so a failed one restores the selection
    /// only if no other followed.
    generation: u64,
    /// The selection that was loaded last, at the start or by a reload: what a failed reload
    /// falls back to.
    loaded: Selection,
    /// The pack folders in use, then those of each reload that is loaded but not applied yet.
    roots: VecDeque<Vec<PathBuf>>,
}

/// A started reload ([`DataPacks::begin`]).
#[derive(Clone, Debug)]
pub struct Reload {
    generation: u64,
    selection: Selection,
}

/// The packs selected at start.
#[derive(Debug)]
pub struct Selected {
    pub packs: DataPacks,
    /// `level.dat`'s new `DataPacks`.
    pub config: DataPackConfig,
    /// The selected packs, opened, in load order.
    pub opened: Vec<OpenedPack>,
}

/// Selects the packs at start (`Main.loadOrCreateConfig` and
/// `MinecraftServer.configurePackRepository`): `level.dat`'s `DataPacks` and
/// `enabled_features`, or `initial-enabled-packs`/`initial-disabled-packs` for a new world.
/// `plugin_packs` are the plugin packages that are data packs too
/// ([`soulshale_plugin_host::PluginHost::data_packs`]), `deferred` the world packs they leave
/// for the first reload ([`soulshale_plugin_host::PluginHost::deferred_packs`]). `safe_mode` (`--safeMode`) selects
/// the Vanilla pack only.
pub fn select(
    vanilla: Option<PathBuf>,
    level_dir: &Path,
    cache: &Path,
    initial: (&str, &str),
    (plugin_packs, deferred): (Vec<(String, PathBuf)>, Vec<String>),
    safe_mode: bool,
) -> Selected {
    let defaults = || -> Vec<String> {
        repository::DEFAULT_FEATURES
            .iter()
            .map(|f| (*f).to_owned())
            .collect()
    };
    let (config, features, init) = if let Some(level) = LevelData::read(level_dir).ok().flatten() {
        let config = level
            .data_packs()
            .map_or_else(DataPackConfig::vanilla, |(enabled, disabled)| {
                DataPackConfig { enabled, disabled }
            });
        let features = level.enabled_features().map_or_else(defaults, |f| {
            f.into_iter()
                .filter(|f| repository::FEATURE_FLAGS.contains(&f.as_str()))
                .collect()
        });
        (config, features, false)
    } else {
        // `Splitter.on(',').trimResults()`.
        let split = |s: &str| s.split(',').map(|p| p.trim().to_owned()).collect();
        let config = DataPackConfig {
            enabled: split(initial.0),
            disabled: split(initial.1),
        };
        (config, defaults(), true)
    };
    let mut repo = PackRepository::new(vanilla, level_dir.join("datapacks"));
    repo.set_plugin_packs(plugin_packs);
    repo.defer(deferred);
    let (config, features) = if safe_mode {
        log::warn!("Safe mode active, only vanilla datapack will be loaded");
        repository::configure_safe_mode(&mut repo, &features, init)
    } else {
        repository::configure(&mut repo, &config, &features, init)
    };
    let cache = cache.join("datapacks");
    let opened = open(&repo.packs(repo.selected()), &cache);
    let reloads = Reloads {
        generation: 0,
        loaded: Selection {
            ids: repo.selected().to_vec(),
            config: config.clone(),
        },
        roots: VecDeque::from([layers(&opened)]),
    };
    Selected {
        packs: DataPacks {
            repository: CheckedMutex::new("packs.repository", repo),
            features,
            cache,
            loaded: None,
            reloading: CheckedMutex::new("packs.reloading", ()),
            last_reload: CheckedMutex::new("packs.last_reload", None),
            reloads: CheckedMutex::new("packs.reloads", reloads),
            applied: AtomicU64::new(0),
            synchronous: false,
            plugin_recipes: crate::plugin_recipes::PluginRecipes::default(),
        },
        config,
        opened,
    }
}

/// Opens `packs`; a pack that cannot be opened is left out (logged).
fn open(packs: &[Pack], cache: &Path) -> Vec<OpenedPack> {
    packs
        .iter()
        .filter_map(|pack| match pack.open(cache) {
            Ok(opened) => Some(opened),
            Err(e) => {
                log::error!("Failed to open data pack {}: {e}", pack.id);
                None
            }
        })
        .collect()
}

/// The folders of `opened`, in load order.
pub fn layers(opened: &[OpenedPack]) -> Vec<PathBuf> {
    opened.iter().flat_map(|p| p.layers.clone()).collect()
}

/// The tags of all registries of `packs` (`GameSystems::set_tags`), shared with `packs`.
pub fn registry_tags(packs: &LoadedPacks) -> Arc<TagMap> {
    packs.all_tags()
}

impl DataPacks {
    /// The packs as loaded at start; `synchronous` reloads load on the calling thread.
    #[must_use]
    pub fn with_loaded(self, loaded: Option<Arc<LoadedPacks>>, synchronous: bool) -> DataPacks {
        self.remove_outdated(&[]);
        DataPacks {
            loaded,
            synchronous,
            ..self
        }
    }

    /// Held while a reload or a rebuild of the plugin recipes loads, so they are applied in
    /// the order they loaded in.
    pub fn serial(&self) -> CheckedMutexGuard<'_, ()> {
        lock(&self.reloading)
    }

    /// Whether reloads load on the calling thread (tests).
    pub fn is_synchronous(&self) -> bool {
        self.synchronous
    }

    /// The folders of the packs that were loaded last, in load order.
    pub fn roots(&self) -> Vec<PathBuf> {
        lock(&self.reloads)
            .roots
            .back()
            .cloned()
            .unwrap_or_default()
    }

    /// How many reloads were applied since the start.
    pub fn applied(&self) -> u64 {
        self.applied.load(Ordering::Acquire)
    }

    /// The selected packs in load order: id and, for a pack of the world's `datapacks`
    /// folder, its folder or zip file.
    pub fn selected_sources(&self) -> Vec<(String, Option<PathBuf>)> {
        let repo = self.repository();
        repo.selected_packs()
            .into_iter()
            .map(|p| {
                let file = (p.source == repository::PackSource::World).then(|| p.path().to_owned());
                (p.id.clone(), file)
            })
            .collect()
    }

    /// The packs as loaded at start (`None` without the Vanilla pack).
    pub fn loaded(&self) -> Option<&Arc<LoadedPacks>> {
        self.loaded.as_ref()
    }

    /// The repository, locked for one command.
    pub fn repository(&self) -> CheckedMutexGuard<'_, PackRepository> {
        lock(&self.repository)
    }

    /// Starts a reload: sets the selection and `level.dat`'s `DataPacks`.
    pub fn begin(&self, world: &WorldState, ids: &[String]) -> Reload {
        let mut reloads = lock(&self.reloads);
        reloads.generation = reloads.generation.wrapping_add(1);
        let selection = {
            let mut repo = self.repository();
            repo.set_selected(ids);
            Selection {
                ids: repo.selected().to_vec(),
                config: repo.config(true),
            }
        };
        world.level.set_data_configuration(&selection.config, None);
        Reload {
            generation: reloads.generation,
            selection,
        }
    }

    /// `reload` loaded the pack folders `roots` and is about to be applied: later reloads that
    /// fail fall back to it. Called in the order the reloads are applied in.
    pub fn loaded_by(&self, reload: Reload, roots: Vec<PathBuf>) {
        let mut reloads = lock(&self.reloads);
        reloads.loaded = reload.selection;
        reloads.roots.push_back(roots);
    }

    /// `reload` failed: sets the selection and `level.dat`'s `DataPacks` to those loaded last,
    /// unless another reload followed.
    pub fn failed(&self, world: &WorldState, reload: &Reload) {
        let reloads = lock(&self.reloads);
        if reloads.generation != reload.generation {
            return;
        }
        self.repository().set_selected(&reloads.loaded.ids);
        world
            .level
            .set_data_configuration(&reloads.loaded.config, None);
    }

    /// Removes the older extractions of the zip packs in use and of those with a folder in
    /// `opened`; what is in use or about to be applied stays. Only while nothing loads
    /// ([`DataPacks::serial`]).
    pub fn remove_outdated(&self, opened: &[PathBuf]) {
        let keep: Vec<PathBuf> = lock(&self.reloads)
            .roots
            .iter()
            .flatten()
            .cloned()
            .collect();
        repository::remove_outdated(&self.cache, opened, &keep);
    }

    /// Runs `work` of a reload on a thread of its own once the reload started before it has
    /// ended: they load and are applied in the order they were started in.
    ///
    /// # Errors
    /// When the thread cannot be started.
    pub fn spawn(&self, work: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
        let (running, ended) = mpsc::channel();
        let previous = lock(&self.last_reload).replace(ended);
        soulshale_platform::thread::named("Reload".to_owned()).spawn(move || {
            // Dropped at the end, also by a panic.
            let _running: mpsc::Sender<()> = running;
            if let Some(previous) = previous {
                let _ = previous.recv();
            }
            work();
        })?;
        Ok(())
    }

    /// Opens `packs` with this repository's zip cache.
    pub fn open(&self, packs: &[Pack]) -> Vec<OpenedPack> {
        open(packs, &self.cache)
    }

    /// Counts a reload as applied: its pack folders are the ones in use.
    pub fn mark_applied(&self) {
        lock(&self.reloads).roots.pop_front();
        self.applied.fetch_add(1, Ordering::AcqRel);
    }
}
