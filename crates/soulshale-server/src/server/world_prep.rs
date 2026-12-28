//! What a new extra world does before it ticks: its spawn, then the chunks of its saved tickets.

use std::collections::VecDeque;
use std::sync::PoisonError;
use std::time::Duration;

use super::{Server, ServerWorld, StartError, WorldId, prepare_levels};
use crate::global::Global;

/// What a built extra world still does before it ticks: a new world searches its spawn
/// (`MinecraftServer.setInitialSpawn`) and writes it to `level.dat` (and Paper's
/// `level_overrides.dat` in a dimension folder), then the chunks of the
/// saved tickets load (`prepareLevels`).
pub(super) struct WorldPrep {
    pub(super) folder: crate::worlds::WorldFolder,
    /// The spawn its `level.dat` holds; a plugin may have set another since.
    pub(super) saved_spawn: Option<soulshale_game::hooks::Place>,
    pub(super) spawn: Option<NewSpawn>,
}

/// The spawn search of a new extra world.
pub(super) struct NewSpawn {
    /// The flat layers' height (`getSpawnHeight`).
    pub(super) flat_height: Option<i32>,
    /// Whether a plugin generates it (the search starts at chunk 0, 0).
    pub(super) plugin_generator: bool,
    /// Whether its dimension type has a ceiling (`hasCeiling`, a Nether's).
    pub(super) has_ceiling: bool,
    /// The dimension key the spawn is stored for.
    pub(super) key: String,
    /// Its `level.dat`, written with the spawn into `folder`.
    pub(super) level_data: soulshale_storage::level_dat::LevelData,
    /// The spawn its creator gave (position, yaw and pitch): taken instead of the search, which
    /// generates chunks (Bukkit's `getFixedSpawnLocation`, #700).
    pub(super) fixed: Option<([f64; 3], [f32; 2])>,
    /// A world in a dimension folder: its spawn also goes into Paper's `level_overrides.dat`,
    /// with these entries where the file has none.
    pub(super) paper_defaults: Option<soulshale_nbt::Compound>,
}

/// Worlds created in a row whose spawn search chunks stay loaded for the usual unload delay;
/// those of further ones go at once ([`Preparations::crowded`]).
const KEPT_SEARCHES: usize = 4;
/// Ticks a spawn search counts as recent: longer than the unload delay.
const RECENT_TICKS: u64 = 200;
/// How long the opening thread lets a crowded world unload its search chunks.
const RELEASE_LIMIT: Duration = Duration::from_secs(5);

/// The preparations of new worlds: few run at a time, as on Paper, where the server's thread
/// makes one world after another. Each waits for chunk jobs on a thread of its own, and hundreds
/// of waiting threads would take the cores from the workers that run those jobs.
#[derive(Default)]
pub(super) struct Preparations {
    running: usize,
    waiting: VecDeque<Preparation>,
    /// The ticks of the last spawn searches.
    searches: VecDeque<u64>,
    /// A crowded world the calling thread opened at once: it releases its search chunks next
    /// ([`super::lent::LentWorlds::release_search`]).
    pub(super) release: Option<WorldId>,
}

/// A world's preparation that waits for its turn.
pub(super) struct Preparation {
    /// Its dimension key.
    pub(super) key: String,
    /// Prepares the world and has the server attach it.
    pub(super) run: Box<dyn FnOnce() + Send>,
}

impl std::fmt::Debug for Preparations {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Preparations")
            .field("running", &self.running)
            .field("waiting", &self.waiting.len())
            .finish_non_exhaustive()
    }
}

impl Preparations {
    /// How many run and how many wait.
    #[cfg(test)]
    pub(super) fn counts(&self) -> (usize, usize) {
        (self.running, self.waiting.len())
    }

    /// Counts the spawn search of a world opened in `tick`; whether so many worlds were created
    /// lately that its chunks go as soon as the search ended.
    pub(super) fn crowded(&mut self, tick: u64) -> bool {
        self.searches.retain(|&at| at + RECENT_TICKS > tick);
        if self.searches.len() >= KEPT_SEARCHES {
            // The oldest counts no longer than the newest that fits.
            self.searches.pop_front();
            self.searches.push_back(tick);
            return true;
        }
        self.searches.push_back(tick);
        false
    }
}

impl Server {
    /// Prepares a world on a thread of its own once fewer than the worlds that may prepare at
    /// the same time do.
    pub(super) fn prepare_later(&mut self, preparation: Preparation) {
        self.preparations.waiting.push_back(preparation);
        self.start_preparations();
    }

    /// A preparation ended: the next one starts.
    pub(super) fn preparation_ended(&mut self) {
        self.preparations.running = self.preparations.running.saturating_sub(1);
        self.start_preparations();
    }

    fn start_preparations(&mut self) {
        let most = self.compute.scheduler().workers().clamp(2, 4);
        while self.preparations.running < most
            && let Some(Preparation { key, run }) = self.preparations.waiting.pop_front()
        {
            let name = format!(
                "Prepare world {}",
                key.strip_prefix("minecraft:").unwrap_or(&key)
            );
            match soulshale_platform::thread::named(name).spawn(run) {
                Ok(_) => self.preparations.running += 1,
                Err(e) => {
                    self.forget_preparation(&key);
                    self.load_failed(&key, &format!("cannot start its thread: {e}"));
                }
            }
        }
    }

    /// Drops what the world `key` had while it was prepared.
    pub(super) fn forget_preparation(&mut self, key: &str) {
        self.preparing.remove(key);
        self.converting.remove(key);
        self.factory
            .extra_gens
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(key);
    }
}

impl ServerWorld {
    /// Unloads (and saves) the chunks of this world's spawn search now, as its next ticks would:
    /// worlds opened one after another without a tick between them would all keep theirs.
    pub(super) fn release_search(&mut self) {
        let end = soulshale_platform::time::now() + RELEASE_LIMIT;
        let frame = std::sync::Arc::clone(self.frame());
        self.chunks_mut().unload_early();
        while !self.level().chunks.is_idle() && soulshale_platform::time::now() < end {
            let before = self.level().chunks.loaded();
            self.level_mut().chunks.purge_stale_tickets();
            crate::plugins::tick_chunk_runtime(self, &*frame);
            self.level_mut().post_process();
            if self.level().chunks.loaded() == before {
                soulshale_platform::thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

impl WorldPrep {
    /// Whether preparing `world` loads chunks.
    pub(super) fn has_work(&self, world: &ServerWorld) -> bool {
        self.searches() || world.has_saved_tickets()
    }

    /// Whether the world searches its spawn, which generates chunks.
    pub(super) fn searches(&self) -> bool {
        self.spawn.as_ref().is_some_and(|s| s.fixed.is_none())
    }

    /// Runs on the opening thread, which owns the world meanwhile: nobody else can lend it
    /// yet, so the calls of its generator threads on it are declined while the spawn search and
    /// the saved tickets wait for their chunks, instead of waiting for an owner that never comes
    /// ([`soulshale_handover::Refused::Generator`]).
    pub(super) fn run(self, global: &Global, world: &mut ServerWorld) -> Result<(), StartError> {
        let _owned = crate::plugins::own_worlds(global, std::iter::once(&*world));
        let mut saved = self.saved_spawn;
        if let Some(new) = self.spawn {
            let (pos, [yaw, pitch]) = if let Some(([x, y, z], turn)) = new.fixed {
                (soulshale_base::BlockPos::containing(x, y, z), turn)
            } else {
                let pos = world.search_dimension_spawn(
                    new.has_ceiling,
                    new.flat_height,
                    new.plugin_generator,
                );
                world.place_bonus_chest(global, pos);
                (pos, [0.0; 2])
            };
            world.players.level.spawn = (
                soulshale_base::Vec3::new(
                    f64::from(pos.x) + 0.5,
                    f64::from(pos.y),
                    f64::from(pos.z) + 0.5,
                ),
                yaw,
            );
            let mut data = new.level_data;
            let spawn = soulshale_storage::level_dat::Spawn {
                dimension: new.key,
                pos: [pos.x, pos.y, pos.z],
                yaw,
                pitch: pitch.clamp(-90.0, 90.0),
            };
            world
                .level()
                .own_spawn
                .set(Some(soulshale_server_state::level::spawn_place(&spawn)));
            let folder = &self.folder.path;
            self.folder
                .write(|| {
                    if let Some(defaults) = &new.paper_defaults {
                        crate::worlds::write_level_overrides(folder, defaults, &spawn)?;
                    }
                    data.spawn = Some(spawn);
                    data.initialized = true;
                    data.add_brand("soulshale", true);
                    data.write(folder)
                })
                .map_err(|e| StartError::io(folder, &e))?;
            saved = world.level().own_spawn.get();
        }
        self.folder
            .settle(&world.data.writes, global.world.level.writer(), true);
        world.extra_spawn = saved.map(|submitted| {
            Box::new(crate::worlds::ExtraSpawn {
                folder: self.folder,
                submitted,
            })
        });
        prepare_levels(std::slice::from_mut(world));
        Ok(())
    }
}
