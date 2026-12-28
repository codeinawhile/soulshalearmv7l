//! Plugin generators: the `chunk-generator` slot filled by a plugin, the named generators
//! worlds choose (`plugin:<name>[:<id>]`) and chunk populators, as safe calls into the
//! plugins' providers ([`slots::GeneratorSpec`], [`slots::PopulatorSpec`]) on
//! [`GenChunk`] records. The server adapts them to its chunk pipeline: it fills the records'
//! arrays from its chunks and writes them back.
//!
//! A generator that fails is not called again ([`GeneratorInstance::failed`]); its world
//! generates no new chunks while the server keeps running, and it is listed in
//! [`PluginHost::generator_failures`].

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError};

use soulshale_abi::slots::{self, GenChunk, GenWorld, GeneratorSpec, PopulatorSpec, gen_step};
use soulshale_abi::{self as abi, Items, ItemsMut, status};

use crate::{Inner, Plugin, PluginHost, Shared};

type Population<'a> = (&'a [slots::GenBlockEntity], &'a mut dyn FnMut(&[u8]));

/// Receives the positions a call marks for post-processing ([`GenChunk::marks`]): the index of
/// the record and an absolute position inside its area.
pub type Marks<'a> = &'a mut dyn FnMut(usize, abi::BlockPos);

/// The world a generator or populator works for.
#[derive(Clone, Copy, Debug)]
pub struct GeneratorWorld<'a> {
    /// The dimension, e.g. `minecraft:overworld`.
    pub dimension: &'a str,
    /// The lowest block Y.
    pub min_y: i32,
    /// The height in blocks.
    pub height: u32,
    /// The seed.
    pub seed: i64,
    /// The biome names by the numeric ids the arrays hold.
    pub biomes: &'a [String],
    /// The world's name (the folder).
    pub name: &'a str,
    /// The UUID plugins know the world by; 0 where `name` is empty.
    pub uid: u128,
    /// The id the world chose the generator with (`<generator>:<id>`), empty for the slot's.
    pub id: &'a str,
}

/// The record of a world for a plugin: `biomes` the names it indexes.
fn gen_world(world: &GeneratorWorld<'_>, biomes: &[abi::Str]) -> GenWorld {
    GenWorld {
        size: abi::size_of::<GenWorld>(),
        dimension: abi::Str::new(world.dimension),
        min_y: world.min_y,
        height: world.height,
        seed: world.seed,
        name: abi::Str::new(world.name),
        generator_id: abi::Str::new(world.id),
        biomes: Items::new(biomes),
        uid: abi::Uuid::from_u128(world.uid),
    }
}

/// A generator a plugin provides: the `chunk-generator` slot's or a named one
/// (`register_generator`), which worlds choose with `generator = "plugin:<name>[:<id>]"`.
pub struct GeneratorProvider {
    host: Arc<Inner>,
    plugin: Arc<Plugin>,
    spec: Shared<GeneratorSpec>,
}

impl std::fmt::Debug for GeneratorProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GeneratorProvider")
            .field("plugin", &self.plugin.id())
            .finish_non_exhaustive()
    }
}

impl PluginHost {
    /// The generator of the plugin that fills the `chunk-generator` slot, if any; none once that
    /// plugin is removed, as for [`Self::named_generator`].
    pub fn chunk_generator(&self) -> Option<GeneratorProvider> {
        let slot = self
            .inner
            .generator
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (local, spec) = slot.as_ref()?;
        self.provider(*local, *spec)
    }

    /// The generator a plugin registered as `name`, if any; none once that plugin is removed: it
    /// generates nothing more, also when another one took its id.
    pub fn named_generator(&self, name: &str) -> Option<GeneratorProvider> {
        let named = self
            .inner
            .named_generators
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (_, local, spec) = named.iter().find(|(n, _, _)| n == name)?;
        self.provider(*local, *spec)
    }

    /// The provider of the plugin `local`, unless that is removed.
    fn provider(&self, local: u32, spec: Shared<GeneratorSpec>) -> Option<GeneratorProvider> {
        let plugin = self.inner.plugin(local)?;
        if plugin.removed.load(Ordering::Acquire) {
            return None;
        }
        Some(GeneratorProvider {
            host: Arc::clone(&self.inner),
            plugin,
            spec,
        })
    }

    /// The names of the registered generators, in registration order.
    pub fn generator_names(&self) -> Vec<String> {
        self.inner
            .named_generators
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(n, _, _)| n.clone())
            .collect()
    }

    /// The registered generators whose plugins run, by name in registration order.
    pub fn generators(&self) -> Vec<(String, GeneratorProvider)> {
        self.inner
            .named_generators
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter_map(|(name, local, spec)| {
                let provider = self.provider(*local, *spec)?;
                let runs = provider.plugin.takes_calls();
                runs.then(|| (name.clone(), provider))
            })
            .collect()
    }
}

impl GeneratorProvider {
    /// The id of the plugin that provides it.
    pub fn plugin(&self) -> &str {
        self.plugin.id()
    }

    /// The generator of a world: `None` when the plugin has none for it (the world keeps its
    /// built-in one, or does not start with a named generator); an error when the plugin
    /// fails.
    pub fn create(&self, world: &GeneratorWorld<'_>) -> Result<Option<GeneratorInstance>, String> {
        let biomes: Vec<abi::Str> = world.biomes.iter().map(|b| abi::Str::new(b)).collect();
        let info = gen_world(world, &biomes);
        let spec = self.spec;
        let mut instance = std::ptr::null_mut();
        let s = generating(&self.plugin, || {
            // SAFETY: the plugin's function and user data live as long as its library; the
            // record and output are valid for the call.
            unsafe { (spec.create)(spec.user, &raw const info, &raw mut instance) }
        });
        if s != status::OK {
            return Err(format!(
                "plugin {} could not create a generator (status {s})",
                self.plugin.id()
            ));
        }
        if instance.is_null() {
            return Ok(None);
        }
        let mut mask = slots::GenStepMask {
            size: abi::size_of::<slots::GenStepMask>(),
            built_in: 0,
            plugin: 0,
        };
        let s = generating(&self.plugin, || {
            // SAFETY: the instance comes from `create`; the record is valid for the call.
            unsafe { (spec.steps)(instance, &raw mut mask) }
        });
        // Made before the check: dropping it destroys the instance.
        let generator = GeneratorInstance {
            host: Arc::clone(&self.host),
            generator_id: world.id.to_owned(),
            plugin: Arc::clone(&self.plugin),
            spec,
            instance: crate::Shared(instance),
            dimension: world.dimension.to_owned(),
            built_in: mask.built_in,
            plugin_steps: mask.plugin,
            broken: AtomicBool::new(false),
        };
        if s != status::OK {
            return Err(format!(
                "plugin {} could not report its generator's steps (status {s})",
                self.plugin.id()
            ));
        }
        Ok(Some(generator))
    }
}

/// A plugin world generator that failed (#710): its world generates no new chunks until the
/// next start (or until the world is loaded anew); saved chunks still load.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeneratorFailure {
    /// The plugin as `/plugins` lists it: the hosted plugin the generator id names
    /// (`Iris` of `bukkit:Iris:...`), else the native plugin's name.
    pub plugin: String,
    /// The id of the native plugin that registered the generator.
    pub host: String,
    /// The world's dimension (`minecraft:overworld`).
    pub world: String,
    /// What failed and how (`a terrain step: it panicked`).
    pub what: String,
}

impl GeneratorFailure {
    /// The reason `/plugins` shows in the plugin's hover.
    pub fn reason(&self) -> String {
        format!(
            "its world generator failed in {} ({}); that world generates no new chunks until \
             the next start",
            self.world, self.what
        )
    }
}

/// The calls of a generator for an area ([`crate::areas`]), or for the tables areas share: one
/// that fails ends the areas, not the world, and none counts as a change for session recordings.
#[derive(Debug)]
pub struct ForArea {
    /// The plugin that generates the area (the first one of shared tables).
    plugin: String,
    failed: AtomicBool,
}

impl ForArea {
    /// The calls for an area of the plugin `plugin`.
    pub fn new(plugin: &str) -> Self {
        ForArea {
            plugin: plugin.to_owned(),
            failed: AtomicBool::new(false),
        }
    }

    /// Whether a call failed.
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }
}

/// The generator of one world, created by a plugin: its steps ([`slots::GenStepMask`]) and
/// [`GeneratorInstance::run`]. Dropping it destroys the plugin's instance.
pub struct GeneratorInstance {
    host: Arc<Inner>,
    /// The id the world chose it with (`<generator>:<id>`), empty for a plugin's default
    /// provider: a hosting plugin's generator names the hosted plugin first (`Iris:...`).
    generator_id: String,
    plugin: Arc<Plugin>,
    spec: Shared<GeneratorSpec>,
    instance: crate::SendPtr,
    dimension: String,
    built_in: u32,
    plugin_steps: u32,
    /// The plugin failed: it is not called again and the world generates nothing more.
    broken: AtomicBool,
}

impl std::fmt::Debug for GeneratorInstance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GeneratorInstance")
            .field("plugin", &self.plugin.id())
            .field("world", &self.dimension)
            .finish_non_exhaustive()
    }
}

impl GeneratorInstance {
    /// The id of the plugin.
    pub fn plugin(&self) -> &str {
        self.plugin.id()
    }

    /// The built-in parts the server runs ([`gen_step`] bits).
    pub fn built_in_steps(&self) -> u32 {
        self.built_in
    }

    /// The plugin's own parts ([`gen_step`] bits).
    pub fn plugin_steps(&self) -> u32 {
        self.plugin_steps
    }

    /// Whether the generator failed (its world generates no new chunks).
    pub fn failed(&self) -> bool {
        self.broken.load(Ordering::Acquire)
    }

    /// The generator failed: the world cannot be generated further without it, so it stops
    /// generating (the chunks of the failed steps are dropped, nothing incomplete is saved)
    /// while the server and the other worlds go on; the next start tries again.
    pub(crate) fn fail(&self, what: &str, s: abi::Status) {
        if self.broken.swap(true, Ordering::AcqRel) {
            return;
        }
        let how = how(s);
        log::error!(
            "The chunk generator of plugin {} failed in world {} ({what}: {how}): the world \
             generates no new chunks until the next start (the plugin's log above says why); \
             saved chunks still load and the other worlds go on",
            self.plugin.id(),
            self.dimension,
        );
        let failure = GeneratorFailure {
            plugin: self.blamed(),
            host: self.plugin.id().to_owned(),
            world: self.dimension.clone(),
            what: format!("{what}: {how}"),
        };
        self.host
            .generator_failures
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(failure);
    }

    /// A call for the world, or for `area`, failed: ends the one it was for ([`Self::fail`]).
    pub(crate) fn fail_for(&self, area: Option<&ForArea>, what: &str, s: abi::Status) {
        let Some(area) = area else {
            self.fail(what, s);
            return;
        };
        if !area.failed.swap(true, Ordering::AcqRel) {
            log::error!(
                "The chunk generator of plugin {} failed in an area plugin {} generates apart \
                 from world {} ({what}: {}): the area is lost, the world goes on",
                self.plugin.id(),
                area.plugin,
                self.dimension,
                how(s),
            );
        }
    }

    /// The plugin `/plugins` shows for this generator: the hosted plugin of the native one
    /// whose name starts the generator id, else the native plugin.
    fn blamed(&self) -> String {
        let first = self.generator_id.split(':').next().unwrap_or("");
        if !first.is_empty() {
            let hosted = self
                .host
                .hosted
                .read()
                .unwrap_or_else(PoisonError::into_inner);
            let named = hosted
                .iter()
                .filter(|(h, _)| *h == self.plugin.local)
                .flat_map(|(_, entries)| entries)
                .find(|e| e.name.eq_ignore_ascii_case(first));
            if let Some(entry) = named {
                return entry.name.clone();
            }
        }
        self.plugin.manifest.name.clone()
    }

    /// Calls the plugin's `run_step` on `records`, with post-processing sinks that go to
    /// `marks` when given; `false` when it fails or failed before (the world, or `area` when the
    /// call is for one, then generates nothing more).
    pub fn run(
        &self,
        area: Option<&ForArea>,
        step: u32,
        records: &[GenChunk],
        marks: Option<Marks<'_>>,
    ) -> bool {
        self.step(area, step, records, marks, None)
    }

    fn step(
        &self,
        area: Option<&ForArea>,
        step: u32,
        records: &[GenChunk],
        marks: Option<Marks<'_>>,
        population: Option<Population<'_>>,
    ) -> bool {
        if self.failed() || area.is_some_and(ForArea::failed) {
            return false;
        }
        if area.is_none() {
            // What it generates is not Vanilla's: a change for session recordings.
            self.plugin.writes.fetch_add(1, Ordering::Relaxed);
        }
        let call = |records: &[GenChunk]| {
            let records = Items::new(records);
            // SAFETY: the instance comes from `create`, the arrays and the optional
            // synchronous sinks stay valid until the callback returns.
            unsafe {
                match (population, self.spec.populate_with_data, self.spec.populate) {
                    (Some((tiles, add)), Some(populate), _) => {
                        crate::sink::with_byte_sink(add, |sink| {
                            populate(self.instance.0, records, Items::new(tiles), sink)
                        })
                    }
                    (Some((_, add)), None, Some(populate)) => {
                        crate::sink::with_byte_sink(add, |sink| {
                            populate(self.instance.0, records, sink)
                        })
                    }
                    _ => (self.spec.run_step)(self.instance.0, step, records),
                }
            }
        };
        let s = generating(&self.plugin, || match marks {
            Some(marks) => {
                let (s, marked) = marking(records, || call(records));
                if s == status::OK {
                    for (index, pos) in marked {
                        marks(index, pos);
                    }
                }
                s
            }
            None => call(records),
        });
        if s != status::OK {
            let what = match step {
                gen_step::BIOMES => "biomes",
                gen_step::POPULATE => "populators",
                _ => "a terrain step",
            };
            self.fail_for(area, what, s);
            return false;
        }
        true
    }

    /// Whether it can make chunks apart from its world ([`slots::generator_flag::AREAS`]).
    pub fn takes_areas(&self) -> bool {
        self.spec.flags & slots::generator_flag::AREAS != 0
    }

    /// Whether the plugin says that no chunk of it reaches into another.
    pub fn chunks_stand_alone(&self) -> bool {
        self.spec.flags & slots::generator_flag::STANDALONE_CHUNKS != 0
    }

    /// Whether this generator opted into tagged block entity records in its population sink.
    pub fn population_blocks(&self) -> bool {
        self.spec.flags & slots::generator_flag::BLOCK_ENTITIES != 0
    }

    /// Only the extended callback consumes block entity inputs.
    pub fn reads_population_blocks(&self) -> bool {
        self.spec.populate_with_data.is_some()
    }

    /// Runs population once, forwarding generated entities to the batch's owner and marked
    /// positions to `marks`. An invalid entity fails generation just like a failed block
    /// callback. `area` as for [`Self::run`].
    pub fn populate(
        &self,
        area: Option<&ForArea>,
        records: &[GenChunk],
        tiles: &[slots::GenBlockEntity],
        marks: Marks<'_>,
        mut add: impl FnMut(&[u8]) -> bool,
    ) -> bool {
        if self.spec.populate.is_none() && !self.reads_population_blocks() {
            return self.run(area, gen_step::POPULATE, records, Some(marks));
        }
        let mut valid = true;
        let ok = self.step(
            area,
            gen_step::POPULATE,
            records,
            Some(marks),
            Some((tiles, &mut |bytes| valid &= add(bytes))),
        );
        if ok && !valid {
            self.fail_population(area);
        }
        ok && valid
    }

    /// Refuse a batch whose entities could not be stored with their chunks.
    pub fn fail_population(&self, area: Option<&ForArea>) {
        self.fail_for(
            area,
            "invalid population entity or destination",
            status::INVALID_ARGUMENT,
        );
    }

    /// The rules for the placed features of the built-in features step
    /// ([`slots::GenFeatureRule`]) as (placed feature key or `#tag`, scale, per-chunk factor
    /// index) triples, in order; empty when the plugin has none. An error when the plugin fails
    /// or reports an invalid record.
    pub fn feature_rules(&self) -> Result<Vec<(String, f32, Option<u32>)>, String> {
        let Some(features) = self.spec.features else {
            return Ok(Vec::new());
        };
        let mut rules: Vec<Option<(String, f32, Option<u32>)>> = Vec::new();
        let sink = abi::ListSink::<slots::GenFeatureRule> {
            size: abi::size_of::<abi::ListSink<slots::GenFeatureRule>>(),
            state: std::ptr::from_mut(&mut rules).cast(),
            push: push_feature_rule,
        };
        let s = generating(&self.plugin, || {
            // SAFETY: the instance comes from `create`; the sink and its state are valid for
            // the call.
            unsafe { features(self.instance.0, &raw const sink) }
        });
        if s != status::OK {
            return Err(format!(
                "plugin {} could not report its generator's feature rules (status {s})",
                self.plugin.id()
            ));
        }
        rules
            .into_iter()
            .map(|rule| {
                rule.ok_or_else(|| {
                    format!(
                        "plugin {} reported an invalid feature rule record",
                        self.plugin.id()
                    )
                })
            })
            .collect()
    }

    /// The rules for the carvers of the built-in carvers step ([`slots::GenCarverRule`]) as
    /// (carver key or `#tag`, scale, per-chunk factor index) triples, in order; empty when the
    /// plugin has none. An error when the plugin fails or reports an invalid record.
    pub fn carver_rules(&self) -> Result<Vec<(String, f32, Option<u32>)>, String> {
        let Some(carvers) = self.spec.carvers else {
            return Ok(Vec::new());
        };
        let mut rules: Vec<Option<(String, f32, Option<u32>)>> = Vec::new();
        let sink = abi::ListSink::<slots::GenCarverRule> {
            size: abi::size_of::<abi::ListSink<slots::GenCarverRule>>(),
            state: std::ptr::from_mut(&mut rules).cast(),
            push: push_carver_rule,
        };
        let s = self.plugin.call_provider(|| {
            // SAFETY: the instance comes from `create`; the sink and its state are valid for
            // the call.
            unsafe { carvers(self.instance.0, &raw const sink) }
        });
        if s != status::OK {
            return Err(format!(
                "plugin {} could not report its generator's carver rules (status {s})",
                self.plugin.id()
            ));
        }
        rules
            .into_iter()
            .map(|rule| {
                rule.ok_or_else(|| {
                    format!(
                        "plugin {} reported an invalid carver rule record",
                        self.plugin.id()
                    )
                })
            })
            .collect()
    }

    /// Whether the plugin computes per-chunk factors of feature rules.
    pub fn has_feature_factors(&self) -> bool {
        self.spec.feature_factors.is_some()
    }

    /// Writes the per-chunk factors of the feature rules for decorating chunk (`x`, `z`) to
    /// `out` ([`slots::GeneratorFeatureFactorsFn`]); false (and the generator, or `area` when the
    /// call is for one, failed) when the plugin fails or has failed before.
    pub fn feature_factors(&self, area: Option<&ForArea>, x: i32, z: i32, out: &mut [f32]) -> bool {
        let Some(factors) = self.spec.feature_factors else {
            return true;
        };
        if self.failed() || area.is_some_and(ForArea::failed) {
            return false;
        }
        let s = generating(&self.plugin, || {
            // SAFETY: the instance comes from `create`; the array is valid for the call.
            unsafe {
                factors(
                    self.instance.0,
                    x,
                    z,
                    ItemsMut {
                        ptr: out.as_mut_ptr(),
                        len: out.len(),
                    },
                )
            }
        });
        if s != status::OK {
            self.fail_for(area, "feature factors", s);
            return false;
        }
        true
    }

    /// Whether the plugin says which chunks its populate step has something to do for.
    pub fn has_populates(&self) -> bool {
        self.spec.populates.is_some()
    }

    /// Whether the plugin's populate step has something to do for chunk (`x`, `z`)
    /// ([`slots::GeneratorPopulatesFn`]), asked for the world or for `area`; false (and the one it
    /// was asked for failed) when the plugin fails or has failed before.
    pub fn populates(&self, area: Option<&ForArea>, x: i32, z: i32) -> bool {
        let Some(populates) = self.spec.populates else {
            return true;
        };
        if self.failed() || area.is_some_and(ForArea::failed) {
            return false;
        }
        let mut out = 1;
        let s = generating(&self.plugin, || {
            // SAFETY: the instance comes from `create`; `out` is valid for the call.
            unsafe { populates(self.instance.0, x, z, &raw mut out) }
        });
        if s != status::OK {
            self.fail_for(area, "populate question", s);
            return false;
        }
        out != 0
    }

    /// The plugin density functions that replace named density functions of the built-in
    /// parts in `world` ([`slots::GenDensity`]), each created for `world`; empty when the
    /// plugin replaces none. An error when the plugin fails, reports an invalid record or
    /// names a type no plugin registered.
    pub fn densities(
        self: &Arc<Self>,
        world: &GeneratorWorld<'_>,
    ) -> Result<Vec<crate::PluginDensity>, String> {
        let Some(densities) = self.spec.densities else {
            return Ok(Vec::new());
        };
        let mut wanted: Vec<Option<(String, String)>> = Vec::new();
        let sink = abi::ListSink::<slots::GenDensity> {
            size: abi::size_of::<abi::ListSink<slots::GenDensity>>(),
            state: std::ptr::from_mut(&mut wanted).cast(),
            push: crate::density::push_density,
        };
        let s = generating(&self.plugin, || {
            // SAFETY: the instance comes from `create`; the sink and its state are valid for
            // the call.
            unsafe { densities(self.instance.0, &raw const sink) }
        });
        if s != status::OK {
            return Err(format!(
                "plugin {} could not report its generator's density functions (status {s})",
                self.plugin.id()
            ));
        }
        let biomes: Vec<abi::Str> = world.biomes.iter().map(|b| abi::Str::new(b)).collect();
        let info = gen_world(world, &biomes);
        wanted
            .into_iter()
            .map(|entry| {
                let (target, function) = entry.ok_or_else(|| {
                    format!(
                        "plugin {} reported an invalid density function record",
                        self.plugin.id()
                    )
                })?;
                crate::PluginDensity::create(
                    &self.host,
                    Arc::downgrade(self),
                    &info,
                    target,
                    function,
                )
            })
            .collect()
    }

    /// The column the plugin starts a new world's spawn search at ([`slots::GeneratorSpawnFn`]);
    /// `None` when it has none, chooses none, fails, failed before or names a column outside
    /// the world (Vanilla's blocks -30,000,000 to 29,999,999).
    pub fn spawn(&self) -> Option<abi::BlockPos> {
        const WORLD_BLOCKS: std::ops::Range<i32> = -30_000_000..30_000_000;
        let spawn = self.spec.spawn?;
        if self.broken.load(Ordering::Acquire) {
            return None;
        }
        let mut pos = abi::BlockPos { x: 0, y: 0, z: 0 };
        let s = generating(&self.plugin, || {
            // SAFETY: the instance comes from `create`; `pos` is valid for the call.
            unsafe { spawn(self.instance.0, &raw mut pos) }
        });
        match s {
            status::OK if WORLD_BLOCKS.contains(&pos.x) && WORLD_BLOCKS.contains(&pos.z) => {
                Some(pos)
            }
            status::NOT_FOUND => None,
            _ => {
                log::warn!(
                    "Plugin {} could not choose the spawn of {} (status {s}); it is searched from chunk 0, 0",
                    self.plugin.id(),
                    self.dimension
                );
                None
            }
        }
    }

    /// Whether the plugin answers biomes at single cells ([`Self::biomes_at`]).
    pub fn has_biomes_at(&self) -> bool {
        self.spec.biomes.is_some()
    }

    /// The plugin's biomes at the block positions `positions` (lowest corners of 4×4×4
    /// cells) into `out`, which the caller pre-fills; `false` when it has none, fails or
    /// failed before. `area` as for [`Self::run`].
    pub fn biomes_at(
        &self,
        area: Option<&ForArea>,
        positions: &[abi::BlockPos],
        out: &mut [u32],
    ) -> bool {
        let Some(biomes) = self.spec.biomes else {
            return false;
        };
        if self.failed() || area.is_some_and(ForArea::failed) {
            return false;
        }
        let len = positions.len().min(out.len());
        let s = generating(&self.plugin, || {
            // SAFETY: the instance comes from `create`; the arrays are valid for the call.
            unsafe {
                biomes(
                    self.instance.0,
                    Items::new(&positions[..len]),
                    ItemsMut {
                        ptr: out.as_mut_ptr(),
                        len,
                    },
                )
            }
        });
        if s != status::OK {
            self.fail_for(area, "biomes", s);
            return false;
        }
        true
    }
}

/// How a call failed, for the log.
fn how(s: abi::Status) -> &'static str {
    if s == status::PANICKED {
        "it panicked"
    } else {
        "it returned an error"
    }
}

impl Drop for GeneratorInstance {
    fn drop(&mut self) {
        if *self.broken.get_mut() {
            // The world is gone: a new generator of it starts without the failure.
            let world = &self.dimension;
            self.host
                .generator_failures
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .retain(|f| f.world != *world);
        }
        let destroy = self.spec.destroy;
        generating(&self.plugin, || {
            // SAFETY: the instance comes from `create` and is destroyed once.
            unsafe { destroy(self.instance.0) };
            status::OK
        });
    }
}

/// The failure of a missing generator ([`PluginHost::missing_generator`]), listed until this
/// is dropped (its world is gone).
#[derive(Debug)]
pub struct MissingGeneratorGuard {
    host: Arc<Inner>,
    world: String,
}

impl Drop for MissingGeneratorGuard {
    fn drop(&mut self) {
        let world = &self.world;
        self.host
            .generator_failures
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|f| f.world != *world);
    }
}

impl PluginHost {
    /// Lists the plugin generator `generator` (`<name>:<id>`) of the existing world
    /// `dimension` as failed because it is not there (its plugin did not load, or created
    /// none): the server loads the world's saved chunks but generates none. `what` says why it
    /// is missing; the failure is listed until the guard is dropped.
    pub fn missing_generator(
        &self,
        dimension: &str,
        generator: &str,
        what: String,
    ) -> MissingGeneratorGuard {
        let mut parts = generator.split(':');
        let host = parts.next().unwrap_or_default().to_owned();
        let plugin = parts
            .next()
            .filter(|p| !p.is_empty())
            .map_or_else(|| host.clone(), str::to_owned);
        self.inner
            .generator_failures
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(GeneratorFailure {
                plugin,
                host,
                world: dimension.to_owned(),
                what,
            });
        MissingGeneratorGuard {
            host: Arc::clone(&self.inner),
            world: dimension.to_owned(),
        }
    }

    /// The plugin world generators that failed and whose worlds are still loaded, in the
    /// order they failed.
    pub fn generator_failures(&self) -> Vec<GeneratorFailure> {
        self.inner
            .generator_failures
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// A chunk populator of a plugin ([`PopulatorSpec`]): runs on generated chunks
/// after a stage of a world's generation. Thread-safe by the provider's contract.
pub struct PluginPopulator {
    plugin: Arc<Plugin>,
    spec: Shared<PopulatorSpec>,
}

impl std::fmt::Debug for PluginPopulator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginPopulator")
            .field("plugin", &self.plugin.id())
            .field("stage", &self.spec.stage)
            .finish_non_exhaustive()
    }
}

impl PluginHost {
    /// The chunk populators in registration order.
    pub fn chunk_populators(&self) -> Vec<PluginPopulator> {
        self.inner
            .populators
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter_map(|&(local, spec)| {
                Some(PluginPopulator {
                    plugin: self.inner.plugin(local)?,
                    spec,
                })
            })
            .collect()
    }
}

impl PluginPopulator {
    /// The stage it runs after ([`slots::gen_stage`]).
    pub fn stage(&self) -> u32 {
        self.spec.stage
    }

    /// The plugin's id.
    pub fn plugin(&self) -> &str {
        self.plugin.id()
    }

    /// Whether it runs in `world` ([`PopulatorSpec::applies`]). Not when the plugin fails to
    /// answer: a populator must not write into a world it may not be meant for.
    pub fn applies(&self, world: &GeneratorWorld<'_>) -> bool {
        let Some(applies) = self.spec.applies else {
            return true;
        };
        let info = gen_world(world, &[]);
        let mut runs: u32 = 1;
        let user = self.spec.user;
        let answered = soulshale_handover::as_generator(|| {
            self.plugin.call_populator(|| {
                // SAFETY: the plugin's function and user data live as long as its library; `info`
                // and `runs` are valid for the call.
                unsafe { applies(user, &raw const info, &raw mut runs) }
            })
        });
        if answered != status::OK {
            log::warn!(
                "Plugin {} failed to say whether its chunk populator runs in {}: it does not",
                self.plugin.id(),
                world.dimension
            );
            return false;
        }
        runs != 0
    }

    /// Populates chunks: `chunks` holds per chunk its position (x, z) and its block state ids
    /// (`((y - min_y) * 16 + z) * 16 + x`), changed in place. Returns `false` when the plugin
    /// failed or is disabled (the chunks keep what it wrote before). `for_area`: the chunks are
    /// an area's ([`crate::areas`]), not the world's.
    pub fn populate(
        &self,
        world: &GeneratorWorld<'_>,
        chunks: &mut [([i32; 2], Vec<u32>)],
        for_area: bool,
    ) -> bool {
        if chunks.is_empty() {
            return true;
        }
        if !for_area {
            // What it writes is not Vanilla's: a change for session recordings.
            self.plugin.writes.fetch_add(1, Ordering::Relaxed);
        }
        let info = gen_world(world, &[]);
        let records: Vec<GenChunk> = chunks
            .iter_mut()
            .map(|([x, z], blocks)| GenChunk {
                size: abi::size_of::<GenChunk>(),
                x: *x,
                z: *z,
                radius: 0,
                min_y: world.min_y,
                height: world.height,
                blocks: ItemsMut {
                    ptr: blocks.as_mut_ptr(),
                    len: blocks.len(),
                },
                biomes: ItemsMut {
                    ptr: std::ptr::null_mut(),
                    len: 0,
                },
                structures: Items::EMPTY,
            })
            .collect();
        let spec = &self.spec;
        let call = || {
            // SAFETY: the plugin's function and user data live as long as its library; the
            // records and arrays are valid for the call.
            unsafe { (spec.populate)(spec.user, &raw const info, Items::new(&records)) }
        };
        let s = soulshale_handover::as_generator(|| {
            if for_area {
                self.plugin.call_for_area("a chunk populator", call)
            } else {
                self.plugin.call_populator(call)
            }
        });
        s == status::OK
    }
}

/// The push function of the sink a generator's `features` callback writes to: copies each
/// record into the `Vec` behind `state` (`None` for a record too small or not UTF-8).
unsafe extern "C" fn push_feature_rule(
    state: *mut std::ffi::c_void,
    item: *const slots::GenFeatureRule,
) {
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: the host passes its own `Vec` as state for the call.
        let Some(out) = (unsafe {
            state
                .cast::<Vec<Option<(String, f32, Option<u32>)>>>()
                .as_mut()
        }) else {
            return;
        };
        // Records of plugins built before `factor` end before it.
        // SAFETY: the plugin passes a record valid for the call, or null.
        let rule = unsafe { item.as_ref() }
            .filter(|r| r.size as usize >= std::mem::offset_of!(slots::GenFeatureRule, factor))
            .and_then(|r| {
                // SAFETY: the record's string is valid for the call.
                let feature = unsafe { r.feature.to_str()? };
                let factor = if r.size as usize >= size_of::<slots::GenFeatureRule>() {
                    r.factor.checked_sub(1)
                } else {
                    None
                };
                Some((feature.to_owned(), r.scale, factor))
            });
        out.push(rule);
    });
}

/// The push function of the sink a generator's `carvers` callback writes to: copies each
/// record into the `Vec` behind `state` (`None` for a record too small or not UTF-8).
unsafe extern "C" fn push_carver_rule(
    state: *mut std::ffi::c_void,
    item: *const slots::GenCarverRule,
) {
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: the host passes its own `Vec` as state for the call.
        let Some(out) = (unsafe {
            state
                .cast::<Vec<Option<(String, f32, Option<u32>)>>>()
                .as_mut()
        }) else {
            return;
        };
        // SAFETY: the plugin passes a record valid for the call, or null.
        let rule = unsafe { item.as_ref() }
            .filter(|r| r.size as usize >= size_of::<slots::GenCarverRule>())
            .and_then(|r| {
                // SAFETY: the record's string is valid for the call.
                let carver = unsafe { r.carver.to_str()? };
                Some((carver.to_owned(), r.scale, r.factor.checked_sub(1)))
            });
        out.push(rule);
    });
}

/// The generator call running on a thread that takes post-processing marks
/// ([`mark_post_processing`]).
struct MarkingCall {
    /// The address of its first record.
    start: usize,
    /// Its number of records.
    len: usize,
    /// The marked positions with the index of their record.
    marked: Vec<(usize, abi::BlockPos)>,
}

thread_local! {
    /// The call of [`marking`] that runs on this thread.
    static MARKING: RefCell<Option<MarkingCall>> = const { RefCell::new(None) };
}

/// Runs the plugin's `call` on `records`, taking the positions it marks for post-processing:
/// its status and the marked positions with the index of their record.
fn marking(
    records: &[GenChunk],
    call: impl FnOnce() -> abi::Status,
) -> (abi::Status, Vec<(usize, abi::BlockPos)>) {
    let outer = MARKING.replace(Some(MarkingCall {
        start: records.as_ptr().addr(),
        len: records.len(),
        marked: Vec::new(),
    }));
    let s = call();
    let marked = MARKING.replace(outer).map_or_default(|c| c.marked);
    (s, marked)
}

/// Calls a plugin's generation code as a generator thread: a synchronous chunk load of the
/// world it generates for declines its calls on that world instead of waiting for it
/// ([`soulshale_handover::as_generator`]).
pub(crate) fn generating(plugin: &Plugin, f: impl FnOnce() -> abi::Status) -> abi::Status {
    soulshale_handover::as_generator(|| plugin.call_provider(f))
}

/// `soulshale.slots.mark_post_processing`: adds the `positions` inside the area of `chunk`, a
/// record of the call running on this thread, to its marks.
pub(crate) fn mark_post_processing(
    chunk: &GenChunk,
    positions: &[abi::BlockPos],
) -> crate::api::Result<()> {
    use crate::api::Error;
    MARKING.with_borrow_mut(|call| {
        let Some(call) = call else {
            return Err(Error::new(
                status::WRONG_PHASE,
                "no generator call that takes marks runs on this thread",
            ));
        };
        let offset = std::ptr::from_ref(chunk).addr().wrapping_sub(call.start);
        let index = offset / size_of::<GenChunk>();
        if index >= call.len || !offset.is_multiple_of(size_of::<GenChunk>()) {
            return Err(Error::invalid("the record is not one of the running call"));
        }
        call.marked.extend(
            positions
                .iter()
                .filter(|&&pos| in_area(chunk, pos))
                .map(|&pos| (index, pos)),
        );
        Ok(())
    })
}

/// Whether `pos` lies in the area of `record`: its chunks around the centre and its height.
fn in_area(record: &GenChunk, pos: abi::BlockPos) -> bool {
    (pos.x >> 4).abs_diff(record.x) <= record.radius
        && (pos.z >> 4).abs_diff(record.z) <= record.radius
        && pos.y >= record.min_y
        && pos.y.abs_diff(record.min_y) < record.height
}

/// Whether `name` can name a generator: 1 to 64 letters, digits, `_`, `-` and `.`.
pub(crate) fn valid_generator_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

#[cfg(test)]
mod tests {
    use std::ffi::c_void;

    use soulshale_abi::Status;
    use soulshale_abi::slots::gen_stage;

    use super::*;

    #[test]
    fn marks_reach_their_record_only_inside_its_area_during_the_call() {
        let record = |x, radius| GenChunk {
            size: abi::size_of::<GenChunk>(),
            x,
            z: 0,
            radius,
            min_y: -64,
            height: 384,
            blocks: ItemsMut {
                ptr: std::ptr::null_mut(),
                len: 0,
            },
            biomes: ItemsMut {
                ptr: std::ptr::null_mut(),
                len: 0,
            },
            structures: Items::EMPTY,
        };
        let records = [record(0, 0), record(3, 1)];
        let at = |x, y, z| abi::BlockPos { x, y, z };
        assert!(mark_post_processing(&records[0], &[at(0, 0, 0)]).is_err());
        let (s, marked) = marking(&records, || {
            let first = [at(0, -64, 0), at(15, 319, 15), at(16, 0, 0), at(0, 320, 0)];
            let second = [at(32, 0, 0), at(79, 0, -16), at(80, 0, 0), at(40, -65, 0)];
            let ok = mark_post_processing(&records[0], &first).is_ok()
                && mark_post_processing(&records[1], &second).is_ok()
                && mark_post_processing(&record(0, 0), &first).is_err();
            if ok { status::OK } else { status::ERROR }
        });
        assert_eq!(s, status::OK);
        let marked: Vec<_> = marked.iter().map(|(i, p)| (*i, p.x, p.y)).collect();
        assert_eq!(marked, [(0, 0, -64), (0, 15, 319), (1, 32, 0), (1, 79, 0)]);
        assert!(mark_post_processing(&records[0], &[at(0, 0, 0)]).is_err());
    }

    /// A populator from before `applies` runs in every world, one that fails to answer in none.
    #[test]
    fn a_populator_runs_where_it_applies() {
        unsafe extern "C" fn fails(_: *mut c_void, _: *const GenWorld, _: *mut u32) -> Status {
            status::ERROR
        }

        unsafe extern "C" fn populate(
            _: *mut c_void,
            _: *const GenWorld,
            _: Items<GenChunk>,
        ) -> Status {
            status::OK
        }

        /// [`PopulatorSpec`] before 1.19.
        #[repr(C)]
        struct Shorter {
            size: u32,
            stage: u32,
            user: *mut c_void,
            populate: slots::PopulateFn,
        }

        let shorter = Shorter {
            size: abi::size_of::<Shorter>(),
            stage: gen_stage::AFTER_FEATURES,
            user: std::ptr::null_mut(),
            populate,
        };
        let read = |size: u32| {
            let record = Shorter { size, ..shorter };
            // SAFETY: the record has the bytes its size says; `applies` may be zero.
            unsafe {
                crate::api::generate::grown_arg::<PopulatorSpec>(
                    std::ptr::from_ref(&record).cast(),
                    std::mem::offset_of!(PopulatorSpec, applies),
                )
            }
        };
        let old = read(shorter.size).unwrap();
        assert_eq!((old.stage, old.applies.is_none()), (shorter.stage, true));
        assert!(read(shorter.size - 1).is_err());

        let host = PluginHost::empty();
        let plugin = crate::api::route::tests::plugin_named(&host, "filter", None);
        let failing = PopulatorSpec {
            applies: Some(fails),
            ..old
        };
        for spec in [old, failing] {
            host.inner.add_populator(&plugin, &spec).unwrap();
        }
        let world = GeneratorWorld {
            dimension: "minecraft:overworld",
            min_y: 0,
            height: 16,
            seed: 0,
            biomes: &[],
            name: "arena",
            uid: 7,
            id: "",
        };
        let populators = host.chunk_populators();
        let runs: Vec<_> = populators.iter().map(|p| p.applies(&world)).collect();
        assert_eq!(runs, [true, false]);
    }
}
