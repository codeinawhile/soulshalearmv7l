//! Areas: chunks the generator of a world makes for a plugin, apart from the world
//! (`soulshale.worldgen`, `area_*`). The server hands in each world's generator as an
//! [`AreaSource`]; this module keeps the handles, the limits and the order in which things end.
//! An area can also be a copy of loaded chunks ([`add_copy`]), and structures are laid out for
//! them ([`structures`]).
//!
//! An area is out of the table while a call works on it, so nothing waits for a lock while
//! chunks generate: another call on it is refused, and releasing it, disabling its plugin and
//! unloading its world only tell the working call to stop after its step.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use rustc_hash::FxHashMap;
use soulshale_abi::worldgen::{
    AreaProgress, AreaSpec, AreaUpdate, area_flag, area_limits, area_status, area_update,
};
use soulshale_abi::{self as abi, BlockPos, PluginId, WorldHandle, status};
use soulshale_handover::{Wait, owner_wait};
use soulshale_platform::time::{Instant, now};

use crate::api::chunks::ChunkRead;
use crate::api::{Error, Result};
use crate::lockcheck::{CheckedMutex, CheckedMutexGuard};
use crate::{Inner, Plugin, PluginHost};

mod structures;

pub use structures::{LaidOut, Layout, StructurePlacing, StructureRequest};

/// The chunks a world's coordinate limits allow: blocks -30,000,000 to 29,999,999.
const WORLD_CHUNKS: std::ops::Range<i32> = -1_875_000..1_875_000;

/// How long an unloading world waits for the steps its areas are in. A step that calls a plugin
/// may itself wait for a lock the unloading thread holds.
const UNLOAD_WAIT: Duration = Duration::from_secs(2);

/// The memory all areas together may need, without a memory limit of the server and at most.
const MAX_MEMORY: u64 = 256 << 20;
/// The least that memory is, which every single area fits into.
const MIN_MEMORY: u64 = 64 << 20;

/// What an area counts as until it is finished: the chunks it holds at most while it generates,
/// about 20 columns with the 11 chunks around its sides that its structures need, at 20 KiB each,
/// besides its own finished ones.
fn working_bytes(width: u32, depth: u32) -> u64 {
    20 * (u64::from(depth) + 22) * (20 << 10) + finished_bytes(width * depth)
}

/// What a finished area or a copy counts as; a copy shares its blocks with the world only until the
/// world changes or unloads them.
fn finished_bytes(chunks: u32) -> u64 {
    u64::from(chunks) * (36 << 10)
}

/// What an area is opened with.
#[derive(Clone, Copy, Debug)]
pub struct AreaRequest<'a> {
    /// The lowest chunk (x, z).
    pub min: [i32; 2],
    /// Chunks along X and Z, 1 to [`area_limits::MAX_SIDE`].
    pub size: [u32; 2],
    /// Another seed than the world's.
    pub seed: Option<i64>,
    /// Whether structures are generated, if the world does.
    pub structures: bool,
    /// The plugin that opens it.
    pub plugin: &'a str,
}

/// The generator of a loaded world, for areas ([`PluginHost::set_area_source`]).
pub trait AreaSource: Send + Sync {
    /// The world's seed.
    fn seed(&self) -> i64;
    /// Whether the generator's steps call plugins.
    fn calls_plugins(&self) -> bool;
    /// Whether its areas with the world's seed have tables of their own: they count as another
    /// seed ([`area_limits::MAX_SERVER_SEEDS`]).
    fn own_tables(&self) -> bool {
        false
    }
    /// A new area, nothing generated yet; must be cheap. `WORLD_UNSUPPORTED` when the generator
    /// cannot run apart from the world this way.
    fn open(&self, request: &AreaRequest<'_>) -> Result<Box<dyn Area>>;
    /// Lays a structure out as `structure_start` does. It calls plugins only where areas have
    /// [tables of their own](Self::own_tables).
    fn lay_out(&self, request: &StructureRequest<'_>) -> Result<(Layout, LaidOut)>;
    /// The world has no open area and no structure start any more, and one was just freed; a call
    /// that still ends one says it again.
    fn all_closed(&self) {}
}

/// An area being generated or finished. Dropping it frees its chunks.
pub trait Area: Send + Sync {
    /// Runs the next step; an error when it cannot be finished.
    fn advance(&mut self) -> Result<()>;
    /// The steps done and all steps.
    fn progress(&self) -> (u32, u32);
    /// Fills a read of a finished chunk; `INVALID_ARGUMENT` outside the area.
    fn read(&self, read: &mut ChunkRead<'_>) -> Result<()>;
    /// What a finished chunk leaves to the live world, in that order: blocks to update, scheduled
    /// block ticks, scheduled fluid ticks. `INVALID_ARGUMENT` outside the area.
    fn updates(&self, x: i32, z: i32) -> Result<[Vec<BlockPos>; 3]>;
    /// The entities generation put into a finished chunk, as `area_entities` writes them;
    /// `INVALID_ARGUMENT` outside the area.
    fn entities(&self, x: i32, z: i32) -> Result<Vec<u8>>;
    /// Runs a feature on the finished area as `area_feature` does; the area is unchanged after an
    /// error.
    fn feature(&mut self, request: &FeatureRequest<'_>) -> Result<FeatureResult>;
    /// Places what a source laid out on the finished area as `area_structure` does; the area is
    /// unchanged after an error.
    fn structure(&mut self, laid: LaidOut, placing: &StructurePlacing) -> Result<FeatureResult>;
}

/// A feature to run on an area ([`Area::feature`]).
#[derive(Clone, Copy, Debug)]
pub struct FeatureRequest<'a> {
    /// Its key as the plugin gave it.
    pub feature: &'a str,
    /// A placed feature, else a configured one.
    pub placed: bool,
    /// The biome rule of a placed feature accepts every biome.
    pub any_biome: bool,
    /// The area stays as it was.
    pub discard: bool,
    /// Where it is placed.
    pub origin: BlockPos,
    /// The seed of its random.
    pub seed: i64,
}

/// What a feature ([`Area::feature`]) or structure ([`Area::structure`]) did; empty when it was not
/// placed.
#[derive(Debug, Default)]
pub struct FeatureResult {
    /// The blocks it changed, each once.
    pub blocks: Vec<(BlockPos, abi::BlockState)>,
    /// The block entities it created or gave new data, with their metadata.
    pub block_entities: Vec<soulshale_nbt::Compound>,
    /// The entities it added, as `area_entities` writes them.
    pub entities: Vec<u8>,
}

/// The areas of a host.
pub(crate) struct Areas(CheckedMutex<Table>);

struct Table {
    /// The last handle given out.
    last: u64,
    sources: FxHashMap<u32, Arc<dyn AreaSource>>,
    open: FxHashMap<u64, Entry>,
    /// The structures laid out and not placed yet.
    starts: FxHashMap<u64, structures::Start>,
    places: Places,
    /// The most memory the areas may need together.
    max_memory: u64,
}

/// How many calls may work at the same time.
struct Places {
    free: usize,
    /// Calls waiting for a place, the first one first; each is sent its place.
    waiting: VecDeque<(u64, SyncSender<()>)>,
    /// The last number of a waiting call.
    last: u64,
}

struct Entry {
    plugin: PluginId,
    world: u32,
    source: Arc<dyn AreaSource>,
    chunks: u32,
    /// What it counts as ([`working_bytes`], [`finished_bytes`]).
    bytes: u64,
    /// The seed of the tables it uses, when they are not the world's.
    tables: Option<i64>,
    state: State,
}

enum State {
    Idle(Box<dyn Area>),
    /// A call works on it.
    Working(Working),
    /// Shared with the calls that read it.
    Finished(Arc<dyn Area>),
    Failed,
}

/// An area a call works on.
struct Taken<T> {
    area: T,
    stop: Arc<AtomicBool>,
    world: u32,
    source: Arc<dyn AreaSource>,
    /// Dropped when the call has let go of the area.
    ending: SyncSender<()>,
}

/// The call that works on an area.
struct Working {
    /// Ends the call after its step.
    stop: Arc<AtomicBool>,
    /// Disconnected when the call has let go of the area.
    ended: Receiver<()>,
}

impl Default for Areas {
    fn default() -> Self {
        Areas(CheckedMutex::new(
            "areas",
            Table {
                last: 0,
                sources: FxHashMap::default(),
                open: FxHashMap::default(),
                starts: FxHashMap::default(),
                places: Places {
                    free: 1,
                    waiting: VecDeque::new(),
                    last: 0,
                },
                max_memory: MAX_MEMORY,
            },
        ))
    }
}

/// A place among the calls that work, given to the next one when dropped.
struct Place<'a>(&'a Areas);

impl Drop for Place<'_> {
    fn drop(&mut self) {
        let mut table = self.0.lock();
        // One that gave up meanwhile took itself off the list: a send reaches its call.
        while let Some((_, next)) = table.places.waiting.pop_front() {
            if next.try_send(()).is_ok() {
                return;
            }
        }
        table.places.free += 1;
    }
}

impl Areas {
    fn lock(&self) -> CheckedMutexGuard<'_, Table> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `area_open`.
    pub(crate) fn open(
        &self,
        inner: &Inner,
        plugin: &Plugin,
        world: WorldHandle,
        spec: &AreaSpec,
    ) -> Result<u64> {
        check_spec(spec, area_flag::SEED | area_flag::NO_STRUCTURES)?;
        let source = self.source(inner, world)?;
        let seed = (spec.flags & area_flag::SEED != 0)
            .then_some(spec.seed)
            .filter(|&seed| seed != source.seed());
        let tables = seed.or_else(|| source.own_tables().then(|| source.seed()));
        let area = source.open(&AreaRequest {
            min: [spec.x, spec.z],
            size: [spec.width, spec.depth],
            seed,
            structures: spec.flags & area_flag::NO_STRUCTURES == 0,
            plugin: plugin.id(),
        })?;
        let entry = Entry {
            plugin: plugin.abi_id,
            world: world.index,
            source,
            chunks: spec.width * spec.depth,
            bytes: working_bytes(spec.width, spec.depth),
            tables,
            state: State::Idle(area),
        };
        self.insert(plugin, entry)
    }

    /// The generator of a loaded world.
    fn source(&self, inner: &Inner, world: WorldHandle) -> Result<Arc<dyn AreaSource>> {
        let server = inner.server().ok_or_else(Error::wrong_phase)?;
        let now = server.api().current_handle(world.index);
        if now.is_none_or(|now| now.generation != world.generation) {
            return Err(Error::not_found("the world handle is stale"));
        }
        let source = self.lock().sources.get(&world.index).map(Arc::clone);
        source.ok_or_else(|| Error::not_found("the world is not loaded"))
    }

    /// `area_copy`; `copy` makes the area, which is finished.
    fn open_copy(
        &self,
        plugin: &Plugin,
        world: WorldHandle,
        spec: &AreaSpec,
        copy: impl FnOnce() -> Result<Box<dyn Area>>,
    ) -> Result<u64> {
        check_spec(spec, area_flag::BLOCK_ENTITIES)?;
        let chunks = spec.width * spec.depth;
        if chunks > area_limits::MAX_COPY {
            return Err(limit("a copy has at most 400 chunks"));
        }
        let source = {
            let table = self.lock();
            let source = table.sources.get(&world.index).map(Arc::clone);
            let source = source.ok_or_else(|| Error::not_found("the world is not loaded"))?;
            // Before the world's owner copies anything: a refused copy is tried again.
            table.check_limits(plugin.abi_id, chunks, finished_bytes(chunks))?;
            source
        };
        let entry = Entry {
            plugin: plugin.abi_id,
            world: world.index,
            source,
            chunks,
            bytes: finished_bytes(chunks),
            tables: None,
            state: State::Finished(Arc::from(copy()?)),
        };
        self.insert(plugin, entry)
    }

    /// Opens an area; its handle.
    fn insert(&self, plugin: &Plugin, entry: Entry) -> Result<u64> {
        let mut table = self.lock();
        table.check_open(plugin, entry.world, &entry.source)?;
        table.check_limits(entry.plugin, entry.chunks, entry.bytes)?;
        table.check_tables(entry.world, entry.tables)?;
        table.last += 1;
        let handle = table.last;
        table.open.insert(handle, entry);
        Ok(handle)
    }

    /// Whether the generator of the world with index `world` calls plugins, as far as known.
    pub(crate) fn calls_plugins(&self, world: u32) -> bool {
        let source = self.lock().sources.get(&world).map(Arc::clone);
        source.is_none_or(|source| source.calls_plugins())
    }

    /// `area_generate`.
    pub(crate) fn generate(
        &self,
        plugin: PluginId,
        handle: u64,
        max_ms: u32,
    ) -> Result<AreaProgress> {
        if !(1..=area_limits::MAX_MILLIS).contains(&max_ms) {
            return Err(Error::invalid("an area works 1 to 1000 ms per call"));
        }
        let until = now() + Duration::from_millis(max_ms.into());
        let before = {
            let table = self.lock();
            let entry = table.entry(plugin, handle)?;
            let before = match &entry.state {
                State::Finished(area) => return Ok(progress(area.progress())),
                State::Idle(area) => area.progress(),
                State::Working(_) => return Err(busy()),
                State::Failed => return Err(failed()),
            };
            // A step's call into the plugin that runs here would be refused and fail it, and one
            // into another plugin could wait for its lock while that waits for this one's.
            if entry.source.calls_plugins() && crate::crash::in_plugin_call() {
                return Err(Error::new(
                    status::WRONG_OWNER,
                    "this world's generation calls plugins: generate its areas on a thread of \
                     your own, not in a plugin callback",
                ));
            }
            before
        };
        let Some(place) = self.place(until) else {
            return Ok(progress(before));
        };
        let Taken {
            mut area,
            stop,
            world,
            source,
            ending,
        } = self.take(plugin, handle, |state| match state {
            State::Idle(area) => Ok(area),
            // Another call was faster while this one waited for its place.
            State::Failed => Err((state, failed())),
            other => Err((other, busy())),
        })?;
        let worked = catch_unwind(AssertUnwindSafe(|| {
            loop {
                area.advance()?;
                let (done, total) = area.progress();
                if done == total || stop.load(Ordering::Acquire) || now() >= until {
                    return Ok((done, total));
                }
            }
        }));
        drop(place);
        let (state, result) = match worked {
            Ok(Ok(now)) if now.0 == now.1 => (State::Finished(Arc::from(area)), Ok(progress(now))),
            Ok(Ok(now)) => (State::Idle(area), Ok(progress(now))),
            Ok(Err(e)) => {
                drop(area);
                (State::Failed, Err(e))
            }
            Err(panic) => {
                let why = reason(&*panic);
                log::error!("Generating an area panicked: {why}; the area failed");
                // It may be half a step: what its own drop does is not to be trusted either.
                let _ = catch_unwind(AssertUnwindSafe(|| drop(area)));
                (State::Failed, Err(failed()))
            }
        };
        let kept = self.put_back(handle, state, world, &*source);
        // The unloading world waits until nothing of its generator is held here.
        drop(source);
        drop(ending);
        kept.and(result)
    }

    /// `area_feature`. It works at once: features are quick, and a call into the area cannot be
    /// broken off, so it needs no place among those that generate.
    pub(crate) fn feature(
        &self,
        plugin: PluginId,
        handle: u64,
        request: &FeatureRequest<'_>,
    ) -> Result<FeatureResult> {
        self.plan(plugin, handle, request.feature, |area, _| {
            area.feature(request)
        })
    }

    /// Runs `work` on a finished area, for its result; the area and its source are given to it.
    /// `what` it plans is named in the log when it panics.
    fn plan(
        &self,
        plugin: PluginId,
        handle: u64,
        what: &str,
        work: impl FnOnce(&mut dyn Area, &Arc<dyn AreaSource>) -> Result<FeatureResult>,
    ) -> Result<FeatureResult> {
        let Taken {
            mut area,
            world,
            source,
            ending,
            ..
        } = self.take(plugin, handle, |state| match state {
            // A call that reads it holds it too.
            State::Finished(area) if Arc::strong_count(&area) == 1 => Ok(area),
            other => {
                let why = other.unfinished().unwrap_or_else(busy);
                Err((other, why))
            }
        })?;
        let planned = catch_unwind(AssertUnwindSafe(|| {
            work(Arc::get_mut(&mut area).ok_or_else(busy)?, &source)
        }));
        let result = planned.unwrap_or_else(|panic| {
            // The area takes the work over only when all of it is done.
            let why = reason(&*panic);
            log::error!("Planning {what} on an area panicked: {why}");
            Err(Error::new(status::ERROR, "planning it failed"))
        });
        let kept = self.put_back(handle, State::Finished(area), world, &*source);
        drop(source);
        drop(ending);
        kept.and(result)
    }

    /// A finished area to read.
    pub(crate) fn finished(&self, plugin: PluginId, handle: u64) -> Result<Arc<dyn Area>> {
        let table = self.lock();
        let state = &table.entry(plugin, handle)?.state;
        match state {
            State::Finished(area) => Ok(Arc::clone(area)),
            _ => Err(state.unfinished().unwrap_or_else(busy)),
        }
    }

    /// `area_release`.
    pub(crate) fn release(&self, plugin: PluginId, handle: u64) -> Result<()> {
        let mut table = self.lock();
        table.entry(plugin, handle)?;
        let entry = table.open.remove(&handle);
        drop(table);
        self.end(entry.into_iter().collect());
        Ok(())
    }

    /// Frees the areas and structure starts of a plugin that is disabled.
    pub(crate) fn drop_plugin(&self, plugin: PluginId) {
        let (ended, starts) = {
            let mut table = self.lock();
            let ended = table.remove(|entry| entry.plugin == plugin);
            (ended, table.remove_starts(|start| start.plugin == plugin))
        };
        self.end(ended);
        self.end_starts(starts);
    }

    /// A place among the calls that work, by `until` at the latest.
    fn place(&self, until: Instant) -> Option<Place<'_>> {
        let (number, granted) = {
            let mut table = self.lock();
            let places = &mut table.places;
            if places.free > 0 {
                places.free -= 1;
                return Some(Place(self));
            }
            // Room for the one place it is sent, so the sender never waits.
            let (grant, granted) = sync_channel(1);
            places.last += 1;
            places.waiting.push_back((places.last, grant));
            (places.last, granted)
        };
        // The caller may own a world, which other threads get meanwhile.
        let in_time = owner_wait(Wait::Receive, || match granted.try_recv() {
            Ok(()) => Some(true),
            Err(_) => (now() >= until).then_some(false),
        });
        if in_time {
            return Some(Place(self));
        }
        self.lock().places.waiting.retain(|(n, _)| *n != number);
        // Sent between the end of the wait and the lock.
        granted.try_recv().is_ok().then(|| Place(self))
    }

    /// Takes an area out of the table to work on it, if `pick` takes its state.
    fn take<T>(
        &self,
        plugin: PluginId,
        handle: u64,
        pick: impl FnOnce(State) -> std::result::Result<T, (State, Error)>,
    ) -> Result<Taken<T>> {
        let mut table = self.lock();
        let entry = table.entry_mut(plugin, handle)?;
        let (ending, ended) = sync_channel(0);
        let stop = Arc::<AtomicBool>::default();
        let working = State::Working(Working {
            stop: Arc::clone(&stop),
            ended,
        });
        match pick(std::mem::replace(&mut entry.state, working)) {
            Ok(area) => Ok(Taken {
                area,
                stop,
                world: entry.world,
                source: Arc::clone(&entry.source),
                ending,
            }),
            Err((state, why)) => {
                entry.state = state;
                Err(why)
            }
        }
    }

    /// Puts an area back after the work on it; gives it back when it was released meanwhile.
    fn put(&self, handle: u64, state: State) -> Option<State> {
        match self.lock().open.get_mut(&handle) {
            Some(entry) => {
                match state {
                    State::Finished(_) => entry.bytes = finished_bytes(entry.chunks),
                    State::Failed => entry.bytes = 0,
                    State::Idle(_) | State::Working(_) => {}
                }
                entry.state = state;
                None
            }
            None => Some(state),
        }
    }

    /// [`Self::put`]; an area that was released meanwhile is freed, which is an error.
    fn put_back(
        &self,
        handle: u64,
        state: State,
        world: u32,
        source: &dyn AreaSource,
    ) -> Result<()> {
        let Some(area) = self.put(handle, state) else {
            return Ok(());
        };
        drop(area);
        self.closed(world, source);
        Err(released())
    }

    /// Ends areas already out of the table: frees them and stops the calls working on the others,
    /// which free them after their step. Returns what those calls then disconnect.
    fn end(&self, entries: Vec<Entry>) -> Vec<Receiver<()>> {
        let mut working = Vec::new();
        for entry in entries {
            if let State::Working(work) = entry.state {
                work.stop.store(true, Ordering::Release);
                working.push(work.ended);
            } else {
                drop(entry.state);
                self.closed(entry.world, &*entry.source);
            }
        }
        working
    }

    /// An area or a start of `world` was freed: tells its generator when it was the last one.
    fn closed(&self, world: u32, source: &dyn AreaSource) {
        let last = {
            let table = self.lock();
            table.open.values().all(|entry| entry.world != world)
                && table.starts.values().all(|start| start.world != world)
        };
        if last {
            source.all_closed();
        }
    }
}

impl State {
    /// Why it cannot be read, `None` when it is finished.
    fn unfinished(&self) -> Option<Error> {
        match self {
            State::Finished(_) => None,
            State::Idle(_) => Some(Error::new(
                status::WRONG_PHASE,
                "the area is not finished: call area_generate until it is",
            )),
            State::Working(_) => Some(busy()),
            State::Failed => Some(failed()),
        }
    }
}

impl Table {
    /// The open area `handle` of `plugin`.
    fn entry(&self, plugin: PluginId, handle: u64) -> Result<&Entry> {
        let entry = self.open.get(&handle);
        entry.filter(|e| e.plugin == plugin).ok_or_else(released)
    }

    fn entry_mut(&mut self, plugin: PluginId, handle: u64) -> Result<&mut Entry> {
        let entry = self.open.get_mut(&handle);
        entry.filter(|e| e.plugin == plugin).ok_or_else(released)
    }

    fn remove(&mut self, gone: impl Fn(&Entry) -> bool) -> Vec<Entry> {
        let entries = self.open.extract_if(|_, entry| gone(entry));
        entries.map(|(_, entry)| entry).collect()
    }

    /// Whether `plugin` may open an area or start now for the generator `source` of `world`. Under
    /// the lock it is then opened with: what ends those of a plugin or a world runs after either is
    /// set, so none gets in behind it, also not from a thread the plugin left running.
    fn check_open(&self, plugin: &Plugin, world: u32, source: &Arc<dyn AreaSource>) -> Result<()> {
        let runs =
            plugin.enabled.load(Ordering::SeqCst) && !plugin.disabling.load(Ordering::SeqCst);
        if crate::api::calling_build_stopped() || !runs {
            return Err(Error::code(status::DISABLED));
        }
        let loaded = self.sources.get(&world);
        if !loaded.is_some_and(|now| Arc::ptr_eq(now, source)) {
            return Err(Error::not_found("the world was unloaded"));
        }
        Ok(())
    }

    /// Whether `plugin` may open an area of `chunks` besides those there are ([`area_limits`]).
    fn check_limits(&self, plugin: PluginId, chunks: u32, bytes: u64) -> Result<()> {
        let own = || self.open.values().filter(|e| e.plugin == plugin);
        if own().count() >= area_limits::MAX_OPEN as usize {
            return Err(full("a plugin has at most 64 open areas: release some"));
        }
        if own().map(|e| e.chunks).sum::<u32>() + chunks > area_limits::MAX_CHUNKS {
            return Err(full(
                "a plugin's areas have at most 2048 chunks: release some",
            ));
        }
        let all = self.open.values().map(|e| e.chunks).sum::<u32>();
        if all + chunks > area_limits::MAX_SERVER_CHUNKS {
            return Err(full(
                "the server's areas have at most 4096 chunks: try again later",
            ));
        }
        let held = self.open.values().map(|e| e.bytes).sum::<u64>();
        if held + bytes > self.max_memory {
            let mib = |bytes: u64| bytes.div_ceil(1 << 20);
            return Err(Error::new(
                area_status::BUSY,
                format!(
                    "the server's areas may need {} MiB of memory together: {} are taken, this one \
                     needs {}; finish or release some, or try again later",
                    mib(self.max_memory),
                    mib(held),
                    mib(bytes)
                ),
            ));
        }
        Ok(())
    }

    /// Whether the tables of the seed `new` of `world` may be there besides those in use.
    fn check_tables(&self, world: u32, new: Option<i64>) -> Result<()> {
        let Some(seed) = new else {
            return Ok(());
        };
        let mut seeds: Vec<(u32, i64)> = vec![(world, seed)];
        let areas = self.open.values().map(|e| (e.world, e.tables));
        for (world, tables) in areas.chain(self.starts.values().map(|s| (s.world, s.tables))) {
            if let Some(seed) = tables
                && !seeds.contains(&(world, seed))
            {
                seeds.push((world, seed));
            }
        }
        if seeds.len() > area_limits::MAX_SERVER_SEEDS as usize {
            return Err(full(
                "the server's areas have at most 2 other seeds: try again later",
            ));
        }
        Ok(())
    }
}

/// The records of [`Area::updates`].
pub(crate) fn records(updates: [Vec<BlockPos>; 3]) -> Vec<AreaUpdate> {
    let kinds = [
        area_update::MARK,
        area_update::BLOCK_TICK,
        area_update::FLUID_TICK,
    ];
    let record = |kind| {
        move |pos| AreaUpdate {
            size: abi::size_of::<AreaUpdate>(),
            kind,
            pos,
        }
    };
    let of = kinds.into_iter().zip(updates);
    of.flat_map(|(kind, at)| at.into_iter().map(record(kind)))
        .collect()
}

/// Refuses an area no world has, one with other flags than `flags` and one beyond the limits.
fn check_spec(spec: &AreaSpec, flags: u32) -> Result<()> {
    if (spec.size as usize) < size_of::<AreaSpec>() {
        return Err(Error::invalid("the area spec is too small"));
    }
    if spec.flags & !flags != 0 {
        return Err(Error::invalid("unknown area flags"));
    }
    if spec.width == 0 || spec.depth == 0 {
        return Err(Error::invalid("an area has at least one chunk"));
    }
    if spec.width.max(spec.depth) > area_limits::MAX_SIDE {
        return Err(limit("an area has at most 32 chunks on a side"));
    }
    let inside = |low: i32, side: u32| {
        let high = low.checked_add_unsigned(side - 1);
        WORLD_CHUNKS.contains(&low) && high.is_some_and(|high| WORLD_CHUNKS.contains(&high))
    };
    if !inside(spec.x, spec.width) || !inside(spec.z, spec.depth) {
        return Err(Error::invalid("the area is outside the world"));
    }
    Ok(())
}

/// Opens a finished area for the plugin whose call runs on this thread: `copy` copies the loaded
/// chunks of `spec` in `world`, whose owner this is (`area_copy`). Its handle.
pub fn add_copy(
    world: WorldHandle,
    spec: &AreaSpec,
    copy: impl FnOnce() -> Result<Box<dyn Area>>,
) -> Result<u64> {
    let (inner, plugin) = crate::context::calling_plugin()
        .and_then(Inner::resolve)
        .ok_or_else(Error::wrong_phase)?;
    inner.areas.open_copy(&plugin, world, spec, copy)
}

/// What a panic says.
fn reason(panic: &(dyn std::any::Any + Send)) -> &str {
    panic
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| panic.downcast_ref::<&str>().copied())
        .unwrap_or("no message")
}

fn progress((done, total): (u32, u32)) -> AreaProgress {
    AreaProgress {
        size: abi::size_of::<AreaProgress>(),
        done,
        total,
    }
}

/// Never possible.
fn limit(what: &'static str) -> Error {
    Error::new(status::LIMIT, what)
}

/// Possible once areas are released.
fn full(what: &'static str) -> Error {
    Error::new(area_status::BUSY, what)
}

fn busy() -> Error {
    Error::new(area_status::BUSY, "another thread works on the area")
}

fn failed() -> Error {
    Error::new(status::ERROR, "the area failed: release it")
}

fn released() -> Error {
    Error::not_found("no such area: it was released, or its world unloaded")
}

impl PluginHost {
    /// Lets plugins open areas of the world with index `world`, from when it is loaded until
    /// [`Self::close_areas`].
    pub fn set_area_source(&self, world: u32, source: Arc<dyn AreaSource>) {
        let old = self.inner.areas.lock().sources.insert(world, source);
        drop(old);
    }

    /// The world with index `world` unloads: frees its areas and structure starts, before its
    /// generator stops. A call that works on one ends after its step, for which this waits a moment.
    pub fn close_areas(&self, world: u32) {
        let areas = &self.inner.areas;
        let (source, entries, starts) = {
            let mut table = areas.lock();
            let source = table.sources.remove(&world);
            let entries = table.remove(|entry| entry.world == world);
            (
                source,
                entries,
                table.remove_starts(|start| start.world == world),
            )
        };
        let until = now() + UNLOAD_WAIT;
        let working = areas.end(entries);
        for ended in working.into_iter().chain(areas.end_starts(starts)) {
            let in_time = owner_wait(Wait::Receive, || match ended.try_recv() {
                Ok(()) | Err(TryRecvError::Disconnected) => Some(true),
                Err(TryRecvError::Empty) => (now() >= until).then_some(false),
            });
            if !in_time {
                log::warn!(
                    "A plugin still works on an area or a structure of a world that unloads; the \
                     world does not wait for it any longer"
                );
                break;
            }
        }
        drop(source);
    }

    /// Lets at most `places` calls generate areas at the same time (at least one), instead of
    /// one, and as many search for structures and biomes beside the worlds. Before the first call.
    pub fn set_area_places(&self, places: usize) {
        self.inner.areas.lock().places.free = places.max(1);
        self.inner.searches.set_places(places);
    }

    /// Lets all areas together need an eighth of the server's memory `limit`, within
    /// [`MIN_MEMORY`] and [`MAX_MEMORY`]. Before the first call.
    pub fn set_area_memory(&self, limit: Option<u64>) {
        self.inner.areas.lock().max_memory = limit.map_or(MAX_MEMORY, |limit| {
            (limit / 8).clamp(MIN_MEMORY, MAX_MEMORY)
        });
    }
}

#[cfg(test)]
#[path = "areas_tests.rs"]
mod tests;
