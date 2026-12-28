//! `soulshale.worldgen`: the host side of [`soulshale_abi::worldgen`], and the plugins'
//! structure hook of a world: `STRUCTURE_GENERATE` before a structure places its part in a
//! generating chunk, with the transformers its handlers add.
//!
//! The event runs on the world generation thread that places the part, with no world in the
//! handlers' context, so their world, chunk, block and entity calls are refused instead of
//! waiting for generation. The transformers are kept per thread for the dispatch running on
//! it ([`PLACING`]).

use soulshale_abi::chunks::ChunkData;
#[allow(
    unused_imports,
    clippy::wildcard_imports,
    reason = "the generated code names the types of the definition"
)]
use soulshale_abi::worldgen::*;
use soulshale_abi::worlds::FeatureBlock;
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

soulshale_abi::soulshale_worldgen!(crate::api::generate::host_interface {
    global WorldgenGlobal, read WorldgenRead, write WorldgenWrite, host WorldgenHost;
});

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError};

use soulshale_abi::events as ev;
use soulshale_abi::status;

use crate::api::events::convert::Conv;
use crate::api::{Error, HostCall, Result};
use crate::areas::{FeatureRequest, FeatureResult, StructurePlacing};
use crate::events::bus::{self, record};
use crate::lockcheck::CheckedMutex;
use crate::user::UserData;
use crate::{Inner, Plugin, Shared};

thread_local! {
    /// The `STRUCTURE_GENERATE` dispatch running on this thread; `None` outside one.
    static PLACING: RefCell<Option<Arc<Placing>>> = const { RefCell::new(None) };
}

/// What the handlers of one dispatch did; a call handed to another thread takes it along.
#[derive(Default)]
pub(crate) struct Placing {
    added: CheckedMutex<Vec<Added>>,
    /// Whether a handler could not run ([`give_up`]).
    given_up: AtomicBool,
}

impl std::fmt::Debug for Placing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Placing")
            .field("given_up", &self.given_up)
            .finish_non_exhaustive()
    }
}

/// The dispatch of `STRUCTURE_GENERATE` running on this thread.
pub(crate) fn placing_now() -> Option<Arc<Placing>> {
    PLACING.with_borrow(Clone::clone)
}

/// Runs `f` as a part of the dispatch `placing`.
pub(crate) fn in_placing<R>(placing: Option<Arc<Placing>>, f: impl FnOnce() -> R) -> R {
    let outer = PLACING.replace(placing);
    let result = f();
    PLACING.set(outer);
    result
}

/// A handler of a structure event could not run, as its plugin's call that runs waits for this
/// chunk: the step is given up, so the part is not placed without asking the handler.
pub(crate) fn give_up() {
    PLACING.with_borrow(|placing| {
        if let Some(placing) = placing {
            placing.given_up.store(true, Ordering::Relaxed);
        }
    });
    // The load may wait on this very thread, which ran the step itself.
    soulshale_handover::waker().refuse();
}

/// Transformers one plugin added.
struct Added {
    /// First, so it is freed while `plugin` is still held.
    user: UserData,
    plugin: Arc<Plugin>,
    spec: Shared<StructureTransformer>,
}

impl WorldgenHost for HostCall<'_> {
    fn transform(&self, spec: &StructureTransformer) -> Result<()> {
        if (spec.size as usize) < size_of::<StructureTransformer>() {
            return Err(Error::invalid("the spec is too small"));
        }
        PLACING.with_borrow(|placing| match placing {
            Some(placing) => {
                placing
                    .added
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(Added {
                        user: UserData::contained(self.plugin, spec.user, spec.drop),
                        plugin: Arc::clone(self.plugin),
                        spec: Shared(*spec),
                    });
                Ok(())
            }
            None => Err(Error::new(
                status::WRONG_PHASE,
                "transformers are added by a STRUCTURE_GENERATE handler",
            )),
        })
    }

    fn area_open(&self, world: WorldHandle, spec: &AreaSpec) -> Result<u64> {
        self.inner.areas.open(self.inner, self.plugin, world, spec)
    }

    fn area_generate(&self, area: u64, max_ms: u32) -> Result<AreaProgress> {
        self.inner.areas.generate(self.plugin.abi_id, area, max_ms)
    }

    fn area_read(&self, area: u64, data: &mut ChunkData) -> Result<()> {
        if data.flags != 0 {
            return Err(Error::invalid("an area is read without flags"));
        }
        let area = self.inner.areas.finished(self.plugin.abi_id, area)?;
        // SAFETY: `data` comes from the plugin's call.
        unsafe { crate::api::chunks::read_batch(data, |read| area.read(read)) }
    }

    fn area_updates(
        &self,
        area: u64,
        x: i32,
        z: i32,
        out: &mut dyn FnMut(&AreaUpdate),
    ) -> Result<()> {
        let area = self.inner.areas.finished(self.plugin.abi_id, area)?;
        let updates = crate::areas::records(area.updates(x, z)?);
        updates.iter().for_each(out);
        Ok(())
    }

    fn area_entities(&self, area: u64, x: i32, z: i32) -> Result<Vec<u8>> {
        let area = self.inner.areas.finished(self.plugin.abi_id, area)?;
        area.entities(x, z)
    }

    fn area_release(&self, area: u64) -> Result<()> {
        self.inner.areas.release(self.plugin.abi_id, area)
    }

    fn area_feature(
        &self,
        area: u64,
        spec: &AreaFeature,
        out: &mut dyn FnMut(&FeatureBlock),
    ) -> Result<()> {
        let result = (self.inner.areas).feature(self.plugin.abi_id, area, &feature(spec)?)?;
        deliver(result, spec.block_entities_out, spec.entities_out, out)
    }

    fn structure_start(&self, world: WorldHandle, spec: &StructureSpec) -> Result<StructurePlan> {
        if (spec.size as usize) < size_of::<StructureSpec>() {
            return Err(Error::invalid("the structure spec is too small"));
        }
        if spec.flags != 0 {
            return Err(Error::invalid("unknown structure flags"));
        }
        // SAFETY: a field of the record of the plugin's call, valid for the call.
        let structure = unsafe { crate::api::record_str(spec.structure) }?;
        let (areas, chunk) = (&self.inner.areas, [spec.x, spec.z]);
        let (start, layout) = areas.lay_out(self.inner, self.plugin, world, structure, chunk)?;
        Ok(StructurePlan {
            size: soulshale_abi::size_of::<StructurePlan>(),
            flags: if layout.settles {
                structure_plan_flag::SETTLES
            } else {
                0
            },
            start,
            pieces: layout.pieces,
            min: layout.min,
            max: layout.max,
        })
    }

    fn area_structure(
        &self,
        area: u64,
        start: u64,
        spec: &AreaStructure,
        out: &mut dyn FnMut(&FeatureBlock),
    ) -> Result<()> {
        let (areas, plugin) = (&self.inner.areas, self.plugin.abi_id);
        let placing = match placing(spec) {
            Ok(placing) => placing,
            Err(e) => {
                // Every call uses the start up.
                areas.release_start(plugin, start)?;
                return Err(e);
            }
        };
        let result = areas.structure(plugin, area, start, &placing)?;
        deliver(result, spec.block_entities_out, spec.entities_out, out)
    }

    fn structure_release(&self, start: u64) -> Result<()> {
        self.inner.areas.release_start(self.plugin.abi_id, start)
    }
}

/// Gives a plugin what a feature or structure did.
fn deliver(
    result: FeatureResult,
    block_entities_out: *const soulshale_abi::ByteSink,
    entities_out: *const soulshale_abi::ByteSink,
    out: &mut dyn FnMut(&FeatureBlock),
) -> Result<()> {
    if !block_entities_out.is_null() {
        crate::api::chunks::deliver_block_entities(result.block_entities, block_entities_out)?;
    }
    if !entities_out.is_null() {
        crate::api::generate::Deliver::deliver(result.entities, entities_out)?;
    }
    for (pos, state) in result.blocks {
        out(&FeatureBlock {
            size: soulshale_abi::size_of::<FeatureBlock>(),
            pos,
            state,
        });
    }
    Ok(())
}

/// How a plugin's record wants a structure placed.
fn placing(spec: &AreaStructure) -> Result<StructurePlacing> {
    if (spec.size as usize) < size_of::<AreaStructure>() {
        return Err(Error::invalid("the structure's record is too small"));
    }
    if spec.flags & !area_feature_flag::DISCARD != 0 {
        return Err(Error::invalid("unknown structure flags"));
    }
    Ok(StructurePlacing {
        seed: spec.seed,
        offset_y: spec.offset_y,
        discard: spec.flags != 0,
    })
}

/// The feature a plugin's record asks for.
fn feature(spec: &AreaFeature) -> Result<FeatureRequest<'_>> {
    use area_feature_flag::{ANY_BIOME, DISCARD, PLACED};
    if (spec.size as usize) < size_of::<AreaFeature>() {
        return Err(Error::invalid("the feature spec is too small"));
    }
    let has = |flag| spec.flags & flag != 0;
    if has(!(PLACED | ANY_BIOME | DISCARD)) {
        return Err(Error::invalid("unknown feature flags"));
    }
    if has(ANY_BIOME) && !has(PLACED) {
        return Err(Error::invalid("only a placed feature has a biome rule"));
    }
    if has(PLACED) && (spec.origin.x | spec.origin.z) & 15 != 0 {
        return Err(Error::invalid(
            "a placed feature starts at the lowest X and Z of a chunk",
        ));
    }
    Ok(FeatureRequest {
        // SAFETY: a field of the record of the plugin's call, valid for the call.
        feature: unsafe { crate::api::record_str(spec.feature) }?,
        placed: has(PLACED),
        any_biome: has(ANY_BIOME),
        discard: has(DISCARD),
        origin: spec.origin,
        seed: spec.seed,
    })
}

/// A structure's part about to be placed in a generating chunk.
#[derive(Clone, Copy, Debug)]
pub struct StructurePart<'a> {
    /// The structure's key, e.g. `minecraft:village_plains`.
    pub structure: &'a str,
    /// The chunk being generated (x, z).
    pub chunk: [i32; 2],
    /// The box of the whole structure: its lowest and highest block.
    pub bounds: (BlockPos, BlockPos),
}

/// What plugins decided about a structure's part ([`StructureHook::placing`]).
#[derive(Debug)]
pub enum StructureDecision {
    /// Placed as always.
    Place,
    /// Left out of the chunk.
    Skip,
    /// Placed through these transformers.
    Transform(StructureTransformers),
    /// Not known: a handler could not run, as its plugin's call that runs waits for this chunk.
    /// The generation step has to be dropped and to run again later.
    GiveUp,
}

/// The plugins' structure hook of one world (`STRUCTURE_GENERATE`, Paper's
/// `AsyncStructureSpawnEvent`): the server's generator asks it before a structure places a
/// part.
#[derive(Debug)]
pub struct StructureHook {
    inner: Arc<Inner>,
    world: u32,
}

impl StructureHook {
    /// Whether a plugin listens now; without one every part is placed as always.
    pub fn wants(&self) -> bool {
        self.inner
            .events
            .wants(soulshale_abi::events::event::STRUCTURE_GENERATE)
    }

    /// Before a structure places its part in a chunk: what to do with it.
    pub fn placing(&self, part: &StructurePart<'_>) -> StructureDecision {
        let placing = Arc::new(Placing::default());
        let (min, max) = part.bounds;
        let world = self.world;
        // A generation job runs it, which a synchronous chunk load of the world's owner may
        // wait for: its listeners' calls on that world are generator calls.
        let fire = || {
            self.inner.fire_kind(
                soulshale_abi::events::event::STRUCTURE_GENERATE,
                None,
                false,
                &mut |c: &mut bool, conv: &mut Conv, h: bus::Handlers<'_>| {
                    record!(
                        h,
                        c,
                        ev::event::STRUCTURE_GENERATE,
                        ev::StructureGenerateEvent {
                            world: conv.world(world),
                            structure: Conv::key(part.structure),
                            chunk_x: part.chunk[0],
                            chunk_z: part.chunk[1],
                            bounds: BlockBox { min, max }
                        }
                    );
                },
            )
        };
        let cancelled = in_placing(Some(Arc::clone(&placing)), || {
            soulshale_handover::as_generator(fire)
        });
        let added =
            std::mem::take(&mut *placing.added.lock().unwrap_or_else(PoisonError::into_inner));
        if placing.given_up.load(Ordering::Relaxed) {
            return StructureDecision::GiveUp;
        }
        if cancelled {
            // Dropping releases the transformers: the part is left out.
            drop(added);
            StructureDecision::Skip
        } else if added.is_empty() {
            StructureDecision::Place
        } else {
            StructureDecision::Transform(StructureTransformers(added))
        }
    }
}

/// The transformers of one structure part, in the order they were added.
pub struct StructureTransformers(Vec<Added>);

impl std::fmt::Debug for StructureTransformers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StructureTransformers")
            .field("count", &self.0.len())
            .finish()
    }
}

impl StructureTransformers {
    /// The block state id to place at `at` instead of `state`; `world` is the block there now.
    /// The server checks the id and keeps `state` for one it does not know.
    pub fn block(&mut self, at: BlockPos, state: u32, world: u32) -> u32 {
        let mut current = state;
        for added in &self.0 {
            let Some(f) = added.spec.block else {
                continue;
            };
            let (user, mut out) = (added.user.ptr(), current);
            let s = crate::generator::generating(&added.plugin, || {
                // SAFETY: the plugin's transformer and its data, valid until `drop`; `out`
                // lives through the call.
                unsafe { f(user, at, current, world, &raw mut out) }
            });
            if s == status::OK {
                current = out;
            }
        }
        current
    }

    /// Whether the entity the part is about to add (`data`: its SNBT with `id` and `Pos`) is
    /// added; may change `data`.
    pub fn entity(&mut self, data: &mut String) -> bool {
        for added in &self.0 {
            let Some(f) = added.spec.entity else {
                continue;
            };
            let user = added.user.ptr();
            let mut keep: Bool = 1;
            let slot = crate::events::TextSlot::new();
            let s = crate::generator::generating(&added.plugin, || {
                // SAFETY: the plugin's transformer and its data, valid until `drop`; the text
                // and the out records live through the call.
                unsafe { f(user, Str::new(data.as_str()), slot.out(), &raw mut keep) }
            });
            let replaced = match slot.take() {
                Some(crate::events::NewText::Plain(t) | crate::events::NewText::Json(t)) => Some(t),
                None => None,
            };
            if s != status::OK {
                continue;
            }
            if keep == 0 {
                return false;
            }
            if let Some(new) = replaced {
                *data = new;
            }
        }
        true
    }
}

impl crate::PluginHost {
    /// The plugins' structure hook of the world with index `world` (`STRUCTURE_GENERATE`), to
    /// give its generator when it starts.
    pub fn structure_hook(&self, world: u32) -> StructureHook {
        StructureHook {
            inner: Arc::clone(&self.inner),
            world,
        }
    }
}
