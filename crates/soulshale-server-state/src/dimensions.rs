//! The dimensions of a server: Vanilla's three and those of the data packs and the world's
//! `world_gen_settings.dat` (`WorldDimensions.bake`), in tick order, then the extra worlds
//! (`[extra-worlds]`, plugins), which come and go while the server runs. A world's slot here is
//! its [`WorldId`]; an unloaded extra world keeps its slot, and loading it again reuses it, until
//! another world needs the slot: only the worlds loaded at the same time are limited
//! ([`MAX_WORLDS`]). The generation of a slot tells its worlds and their loads apart.

#![allow(
    clippy::cast_possible_truncation,
    reason = "Vanilla's numeric casts: `as` truncates, saturates and rounds like Java's primitive conversions"
)]

use soulshale_data::names;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak};

use serde_json::Value;
use soulshale_base::hash::{FxHashMap, FxHashSet};
use soulshale_data::registry::{HolderSetRef, qualify};
use soulshale_datapack::LoadedPacks;
use soulshale_game::level::WorldValues;
use soulshale_platform::time::{Duration, Instant, now};
use soulshale_storage::level_dat::GeneratorRecord;

use crate::WorldId;
use crate::level::{DimensionFacts, DimensionTimelines};
use crate::tick_left::WorldClock;

mod held;

pub use held::{Copying, Deleting, Reserved};

/// The slots of the registry: so many worlds can be loaded at the same time.
pub const MAX_WORLDS: usize = 1024;

/// How long the slot of an unloaded world rests before another world gets it: a thread that
/// just checked a handle of the old world has long used it by then.
const REST: Duration = Duration::from_secs(10);

/// Dimensions in the first segment of [`Dimensions`]' list; each further one has twice as many.
const FIRST_SEGMENT: usize = 32;
/// Segments of the list: enough for every `u32`.
const SEGMENTS: usize = 27;

/// One dimension: its key (`minecraft:the_nether`), the key of its dimension type and what the
/// server needs of that type. It stays in memory once it was registered (a few hundred bytes),
/// so its key can be lent out; a world that loads again with the same settings uses it again.
#[derive(Debug)]
struct Dimension {
    id: String,
    kind: String,
    facts: DimensionFacts,
    /// `DimensionType.defaultClock`: the index of its world clock.
    default_clock: Option<usize>,
    /// The seed of its world (an extra world's is known once its folder is read).
    seed: AtomicI64,
    /// The folder of an extra world (relative to the server folder); `None` for the
    /// dimensions of the default world.
    folder: Option<String>,
    /// The folder of its chunks (`region/`, `entities/`, `poi/`, `data/`), once it was built.
    dir: arc_swap::ArcSwapOption<PathBuf>,
    /// The folder that holds all files of an extra world, once it was built.
    root: arc_swap::ArcSwapOption<PathBuf>,
    /// The generator it runs with, once it was built.
    generator: arc_swap::ArcSwapOption<GeneratorRecord>,
    /// The UUID plugins know its world by, 0 before it was first built.
    uid: Mutex<u128>,
    /// Whether its built-in generator is the flat one, once it was built.
    flat: AtomicBool,
    loaded: AtomicBool,
    /// Whether it is about to unload ([`Dimensions::begin_closing`]): 0 no, else a [`Closing`].
    closing: AtomicU8,
    /// Its view and simulation distance (`World.getViewDistance`): the configured ones or
    /// the last a plugin set, 0 before the world was first loaded.
    view_distance: AtomicU8,
    simulation_distance: AtomicU8,
    /// Where its players are, for range checks of plugin broadcasts ([`Dimensions::players`]).
    players: PlayersAt,
    /// The spawn its level data gives while it is built ([`Dimensions::building_spawn`]).
    building_spawn: arc_swap::ArcSwapOption<soulshale_game::hooks::Place>,
    /// Its own game rules, weather, clocks and difficulty once it was loaded, when each world
    /// has its own.
    own_values: OnceLock<Arc<WorldValues>>,
    /// How far its tick is ([`Dimensions::tick_left`]).
    tick_left: WorldClock,
    /// When its last save that is on the disk as a whole took it ([`Dimensions::last_save`]).
    last_save: AtomicI64,
}

/// Players of a world (UUIDs) and where their feet are.
pub type PlayerPositions = Arc<[(u128, soulshale_base::Vec3)]>;

/// The players of a world and where their feet are, as the world published them last: kept
/// only once a plugin broadcast asked for them, so a server without such plugins pays nothing.
#[derive(Debug, Default)]
struct PlayersAt {
    wanted: AtomicBool,
    at: Mutex<Option<PlayerPositions>>,
}

/// A place for a world, whose index is its [`WorldId`].
#[derive(Debug, Default)]
struct Slot {
    /// Its dimension: one more than its number in the list, 0 for none.
    dimension: AtomicU32,
    /// Grows with every unload and every change of the dimension (plugins' world handles).
    generation: AtomicU32,
    /// Grows with every change of the dimension.
    tenant: AtomicU32,
}

/// What registering, unloading and deleting worlds change together.
#[derive(Debug, Default)]
struct Changes {
    /// Registered dimensions.
    dimensions: u32,
    /// The last dimension of each key, by its number.
    known: FxHashMap<String, u32>,
    /// How many [`Reserved`]s each key has.
    reserved: FxHashMap<String, u32>,
    /// The reserved keys of worlds only one caller may create ([`Dimensions::reserve_new`]).
    new: FxHashSet<String>,
    /// The keys whose files are being deleted ([`Deleting`]).
    deleting: FxHashSet<String>,
    /// The keys worlds are being copied to ([`Copying`]).
    copies: FxHashSet<String>,
    /// Since when the slots without a loaded world rest.
    since: FxHashMap<usize, Instant>,
    /// The keys of the worlds of `[extra-worlds]`.
    configured: FxHashSet<String>,
}

#[derive(Debug)]
struct Registry {
    /// Every dimension registered so far, by number: only added to.
    list: [OnceLock<Box<[OnceLock<Dimension>]>>; SEGMENTS],
    slots: Box<[Slot]>,
    /// Slots used so far.
    len: AtomicUsize,
    changes: Mutex<Changes>,
    folders: Mutex<Folders>,
    /// Told when [`Folders::moving`] reaches 0.
    settled: Condvar,
}

/// Who reads all worlds' folders and who takes some away.
#[derive(Debug, Default)]
struct Folders {
    /// Alive while they are copied ([`Dimensions::copying`]).
    copying: Weak<()>,
    /// How many are being taken away or moved ([`Dimensions::unless_copying`]).
    moving: usize,
}

/// Ends one of [`Folders::moving`].
struct Moving<'a>(&'a Registry);

impl Drop for Moving<'_> {
    fn drop(&mut self) {
        let mut folders = self.0.folders();
        folders.moving -= 1;
        if folders.moving == 0 {
            self.0.settled.notify_all();
        }
    }
}

/// Whether the world `inner` is `key` or lies in its folder (`iris:a/b` in `iris:a`).
fn within(inner: &str, key: &str) -> bool {
    inner
        .strip_prefix(key)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Where the dimension number `number` is in the list: its segment and place there.
fn place(number: u32) -> (usize, usize) {
    let n = number as usize + FIRST_SEGMENT;
    let segment = (n.ilog2() - FIRST_SEGMENT.ilog2()) as usize;
    (segment, n - (FIRST_SEGMENT << segment))
}

impl Registry {
    fn dimension(&self, number: u32) -> Option<&Dimension> {
        let (segment, at) = place(number);
        self.list.get(segment)?.get()?.get(at)?.get()
    }

    fn slot(&self, index: usize) -> Option<&Dimension> {
        let number = self.slots.get(index)?.dimension.load(Ordering::Acquire);
        self.dimension(number.checked_sub(1)?)
    }

    fn changes(&self) -> MutexGuard<'_, Changes> {
        self.changes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn folders(&self) -> MutexGuard<'_, Folders> {
        self.folders.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Puts dimension `number` (`None`: no world) into the slot `index`: handles of the world
    /// before are refused from here on.
    fn put(&self, index: usize, number: Option<u32>) {
        let Some(slot) = self.slots.get(index) else {
            return;
        };
        slot.generation.fetch_add(1, Ordering::AcqRel);
        slot.tenant.fetch_add(1, Ordering::AcqRel);
        slot.dimension
            .store(number.map_or(0, |n| n + 1), Ordering::Release);
    }
}

/// The dimensions of a server in tick order: the overworld, the nether and the end, then the
/// others, then the extra worlds. Cheap to clone; clones share the registry.
#[derive(Clone, Debug)]
pub struct Dimensions(Arc<Registry>);

/// How a world that was asked to unload goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Closing {
    /// What no save took is dropped.
    Discard = 1,
    /// Its changes are written first.
    Save = 2,
}

impl Closing {
    fn of(state: u8) -> Option<Closing> {
        match state {
            1 => Some(Closing::Discard),
            2 => Some(Closing::Save),
            _ => None,
        }
    }

    /// Whether its changes are written first.
    pub fn saves(self) -> bool {
        self == Closing::Save
    }
}

/// The environment of an extra world: which of Vanilla's dimension types it has (Bukkit's
/// `World.Environment`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Environment {
    /// `minecraft:overworld`.
    Normal,
    /// `minecraft:the_nether`.
    Nether,
    /// `minecraft:the_end`.
    TheEnd,
}

impl Environment {
    /// The dimension type key.
    pub fn kind(self) -> &'static str {
        match self {
            Environment::Normal => names::worldgen::noise_settings::OVERWORLD,
            Environment::Nether => names::dimension::THE_NETHER,
            Environment::TheEnd => names::dimension::THE_END,
        }
    }

    /// The environment of a dimension type key; `None` for other types.
    pub fn of_kind(kind: &str) -> Option<Environment> {
        match kind {
            names::worldgen::noise_settings::OVERWORLD => Some(Environment::Normal),
            names::dimension::THE_NETHER => Some(Environment::Nether),
            names::dimension::THE_END => Some(Environment::TheEnd),
            _ => None,
        }
    }

    /// From its name: `normal`, `nether` or `the_end` (Bukkit's names, any case).
    pub fn parse(name: &str) -> Option<Environment> {
        match name.trim().to_ascii_lowercase().as_str() {
            "normal" | "overworld" => Some(Environment::Normal),
            "nether" | "the_nether" => Some(Environment::Nether),
            "the_end" | "end" => Some(Environment::TheEnd),
            _ => None,
        }
    }

    /// Its name as [`Environment::parse`] reads it.
    pub fn name(self) -> &'static str {
        match self {
            Environment::Normal => "normal",
            Environment::Nether => "nether",
            Environment::TheEnd => "the_end",
        }
    }
}

impl Dimensions {
    /// The dimensions `(key, dimension type, seed)` in tick order, with the facts of their
    /// types from `packs` (Vanilla's overworld values without packs).
    pub fn new(dimensions: Vec<(String, String, i64)>, packs: Option<&LoadedPacks>) -> Self {
        let this = Dimensions(Arc::new(Registry {
            list: std::array::from_fn(|_| OnceLock::new()),
            slots: (0..MAX_WORLDS).map(|_| Slot::default()).collect(),
            len: AtomicUsize::new(0),
            changes: Mutex::default(),
            folders: Mutex::default(),
            settled: Condvar::new(),
        }));
        for (id, kind, seed) in dimensions {
            let _ = this
                .reserve(&id)
                .and_then(|reserved| this.open(&reserved, &kind, None, packs, seed));
        }
        this
    }

    /// Vanilla's three dimensions with their own dimension types.
    pub fn vanilla() -> Self {
        Self::new(
            crate::VANILLA_DIMENSIONS
                .iter()
                .map(|d| ((*d).to_owned(), (*d).to_owned(), 0))
                .collect(),
            None,
        )
    }

    fn slot(&self, index: usize) -> Option<&Dimension> {
        self.0.slot(index)
    }

    fn get(&self, world: WorldId) -> Option<&Dimension> {
        self.slot(world.index())
    }

    /// The slot of the dimension with this key.
    fn index_of(&self, key: &str) -> Option<usize> {
        (0..self.len()).find(|&i| self.slot(i).is_some_and(|d| d.id == key))
    }

    /// Takes the slot of a reserved dimension that is about to load (the default world's,
    /// `folder` `None`, count as loaded at once): the one its key has already, else an unused
    /// one, else that of the world unloaded longest ago. A world that has another dimension type
    /// or folder than the unloaded one of its key is another world. Fails while the key is
    /// loaded or opened as such another world, and when no slot is free.
    pub fn open(
        &self,
        reserved: &Reserved,
        kind: &str,
        folder: Option<&str>,
        packs: Option<&LoadedPacks>,
        seed: i64,
    ) -> Result<WorldId, String> {
        let id = reserved.key.as_str();
        let mut changes = self.0.changes();
        let same = |d: &Dimension| d.kind == kind && d.folder.as_deref() == folder;
        let mut known = None;
        if let Some(index) = self.index_of(id) {
            let existing = self.slot(index).ok_or("missing slot")?;
            if existing.loaded.load(Ordering::Acquire) || existing.folder.is_none() {
                return Err(format!("world {id} is already loaded"));
            }
            if same(existing) {
                known = Some(index);
            } else if changes.reserved.get(id).is_some_and(|&n| n > 1) {
                return Err(format!(
                    "world {id} is being opened as {} in {}",
                    existing.kind,
                    existing.folder.as_deref().unwrap_or("?")
                ));
            } else {
                // Its files changed since: another world for everybody who knows the old one.
                self.0.put(index, None);
                changes.since.insert(index, now());
            }
        }
        let index = if let Some(index) = known {
            index
        } else {
            let index = self.free_slot(&changes).ok_or_else(|| {
                format!("{MAX_WORLDS} worlds are loaded or were a moment ago, more is not possible")
            })?;
            let number = match changes.known.get(id).copied() {
                Some(n) if self.0.dimension(n).is_some_and(same) => n,
                _ => self.add(&mut changes, id, kind, folder, packs)?,
            };
            if index < self.len() {
                self.0.put(index, Some(number));
            } else {
                // Never used: its first handle has generation 0.
                let slot = self.0.slots.get(index).ok_or("missing slot")?;
                slot.dimension.store(number + 1, Ordering::Release);
                self.0.len.store(index + 1, Ordering::Release);
            }
            index
        };
        let world = WorldId(u16::try_from(index).map_err(|e| e.to_string())?);
        if let Some(d) = self.get(world) {
            d.seed.store(seed, Ordering::Relaxed);
        }
        Ok(world)
    }

    /// A slot for another world: an unused one, else the one that rests longest ([`REST`]).
    fn free_slot(&self, changes: &Changes) -> Option<usize> {
        let len = self.len();
        if len < MAX_WORLDS {
            return Some(len);
        }
        (0..len)
            .filter(|&i| {
                self.slot(i).is_none_or(|d| {
                    d.folder.is_some()
                        && !d.loaded.load(Ordering::Acquire)
                        && !changes.reserved.contains_key(&d.id)
                        && !changes.deleting.contains(&d.id)
                })
            })
            .filter_map(|i| Some((changes.since.get(&i)?, i)))
            .filter(|(since, _)| since.elapsed() >= REST)
            .min()
            .map(|(_, i)| i)
    }

    /// Adds a dimension to the list; its number.
    fn add(
        &self,
        changes: &mut Changes,
        id: &str,
        kind: &str,
        folder: Option<&str>,
        packs: Option<&LoadedPacks>,
    ) -> Result<u32, String> {
        let number = changes.dimensions;
        let (segment, at) = place(number);
        let list = self.0.list.get(segment).ok_or("too many worlds")?;
        let list = list.get_or_init(|| {
            (0..FIRST_SEGMENT << segment)
                .map(|_| OnceLock::new())
                .collect()
        });
        let (facts, default_clock) = type_facts(packs, kind);
        let _ = list.get(at).ok_or("too many worlds")?.set(Dimension {
            id: id.to_owned(),
            kind: kind.to_owned(),
            facts,
            default_clock,
            seed: AtomicI64::new(0),
            folder: folder.map(str::to_owned),
            dir: arc_swap::ArcSwapOption::empty(),
            root: arc_swap::ArcSwapOption::empty(),
            generator: arc_swap::ArcSwapOption::empty(),
            uid: Mutex::new(0),
            flat: AtomicBool::new(false),
            loaded: AtomicBool::new(folder.is_none()),
            closing: AtomicU8::new(0),
            view_distance: AtomicU8::new(0),
            simulation_distance: AtomicU8::new(0),
            players: PlayersAt::default(),
            building_spawn: arc_swap::ArcSwapOption::empty(),
            own_values: OnceLock::new(),
            tick_left: WorldClock::default(),
            last_save: AtomicI64::new(0),
        });
        changes.dimensions = number + 1;
        changes.known.insert(id.to_owned(), number);
        Ok(number)
    }

    /// Whether a running world is being copied ([`Dimensions::begin_copy`]).
    pub fn copies_worlds(&self) -> bool {
        !self.0.changes().copies.is_empty()
    }

    /// Records the keys of the worlds the server's configuration names (`[extra-worlds]`).
    pub fn set_configured(&self, keys: impl IntoIterator<Item = String>) {
        self.0.changes().configured = keys.into_iter().collect();
    }

    /// Whether the server's configuration names the world with this key: it loads at each start.
    pub fn is_configured(&self, key: &str) -> bool {
        self.0.changes().configured.contains(key)
    }

    /// Tells that the worlds' folders are copied until the returned value drops: none is taken
    /// away meanwhile ([`Dimensions::unless_copying`]). Waits for those that are.
    pub fn copying(&self) -> Arc<()> {
        let mut folders = self.0.folders();
        while folders.moving > 0 {
            let settled = self.0.settled.wait(folders);
            folders = settled.unwrap_or_else(PoisonError::into_inner);
        }
        let copy = folders.copying.upgrade().unwrap_or_default();
        folders.copying = Arc::downgrade(&copy);
        copy
    }

    /// Runs `f`, which takes a world's folder away; `None` while the folders are copied. A copy
    /// that starts meanwhile waits for it, other worlds' folders do not.
    pub fn unless_copying<R>(&self, f: impl FnOnce() -> R) -> Option<R> {
        let mut folders = self.0.folders();
        if folders.copying.strong_count() > 0 {
            return None;
        }
        folders.moving += 1;
        drop(folders);
        let _moving = Moving(&self.0);
        Some(f())
    }

    /// Whether the worlds' folders are copied now.
    pub fn is_copying(&self) -> bool {
        self.0.folders().copying.strong_count() > 0
    }

    /// Whether the world is loaded or about to be ([`Dimensions::reserve`]).
    pub fn is_open(&self, world: WorldId) -> bool {
        self.get(world).is_some_and(|d| {
            d.loaded.load(Ordering::Acquire) || self.0.changes().reserved.contains_key(&d.id)
        })
    }

    /// The keys of the worlds that are being opened or created.
    pub fn opening(&self) -> Vec<String> {
        let changes = self.0.changes();
        let loaded = |key: &str| self.worlds().any(|w| self.name(w) == Some(key));
        let keys = changes.reserved.keys().filter(|key| !loaded(key));
        keys.cloned().collect()
    }

    /// Tells the worlds a slot had one after the other apart: the same number as long as it is
    /// the same world, also when that is loaded again.
    pub fn tenant(&self, world: WorldId) -> Option<u32> {
        self.get(world)?;
        let slot = self.0.slots.get(world.index())?;
        Some(slot.tenant.load(Ordering::Acquire))
    }

    /// Marks an extra world loaded or unloaded.
    pub fn set_loaded(&self, world: WorldId, loaded: bool) {
        let mut changes = self.0.changes();
        if loaded && let Some(d) = self.get(world) {
            d.tick_left.loaded();
            d.last_save.store(0, Ordering::Release);
        }
        if let (Some(d), Some(slot)) = (self.get(world), self.0.slots.get(world.index()))
            && d.loaded.swap(loaded, Ordering::AcqRel)
            && !loaded
        {
            d.closing.store(0, Ordering::Release);
            slot.generation.fetch_add(1, Ordering::AcqRel);
            changes.since.insert(world.index(), now());
            *d.players.at.lock().unwrap_or_else(PoisonError::into_inner) = None;
        }
    }

    /// The world goes: it is not loaded any more, but its files are still written, so its handles
    /// stay valid and [`Dimensions::closing`] goes on until [`Dimensions::end_leaving`]. Its key is
    /// reserved meanwhile ([`Dimensions::reserve`]).
    pub fn begin_leaving(&self, world: WorldId) {
        let changes = self.0.changes();
        if let Some(d) = self.get(world) {
            d.loaded.store(false, Ordering::Release);
            *d.players.at.lock().unwrap_or_else(PoisonError::into_inner) = None;
        }
        drop(changes);
    }

    /// The world is `gone`, with all its files written, or stays loaded after all.
    pub fn end_leaving(&self, world: WorldId, gone: bool) {
        let mut changes = self.0.changes();
        let (Some(d), Some(slot)) = (self.get(world), self.0.slots.get(world.index())) else {
            return;
        };
        if gone {
            slot.generation.fetch_add(1, Ordering::AcqRel);
            changes.since.insert(world.index(), now());
        } else {
            d.loaded.store(true, Ordering::Release);
        }
        d.closing.store(0, Ordering::Release);
    }

    /// The world of a dimension key that is loaded or on its way out
    /// ([`Dimensions::begin_leaving`]).
    pub fn world_or_leaving(&self, dimension: &str) -> Option<WorldId> {
        self.all()
            .find(|&w| self.name(w) == Some(dimension))
            .filter(|&w| self.is_loaded(w) || self.closing(w).is_some())
    }

    /// Marks a loaded world that was asked to unload: whoever opens it from now on gets it opened
    /// again. `false` if it is not loaded or was asked before; the first request counts.
    /// Unloading it, or [`Dimensions::end_closing`] when it stays after all, ends that.
    pub fn begin_closing(&self, world: WorldId, how: Closing) -> bool {
        self.get(world).is_some_and(|d| {
            d.loaded.load(Ordering::Acquire)
                && d.closing
                    .compare_exchange(0, how as u8, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
        })
    }

    /// Ends [`Dimensions::begin_closing`]; how the world was to unload, `None` if it was not.
    pub fn end_closing(&self, world: WorldId) -> Option<Closing> {
        Closing::of(self.get(world)?.closing.swap(0, Ordering::AcqRel))
    }

    /// Whether the world `world` is about to unload or on its way out, and how.
    pub fn closing(&self, world: WorldId) -> Option<Closing> {
        Closing::of(self.get(world)?.closing.load(Ordering::Acquire))
    }

    /// Whether world `world` publishes its players for [`Dimensions::players`].
    pub fn players_wanted(&self, world: WorldId) -> bool {
        self.get(world)
            .is_some_and(|d| d.players.wanted.load(Ordering::Relaxed))
    }

    /// The players of world `world` and where their feet are, as it ends a tick (published
    /// with the players' presence, see `soulshale_game::presence::publish`).
    pub fn publish_players(&self, world: WorldId, players: PlayerPositions) {
        if let Some(d) = self.get(world) {
            *d.players.at.lock().unwrap_or_else(PoisonError::into_inner) = Some(players);
        }
    }

    /// The players of world `world` and where their feet are as it published them last;
    /// `None` until it published them once after the first call, which asks it to.
    pub fn players(&self, world: WorldId) -> Option<PlayerPositions> {
        let d = self.get(world)?;
        let at = d
            .players
            .at
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if at.is_none() {
            d.players.wanted.store(true, Ordering::Relaxed);
        }
        at
    }

    /// The spawn the level data of world `world` gives while the world is built and cannot be
    /// lent yet ([`Dimensions::set_building_spawn`]): its saved spawn, or Vanilla's default
    /// for a new world. A plugin generator's code runs then (Paper fires `WorldInitEvent`
    /// before it searches the initial spawn). `None` outside that window.
    pub fn building_spawn(&self, world: WorldId) -> Option<soulshale_game::hooks::Place> {
        self.get(world)?.building_spawn.load_full().map(|p| *p)
    }

    /// Sets (`None`: ends) the spawn [`Dimensions::building_spawn`] answers for world `world`.
    pub fn set_building_spawn(&self, world: WorldId, spawn: Option<soulshale_game::hooks::Place>) {
        if let Some(d) = self.get(world) {
            d.building_spawn.store(spawn.map(Arc::new));
        }
    }

    /// The own game rules, weather, clocks and difficulty of world `world`; `None` when it
    /// shares the main world's.
    pub fn own_values(&self, world: WorldId) -> Option<&Arc<WorldValues>> {
        self.get(world)?.own_values.get()
    }

    /// Records the own values of world `world` as it is built and returns them. A world that
    /// loads again takes the new values over into the ones it had: who holds those sees them.
    pub fn set_own_values(&self, world: WorldId, values: Arc<WorldValues>) -> Arc<WorldValues> {
        let Some(d) = self.get(world) else {
            return values;
        };
        let kept = d.own_values.get_or_init(|| Arc::clone(&values));
        kept.assign(&values);
        Arc::clone(kept)
    }

    /// The generation of a world slot: it grows each time a loaded world is unloaded and when
    /// another world gets the slot, so plugins' handles of the earlier load are refused. `None`
    /// for a slot without a world.
    pub fn generation(&self, world: WorldId) -> Option<u32> {
        self.get(world)?;
        let slot = self.0.slots.get(world.index())?;
        Some(slot.generation.load(Ordering::Acquire))
    }

    /// How far the tick of world `world` is, for the time plugins have left in it.
    pub fn tick_left(&self, world: WorldId) -> Option<&WorldClock> {
        self.get(world).map(|d| &d.tick_left)
    }

    /// When the last save of world `world` that is on the disk as a whole took it, in milliseconds
    /// since the Unix epoch; 0 for none since it was loaded.
    pub fn last_save(&self, world: WorldId) -> Option<i64> {
        self.get(world).map(|d| d.last_save.load(Ordering::Acquire))
    }

    /// The save that took world `world` of `generation` at `millis` is on the disk
    /// ([`Dimensions::last_save`]).
    pub fn saved(&self, world: WorldId, generation: u32, millis: i64) {
        if self.generation(world) == Some(generation)
            && let Some(d) = self.get(world)
        {
            d.last_save.fetch_max(millis, Ordering::AcqRel);
        }
    }

    /// The number of slots, loaded or not: every [`WorldId`] is below it.
    pub fn len(&self) -> usize {
        self.0.len.load(Ordering::Acquire)
    }

    /// Whether there are none (never on a running server).
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether a world is loaded.
    pub fn is_loaded(&self, world: WorldId) -> bool {
        self.get(world)
            .is_some_and(|d| d.loaded.load(Ordering::Acquire))
    }

    /// A world's view and simulation distance; `None` before it was first loaded.
    pub fn distances(&self, world: WorldId) -> Option<(u8, u8)> {
        let d = self.get(world)?;
        let view = d.view_distance.load(Ordering::Acquire);
        let simulation = d.simulation_distance.load(Ordering::Acquire);
        (view > 0 && simulation > 0).then_some((view, simulation))
    }

    /// Records a world's view distance (its world applies it).
    pub fn set_view_distance(&self, world: WorldId, distance: u8) {
        if let Some(d) = self.get(world) {
            d.view_distance.store(distance, Ordering::Release);
        }
    }

    /// Records a world's simulation distance (its world applies it).
    pub fn set_simulation_distance(&self, world: WorldId, distance: u8) {
        if let Some(d) = self.get(world) {
            d.simulation_distance.store(distance, Ordering::Release);
        }
    }

    /// The key of a world's dimension (also of an unloaded extra world).
    pub fn name(&self, world: WorldId) -> Option<&str> {
        self.get(world).map(|d| d.id.as_str())
    }

    /// The key of a world's dimension, the overworld's for an unknown world.
    pub fn name_or_overworld(&self, world: WorldId) -> &str {
        self.name(world)
            .unwrap_or(names::worldgen::noise_settings::OVERWORLD)
    }

    /// `Level.canHaveWeather`: the dimension type has sky light and no ceiling, and the world
    /// is not the End.
    pub fn can_have_weather(&self, world: WorldId) -> bool {
        self.get(world).is_some_and(|d| {
            d.facts.has_sky_light && !d.facts.has_ceiling && d.id != names::dimension::THE_END
        })
    }

    /// The key of a world's dimension type.
    pub fn kind(&self, world: WorldId) -> Option<&str> {
        self.get(world).map(|d| d.kind.as_str())
    }

    /// `logicalHeight` of the dimension type of the world with dimension key `dimension`
    /// (384, the overworld's, for an unknown key).
    pub fn logical_height_of(&self, dimension: &str) -> i32 {
        (0..self.len())
            .filter_map(|i| self.slot(i))
            .find(|d| d.id == dimension)
            .map_or(384, |d| d.facts.logical_height)
    }

    /// What the server needs of a world's dimension type.
    pub fn facts(&self, world: WorldId) -> Option<DimensionFacts> {
        self.get(world).map(|d| d.facts)
    }

    /// The default clock of a world's dimension type (`getDefaultClock`).
    pub fn default_clock(&self, world: WorldId) -> Option<usize> {
        self.get(world).and_then(|d| d.default_clock)
    }

    /// The seed of a world.
    pub fn seed(&self, world: WorldId) -> Option<i64> {
        self.get(world).map(|d| d.seed.load(Ordering::Relaxed))
    }

    /// The folder of an extra world; `None` for the default world's dimensions.
    pub fn folder(&self, world: WorldId) -> Option<&str> {
        self.get(world).and_then(|d| d.folder.as_deref())
    }

    /// The folder of the world's chunks (`region/`, `entities/`, `poi/`, `data/`); `None`
    /// before it was first built.
    pub fn dir(&self, world: WorldId) -> Option<Arc<PathBuf>> {
        self.get(world)?.dir.load_full()
    }

    /// Records the folder of the world's chunks when it is built.
    pub fn set_dir(&self, world: WorldId, dir: &Path) {
        if let Some(d) = self.get(world) {
            d.dir.store(Some(Arc::new(dir.to_owned())));
        }
    }

    /// The folder that holds all files of an extra world; `None` before it was first built.
    pub fn root(&self, world: WorldId) -> Option<Arc<PathBuf>> {
        self.get(world)?.root.load_full()
    }

    /// Records the folder of an extra world when it is built.
    pub fn set_root(&self, world: WorldId, root: &Path) {
        if let Some(d) = self.get(world) {
            d.root.store(Some(Arc::new(root.to_owned())));
        }
    }

    /// The generator a world runs with, `chunk-generator:<plugin>` when a plugin makes its chunks
    /// from that slot; `None` before it was first built.
    pub fn generator(&self, world: WorldId) -> Option<Arc<GeneratorRecord>> {
        self.get(world)?.generator.load_full()
    }

    /// Records the generator of a world when it is built.
    pub fn set_generator(&self, world: WorldId, generator: &GeneratorRecord) {
        if let Some(d) = self.get(world) {
            d.generator.store(Some(Arc::new(generator.clone())));
        }
    }

    /// The UUID plugins know a world by (Bukkit's `World.getUID`); 0 before it was first built.
    pub fn uid(&self, world: WorldId) -> u128 {
        self.get(world)
            .map_or(0, |d| *d.uid.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Records the UUID of a world when it is built.
    pub fn set_uid(&self, world: WorldId, uid: u128) {
        if let Some(d) = self.get(world) {
            *d.uid.lock().unwrap_or_else(PoisonError::into_inner) = uid;
        }
    }

    /// Whether the built-in generator of a world is the flat one (Bukkit's `World.getWorldType`);
    /// `false` before it was first built.
    pub fn is_flat(&self, world: WorldId) -> bool {
        self.get(world)
            .is_some_and(|d| d.flat.load(Ordering::Relaxed))
    }

    /// Records whether the built-in generator of a world is the flat one when it is built.
    pub fn set_flat(&self, world: WorldId, flat: bool) {
        if let Some(d) = self.get(world) {
            d.flat.store(flat, Ordering::Relaxed);
        }
    }

    /// The environment of an extra world (Bukkit portals and respawns go by it); `None` for
    /// the default world's dimensions.
    pub fn extra_environment(&self, world: WorldId) -> Option<Environment> {
        let d = self.get(world)?;
        d.folder.as_ref()?;
        Environment::of_kind(&d.kind)
    }

    /// The loaded world of a dimension key.
    pub fn world(&self, dimension: &str) -> Option<WorldId> {
        self.all()
            .find(|&w| self.name(w) == Some(dimension))
            .filter(|&w| self.is_loaded(w))
    }

    /// Every slot, loaded or not.
    fn all(&self) -> impl Iterator<Item = WorldId> + '_ {
        (0..self.len())
            .filter_map(|i| u16::try_from(i).ok())
            .map(WorldId)
    }

    /// The loaded worlds in tick order.
    pub fn worlds(&self) -> impl Iterator<Item = WorldId> + '_ {
        self.all().filter(|&w| self.is_loaded(w))
    }

    /// The dimension keys of the loaded worlds in tick order.
    pub fn names(&self) -> impl Iterator<Item = &str> + '_ {
        self.worlds().filter_map(|w| self.name(w))
    }

    /// `(world, key, dimension type)` of every loaded world in tick order.
    pub fn iter(&self) -> impl Iterator<Item = (WorldId, &str, &str)> + '_ {
        self.worlds()
            .filter_map(|w| self.get(w).map(|d| (w, d.id.as_str(), d.kind.as_str())))
    }
}

/// What the server needs of the dimension type `kind` and the index of its default clock.
fn type_facts(packs: Option<&LoadedPacks>, kind: &str) -> (DimensionFacts, Option<usize>) {
    let json: Option<Value> = packs
        .and_then(|p| p.registry(names::registry::DIMENSION_TYPE))
        .and_then(|r| r.get(kind))
        .and_then(|e| serde_json::from_str(e.json.get()).ok());
    let field = |key: &str| json.as_ref().and_then(|v| v.get(key));
    let flag = |key: &str| field(key).and_then(Value::as_bool).unwrap_or(false);
    let facts = DimensionFacts {
        coordinate_scale: field("coordinate_scale")
            .and_then(Value::as_f64)
            .unwrap_or(1.0),
        logical_height: field("logical_height")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
            // Without the registry: the Vanilla dimension types' heights.
            .unwrap_or(match kind {
                names::dimension::THE_NETHER => 128,
                names::dimension::THE_END => 256,
                _ => 384,
            }),
        // Without the registry: the Vanilla Nether's roof.
        has_ceiling: field("has_ceiling")
            .and_then(Value::as_bool)
            .unwrap_or(json.is_none() && kind == names::dimension::THE_NETHER),
        has_ender_dragon_fight: flag("has_ender_dragon_fight"),
        ..environment_facts(packs, kind, json.as_ref())
    };
    // A clock's index is its position in the world clock registry (`Clocks::index`).
    let clock = field("default_clock")
        .and_then(Value::as_str)
        .and_then(|c| {
            packs?
                .registry(names::registry::WORLD_CLOCK)?
                .entries()
                .iter()
                .position(|e| e.id == c)
        });
    (facts, clock)
}

/// The environment of a dimension type: its light rules, `gameplay` attributes and timelines.
/// Without the registry: the values of Vanilla's dimension types.
fn environment_facts(
    packs: Option<&LoadedPacks>,
    kind: &str,
    json: Option<&Value>,
) -> DimensionFacts {
    let mut facts = vanilla_environment(kind);
    let Some(json) = json else {
        return facts;
    };
    let field = |key: &str| json.get(key);
    let attribute = |name: &str| field("attributes").and_then(|a| a.get(name));
    let int = |v: &Value| v.as_i64().and_then(|v| i32::try_from(v).ok());
    facts.has_sky_light = field("has_skylight")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    facts.has_fixed_time = field("has_fixed_time")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    {
        facts.ambient_light = field("ambient_light")
            .and_then(Value::as_f64)
            .unwrap_or(0.0) as f32;
        facts.sky_light_level = attribute(names::environment_attribute::GAMEPLAY_SKY_LIGHT_LEVEL)
            .and_then(Value::as_f64)
            .map_or(15.0, |v| v.clamp(0.0, 15.0) as f32);
    }
    facts.monster_block_light_limit = field("monster_spawn_block_light_limit")
        .and_then(int)
        .unwrap_or(0);
    facts.monster_light_test = match field("monster_spawn_light_level") {
        Some(Value::Number(n)) => {
            let v = int(&Value::Number(n.clone())).unwrap_or(0);
            (v, v)
        }
        Some(p) => {
            let p = p.get("value").unwrap_or(p);
            (
                p.get("min_inclusive").and_then(int).unwrap_or(0),
                p.get("max_inclusive").and_then(int).unwrap_or(0),
            )
        }
        None => (0, 0),
    };
    let flag =
        |name: &str, default: bool| attribute(name).and_then(Value::as_bool).unwrap_or(default);
    facts.nether_portal_spawns_piglins = flag(
        names::environment_attribute::GAMEPLAY_NETHER_PORTAL_SPAWNS_PIGLIN,
        false,
    );
    facts.can_start_raid = flag(names::environment_attribute::GAMEPLAY_CAN_START_RAID, true);
    facts.piglins_zombify = flag(names::environment_attribute::GAMEPLAY_PIGLINS_ZOMBIFY, true);
    let mut timelines = DimensionTimelines::default();
    let mut add = |id: &str| match &*qualify(id) {
        names::timeline::DAY => timelines.day = true,
        names::timeline::MOON => timelines.moon = true,
        names::timeline::EARLY_GAME => timelines.early_game = true,
        _ => {}
    };
    let mut entry = |s: &str| match HolderSetRef::parse(s) {
        HolderSetRef::Tag(tag) => packs
            .and_then(|p| p.tags(names::registry::TIMELINE))
            .and_then(|t| t.get(&*tag))
            .into_iter()
            .flatten()
            .for_each(|id| add(id)),
        HolderSetRef::Id(id) => add(&id),
    };
    match field("timelines") {
        Some(Value::String(s)) => entry(s),
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).for_each(&mut entry),
        _ => {}
    }
    facts.timelines = timelines;
    facts
}

/// The environment of Vanilla's dimension types, for servers without data packs.
fn vanilla_environment(kind: &str) -> DimensionFacts {
    let overworld = DimensionFacts {
        coordinate_scale: 1.0,
        logical_height: 384,
        has_ceiling: false,
        has_ender_dragon_fight: false,
        has_sky_light: true,
        has_fixed_time: false,
        ambient_light: 0.0,
        monster_block_light_limit: 0,
        monster_light_test: (0, 7),
        sky_light_level: 15.0,
        nether_portal_spawns_piglins: true,
        can_start_raid: true,
        piglins_zombify: true,
        timelines: DimensionTimelines {
            day: true,
            moon: true,
            early_game: true,
        },
    };
    match kind {
        names::dimension::THE_NETHER => DimensionFacts {
            has_sky_light: false,
            has_fixed_time: true,
            ambient_light: 0.1,
            monster_block_light_limit: 15,
            monster_light_test: (7, 7),
            sky_light_level: 4.0,
            nether_portal_spawns_piglins: false,
            can_start_raid: false,
            piglins_zombify: false,
            timelines: DimensionTimelines::default(),
            ..overworld
        },
        names::dimension::THE_END => DimensionFacts {
            has_fixed_time: true,
            ambient_light: 0.25,
            monster_light_test: (15, 15),
            nether_portal_spawns_piglins: false,
            timelines: DimensionTimelines::default(),
            ..overworld
        },
        _ => overworld,
    }
}

/// The facts of dimension type `kind` (Vanilla's values without data packs).
pub fn facts_of(packs: Option<&LoadedPacks>, kind: &str) -> DimensionFacts {
    type_facts(packs, kind).0
}

/// Vanilla's `DimensionType` checks of the build height: both multiples of 16, a height of
/// 16 to 4064 blocks, and `min_y` .. `min_y + height` within -2032 .. 2032.
pub fn check_bounds(min_y: i32, height: u32) -> Result<(), String> {
    const Y_SIZE: i64 = 4064;
    const MAX_Y: i64 = Y_SIZE / 2 - 1;
    const MIN_Y: i64 = MAX_Y - Y_SIZE + 1;
    let (min, size) = (i64::from(min_y), i64::from(height));
    if !(16..=Y_SIZE).contains(&size) {
        return Err(format!("height {height} is not between 16 and {Y_SIZE}"));
    }
    if size % 16 != 0 || min % 16 != 0 {
        return Err(format!(
            "min_y {min_y} and height {height} must be multiples of 16"
        ));
    }
    if min < MIN_Y || min + size > MAX_Y + 1 {
        return Err(format!(
            "min_y {min_y} with height {height} leaves the build limits {MIN_Y} to {}",
            MAX_Y + 1
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Registers an extra world without keeping its key reserved.
    fn register(dims: &Dimensions, name: &str, kind: &str) -> Result<WorldId, String> {
        let reserved = dims.reserve(&format!("minecraft:{name}"))?;
        dims.open(&reserved, &format!("minecraft:{kind}"), Some(name), None, 0)
    }

    /// Of all who want to create a world one gets it, and only when it is not there.
    #[test]
    fn a_new_world_has_one_creator() {
        let dims = Dimensions::vanilla();
        assert!(dims.reserve_new("minecraft:overworld").is_err());
        let opening = dims.reserve("minecraft:a").unwrap();
        assert!(dims.reserve_new("minecraft:a").is_err());
        drop(opening);
        let start = std::sync::Barrier::new(8);
        let won: Vec<Reserved> = std::thread::scope(|s| {
            let ask = || {
                start.wait();
                dims.reserve_new("minecraft:a").ok()
            };
            let asked: Vec<_> = (0..8).map(|_| s.spawn(ask)).collect();
            asked
                .into_iter()
                .filter_map(|t| t.join().unwrap())
                .collect()
        });
        let [only] = &won[..] else {
            panic!("{} creators", won.len());
        };
        assert!(dims.reserve("minecraft:a").is_err());
        let again = only.again();
        drop(won);
        assert!(dims.reserve_new("minecraft:a").is_err());
        assert!(dims.reserve("minecraft:a").is_ok());
        drop(again);
        let world = register(&dims, "a", "overworld").unwrap();
        assert!(dims.reserve_new("minecraft:a").is_ok(), "it never loaded");
        dims.set_loaded(world, true);
        assert!(dims.reserve_new("minecraft:a").is_err());
    }

    /// Lets the slot of an unloaded world rest long enough for another world.
    fn rest(dims: &Dimensions, world: WorldId, longer: u64) {
        let since = now().checked_sub(REST + Duration::from_secs(longer));
        let mut changes = dims.0.changes();
        changes.since.insert(world.index(), since.unwrap());
    }

    /// The environment follows the dimension type's data, not its key (#316): a custom type
    /// with the day timeline and its own light rules, and Vanilla's End without data packs.
    #[test]
    fn environment_from_the_dimension_type() {
        let json: Value = serde_json::json!({
            "ambient_light": 0.5,
            "has_skylight": true,
            "monster_spawn_block_light_limit": 3,
            "monster_spawn_light_level": {"type": "minecraft:uniform", "min_inclusive": 2, "max_inclusive": 9},
            "attributes": {
                "minecraft:gameplay/sky_light_level": 10.0,
                "minecraft:gameplay/can_start_raid": false,
                "minecraft:gameplay/nether_portal_spawns_piglin": true
            },
            "timelines": ["minecraft:day"]
        });
        let f = environment_facts(None, "example:lobby", Some(&json));
        assert_eq!(f.ambient_light, 0.5);
        assert_eq!(f.monster_block_light_limit, 3);
        assert_eq!(f.monster_light_test, (2, 9));
        assert_eq!(f.sky_light_level, 10.0);
        assert!(!f.can_start_raid && f.nether_portal_spawns_piglins && f.piglins_zombify);
        assert!(f.timelines.day && !f.timelines.moon);
        let end = facts_of(None, "minecraft:the_end");
        assert!(end.has_sky_light && !end.timelines.day);
        assert_eq!(
            (end.ambient_light, end.monster_light_test),
            (0.25, (15, 15))
        );
    }

    /// Timeline `#tag`s and ids without a namespace are `minecraft` ones.
    #[test]
    fn timelines_without_namespace() {
        use soulshale_platform::fs;
        let dir = std::env::temp_dir().join(format!("ss-timeline-tag-{}", std::process::id()));
        let data = dir.join("data/minecraft");
        fs::create_dir_all(data.join("timeline")).unwrap();
        fs::create_dir_all(data.join("tags/timeline")).unwrap();
        fs::write(data.join("timeline/day.json"), "{}").unwrap();
        fs::write(
            data.join("tags/timeline/daylight.json"),
            r#"{"values": ["minecraft:day"]}"#,
        )
        .unwrap();
        let packs = soulshale_datapack::load(&[dir.as_path()]).unwrap();
        fs::remove_dir_all(&dir).ok();
        let json = serde_json::json!({"timelines": ["#daylight", "moon"]});
        let f = environment_facts(Some(&packs), "example:lobby", Some(&json));
        assert!(f.timelines.day && f.timelines.moon && !f.timelines.early_game);
    }

    /// `logicalHeight` comes from the dimension type (chorus fruit clamp, I1-04 of #272).
    #[test]
    fn logical_height_by_dimension_type() {
        let dims = Dimensions::vanilla();
        assert_eq!(dims.logical_height_of("minecraft:overworld"), 384);
        assert_eq!(dims.logical_height_of("minecraft:the_nether"), 128);
        assert_eq!(dims.logical_height_of("minecraft:the_end"), 256);
        register(&dims, "caves", "the_nether").unwrap();
        assert_eq!(dims.logical_height_of("minecraft:caves"), 128);
    }

    /// A world publishes its players only once a broadcast asked, and forgets them unloaded.
    #[test]
    fn players_after_the_first_ask() {
        let dims = Dimensions::vanilla();
        let lobby = register(&dims, "lobby", "overworld").unwrap();
        dims.set_loaded(lobby, true);
        assert!(!dims.players_wanted(lobby));
        assert!(dims.players(lobby).is_none());
        assert!(dims.players_wanted(lobby));
        let at = soulshale_base::Vec3::new(1.0, 2.0, 3.0);
        dims.publish_players(lobby, Arc::from([(7u128, at)]));
        assert_eq!(dims.players(lobby).as_deref(), Some(&[(7u128, at)][..]));
        dims.set_loaded(lobby, false);
        assert!(dims.players(lobby).is_none());
    }

    #[test]
    fn extra_worlds_keep_their_index() {
        let dims = Dimensions::vanilla();
        assert_eq!(dims.worlds().count(), 3);
        let lobby = register(&dims, "lobby", "overworld").unwrap();
        assert_eq!(lobby, WorldId(3));
        assert!(!dims.is_loaded(lobby));
        assert_eq!(dims.world("minecraft:lobby"), None);
        dims.set_loaded(lobby, true);
        assert_eq!(dims.world("minecraft:lobby"), Some(lobby));
        assert_eq!(dims.extra_environment(lobby), Some(Environment::Normal));
        assert!(register(&dims, "lobby", "overworld").is_err());
        dims.set_loaded(lobby, false);
        assert_eq!(dims.names().count(), 3);
        assert_eq!(register(&dims, "lobby", "overworld"), Ok(lobby));
        let again = dims.reserve("minecraft:overworld").unwrap();
        assert!(
            dims.open(&again, "minecraft:overworld", None, None, 0)
                .is_err()
        );
        let more: Vec<WorldId> = (0..40)
            .map(|i| register(&dims, &format!("w{i}"), "the_end").unwrap())
            .collect();
        assert_eq!(more.last(), Some(&WorldId(43)));
        assert_eq!(dims.name(WorldId(43)), Some("minecraft:w39"));
    }

    /// A world with the name of an unloaded one and another environment is another world: no
    /// handle of the old one reaches it.
    #[test]
    fn a_name_comes_back_with_another_environment() {
        let dims = Dimensions::vanilla();
        let old = register(&dims, "arena", "overworld").unwrap();
        dims.set_loaded(old, true);
        let handle = (old, dims.generation(old), dims.tenant(old));
        assert!(register(&dims, "arena", "the_nether").is_err(), "loaded");
        dims.set_loaded(old, false);
        let opening = dims.reserve("minecraft:arena").unwrap();
        let other = register(&dims, "arena", "the_nether");
        assert!(other.is_err(), "being opened as it was");
        drop(opening);
        let new = register(&dims, "arena", "the_nether").unwrap();
        assert_ne!((new, dims.generation(new), dims.tenant(new)), handle);
        assert_eq!(dims.generation(old), None, "the old slot is empty");
        assert_eq!(
            dims.extra_environment(new),
            Some(Environment::Nether),
            "its own dimension type"
        );
        assert_eq!(dims.world("minecraft:arena"), None);
        dims.set_loaded(new, true);
        assert_eq!(dims.world("minecraft:arena"), Some(new));
    }

    /// Only the worlds loaded at the same time are limited: the slot unloaded longest ago goes to
    /// the next world, never one that is loaded, being opened or resting, and old handles of it
    /// are refused.
    #[test]
    fn slots_of_unloaded_worlds_are_used_again() {
        let dims = Dimensions::vanilla();
        let all: Vec<WorldId> = (3..MAX_WORLDS)
            .map(|i| register(&dims, &format!("w{i}"), "overworld").unwrap())
            .collect();
        for &world in &all {
            dims.set_loaded(world, true);
        }
        assert!(register(&dims, "more", "overworld").is_err(), "all loaded");
        let (first, second, opened) = (all[7], all[5], all[3]);
        let before = dims.generation(first);
        for world in [first, second, opened] {
            dims.set_loaded(world, false);
        }
        assert!(register(&dims, "more", "overworld").is_err(), "resting");
        let _opened = dims.reserve(dims.name(opened).unwrap()).unwrap();
        rest(&dims, opened, 9);
        rest(&dims, first, 5);
        rest(&dims, second, 1);
        let unloaded = dims.generation(first);
        assert_eq!(register(&dims, "more", "the_nether"), Ok(first));
        assert_eq!(dims.name(first), Some("minecraft:more"));
        assert!(dims.generation(first) != before && dims.generation(first) != unloaded);
        assert_eq!(dims.kind(first), Some("minecraft:the_nether"));
        // The world that had it is another tenant of another slot now.
        assert_eq!(register(&dims, "w10", "overworld"), Ok(second));
        assert!(register(&dims, "last", "overworld").is_err());
        assert_eq!(dims.len(), MAX_WORLDS);
    }

    /// A world is deleted only while nobody has it or opens it, cannot be opened meanwhile, and is
    /// unknown afterwards; none is while the folders are copied.
    #[test]
    fn deleting_excludes_opening() {
        let dims = Dimensions::vanilla();
        let world = register(&dims, "plot", "overworld").unwrap();
        let key = "minecraft:plot";
        dims.set_loaded(world, true);
        assert!(dims.begin_delete(key).is_err(), "loaded");
        assert!(dims.begin_delete("minecraft:the_end").is_err(), "default");
        dims.set_loaded(world, false);
        let opening = dims.reserve(key).unwrap();
        assert!(dims.is_open(world));
        assert!(dims.begin_delete(key).is_err(), "being opened");
        drop(opening);
        let generation = dims.generation(world);
        let deleting = dims.begin_delete(key).unwrap();
        assert!(dims.begin_delete(key).is_err() && dims.reserve(key).is_err());
        drop(deleting);
        assert_eq!(dims.generation(world), generation, "it failed: still there");
        dims.set_view_distance(world, 7);
        dims.set_simulation_distance(world, 7);
        dims.begin_delete(key).unwrap().done();
        assert_eq!((dims.generation(world), dims.name(world)), (None, None));
        let new = register(&dims, "plot", "overworld").unwrap();
        assert_eq!(dims.distances(new), None, "nothing of the old one");

        // A world in the folder of another one goes with it, so neither is touched for the other.
        let inner = dims.reserve("iris:a/b").unwrap();
        assert!(dims.begin_delete("iris:a").is_err());
        let deleting = dims.begin_delete("iris:ab").unwrap();
        assert!(dims.reserve("iris:ab/c").is_err() && dims.reserve("iris:a").is_ok());
        drop((inner, deleting));

        let copy = dims.begin_copy("iris:a/copy").unwrap();
        for taken in ["iris:a/copy", "minecraft:the_end"] {
            assert!(dims.begin_copy(taken).is_err() && dims.begin_delete(taken).is_err());
        }
        assert!(dims.reserve("iris:a/copy").is_err() && dims.copies_worlds());
        assert!(dims.begin_delete("iris:a").is_err());
        assert!(dims.begin_delete("iris:a/copy/b").is_err());
        drop(copy);
        let moved = dims.begin_delete("iris:a/copy/b").unwrap();
        assert!(dims.begin_copy("iris:a/copy").is_err());
        drop(moved);
        dims.begin_delete("iris:a").unwrap().done();
        let copy = dims.copying();
        assert_eq!(dims.unless_copying(|| ()), None);
        assert!(dims.is_copying());
        drop(copy);
        // Worlds that open or go do not wait for each other, a copy waits for them.
        let copy = dims.unless_copying(|| {
            assert_eq!(dims.unless_copying(|| dims.is_copying()), Some(false));
            let ((copied, hears), dims) = (std::sync::mpsc::channel(), dims.clone());
            let copy = soulshale_platform::thread::named("copy".to_owned()).spawn(move || {
                let _copy = dims.copying();
                copied.send(()).unwrap();
            });
            assert!(
                hears
                    .recv_timeout(std::time::Duration::from_millis(50))
                    .is_err()
            );
            (copy.unwrap(), hears)
        });
        let (copy, copied) = copy.unwrap();
        copied.recv().unwrap();
        copy.join().unwrap();
    }
}
