//! Areas: chunks the generator of a world makes for the plugin, apart from the world, to restore
//! or preview terrain, or [copies](WorldMut::copy_area) of loaded chunks, and
//! [features](Area::feature) and [structures](Area::structure) planned on either. Nothing is
//! loaded, stored, lit or ticked for them.
//!
//! [`World::open_area`] opens one, [`Area::generate`] fills it on the calling thread in slices,
//! and its readers give what a new chunk of the world would have. An area belongs on a thread of
//! the plugin or in [`crate::scheduler::run_async`]; in a tick it costs the tick its time.
//!
//! ```no_run
//! use std::time::Duration;
//!
//! use soulshale_plugin::area::{AreaChunks, AreaOptions};
//! use soulshale_plugin::chunk::{ChunkRead, ChunkSections, ChunkWrite};
//! use soulshale_plugin::{Result, World};
//!
//! /// Restores the blocks of 4×4 chunks as they were generated; on a thread of the plugin.
//! fn restore(world: World, x: i32, z: i32) -> Result<()> {
//!     let chunks = AreaChunks { x, z, width: 4, depth: 4 };
//!     let mut area = world.open_area(chunks, AreaOptions::new())?;
//!     while !area.generate(Duration::from_millis(50))?.finished() {}
//!     let mut buf = ChunkSections::new();
//!     for (x, z) in chunks.iter() {
//!         area.read_chunk(x, z, -4..=19, ChunkRead::new().block_entities(), &mut buf)?;
//!         world.write_chunk_queued(x, z, &mut buf, ChunkWrite::new().load())?;
//!     }
//!     Ok(())
//! }
//! ```
//!
//! # Planning features
//!
//! [`Area::feature`] runs any configured or placed feature of the data packs on an area and gives
//! what it changed; the plugin decides what of it goes into the world. Features on the same area
//! see each other.
//!
//! ```no_run
//! use soulshale_plugin::area::{AreaChunks, AreaCopy, Feature};
//! use soulshale_plugin::{BlockPos, Result, WorldMut, scheduler};
//!
//! /// Plans a geode at `at`: the copy in a callback on the world, the rest on another thread.
//! fn geode(world: &WorldMut<'_>, at: BlockPos) -> Result<()> {
//!     let (x, z) = ((at.x >> 4) - 1, (at.z >> 4) - 1);
//!     let mut area = world.copy_area(AreaChunks { x, z, width: 3, depth: 3 }, AreaCopy::new())?;
//!     scheduler::run_async(move || {
//!         let geode = Feature::configured("minecraft:amethyst_geode");
//!         if let Ok(plan) = area.feature(&geode, at, 7) {
//!             println!("{} blocks", plan.blocks.len());
//!         }
//!     })?;
//!     Ok(())
//! }
//! ```
//!
//! A plan is plain data. **Place it once:** each time gives new containers with new loot and new
//! entities. **The world goes on meanwhile:** compare its blocks before writing, or a chest a
//! player placed since the copy is lost unseen.
//!
//! # Planning structures
//!
//! [`World::structure_start`] lays out any structure of the data packs, which tells where it will
//! be; [`Area::structure`] places it on an area of that world. Both belong on another thread than a
//! world's: they cannot be interrupted, and a large structure takes some ten milliseconds or more.
//!
//! ```no_run
//! use soulshale_plugin::area::AreaCopy;
//! use soulshale_plugin::{Owner, Result, World, scheduler};
//!
//! /// Plans a village that starts in the chunk (`x`, `z`), on the world's blocks as they are.
//! fn village(world: World, x: i32, z: i32) -> Result<()> {
//!     scheduler::run_async(move || {
//!         let Ok(start) = world.structure_start("minecraft:village_plains", (x, z)) else {
//!             return;
//!         };
//!         // The chunks must be loaded: here the world has them.
//!         let _ = scheduler::run_on(Owner::World(world.0), 0, move |ctx| {
//!             let mut area = ctx.world(world.0).copy_area(start.chunks(), AreaCopy::new())?;
//!             scheduler::run_async(move || {
//!                 if let Ok(plan) = area.structure(start, 7, 0) {
//!                     println!("{} blocks", plan.blocks.len());
//!                 }
//!             })?;
//!             Ok(())
//!         });
//!     })?;
//!     Ok(())
//! }
//! ```
//!
//! What holds for a feature's plan holds here too: place it once, and compare the world before
//! writing. A planned structure is none to the world: `/locate` does not find it, and nothing
//! spawns in it later (pillagers, wither skeletons). An undo removes the entities it spawned, too.
//!
//! # What an area is not
//!
//! The same area always comes out the same. Where the decorations of neighbouring chunks meet (a
//! tree over the border of two), it can differ from the world: there the order in which chunks
//! were generated decides, and the world's is not recorded. In plains that is a few blocks, in a
//! dense forest whole trees, as one that did not fit moves the next ones.
//!
//! `STRUCTURE_GENERATE` does not fire: a structure a plugin cancels or changes in the world is
//! whole and unchanged in an area.
//!
//! Containers carry their loot table, not items. Each write of them gives new loot, so restoring
//! an area refills its chests; what a container held before is lost, and an undo that puts it
//! back doubles what players took meanwhile. Spawn the [entities](Area::entities) once per write,
//! after removing those that are there: item frames and minecarts with chests carry items or loot.
//!
//! # Errors
//!
//! A code means the same in every function here, so that a plugin can tell people what to do:
//!
//! | Code | Meaning |
//! |---|---|
//! | [`Unsupported`](crate::ErrorCode::Unsupported) | the server is too old: update it |
//! | [`WorldUnsupported`](crate::ErrorCode::WorldUnsupported) | not in this world |
//! | [`NotFound`](crate::ErrorCode::NotFound) | the world, the area or the start is gone |
//! | [`UnknownKey`](crate::ErrorCode::UnknownKey) | the data packs have no such feature or structure |
//! | [`CannotStart`](crate::ErrorCode::CannotStart) | the structure cannot start in this chunk: try another |
//! | [`Limit`](crate::ErrorCode::Limit) | too much for one call, never possible: ask for less |
//! | [`Busy`](crate::ErrorCode::Busy) | too many areas or structure starts are open now, or they need too much memory, or another call works on this one: try again later |
//! | [`NotLoaded`](crate::ErrorCode::NotLoaded) | chunks or contents the call needs are not loaded or not in the area |
//! | [`WrongPhase`](crate::ErrorCode::WrongPhase) | the area is not finished |
//! | [`Other`](crate::ErrorCode::Other) | it failed |

use std::time::Duration;

mod structure;

pub use structure::StructureStart;

use soulshale_abi::worldgen::{
    self as abi, area_feature_flag, area_flag, area_limits, area_update,
};
use soulshale_abi::{self, BlockPos, Str};

use crate::chunk::{ChunkRead, ChunkSections};
use crate::error::Result;
use crate::nbt::{Compound, Nbt};
use crate::raw;
use crate::world::{BlockState, World, WorldMut};

/// The chunks of an area: `width` along X and `depth` along Z (1 to 32 each) from the chunk
/// (`x`, `z`) on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AreaChunks {
    /// The X of the lowest chunk.
    pub x: i32,
    /// The Z of the lowest chunk.
    pub z: i32,
    /// Chunks along X.
    pub width: u32,
    /// Chunks along Z.
    pub depth: u32,
}

impl AreaChunks {
    /// The chunks as (x, z).
    pub fn iter(self) -> impl Iterator<Item = (i32, i32)> {
        let zs = move |x| (0..self.depth).map(move |dz| (x, self.z.wrapping_add_unsigned(dz)));
        (0..self.width).flat_map(move |dx| zs(self.x.wrapping_add_unsigned(dx)))
    }

    fn spec(self, flags: u32, seed: i64) -> abi::AreaSpec {
        abi::AreaSpec {
            size: soulshale_abi::size_of::<abi::AreaSpec>(),
            x: self.x,
            z: self.z,
            width: self.width,
            depth: self.depth,
            flags,
            seed,
        }
    }
}

/// How an area is generated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AreaOptions {
    seed: Option<i64>,
    without_structures: bool,
}

impl AreaOptions {
    /// As the world generates: its seed, with structures if it has them.
    pub const fn new() -> AreaOptions {
        AreaOptions {
            seed: None,
            without_structures: false,
        }
    }

    /// Another seed. The first [`Area::generate`] builds its generator, which takes up to about
    /// a second and some MiB; areas of one world with the same seed share it.
    #[must_use]
    pub const fn seed(mut self, seed: i64) -> AreaOptions {
        self.seed = Some(seed);
        self
    }

    /// No structures.
    #[must_use]
    pub const fn without_structures(mut self) -> AreaOptions {
        self.without_structures = true;
        self
    }
}

/// What [`WorldMut::copy_area`] copies besides blocks and biomes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AreaCopy {
    block_entities: bool,
}

impl AreaCopy {
    /// Blocks and biomes.
    pub const fn new() -> AreaCopy {
        AreaCopy {
            block_entities: false,
        }
    }

    /// Also what containers, signs and other block entities hold now, for
    /// [`Area::read_chunk`]; [features](Area::feature) need none of it. It costs the world's owner
    /// time for each, where the rest of a copy is shared, so one copy takes at most 4096 of them.
    /// These are the real contents: written
    /// somewhere else, or back after players took them, they double the items.
    #[must_use]
    pub const fn block_entities(mut self) -> AreaCopy {
        self.block_entities = true;
        self
    }
}

/// A feature of the data packs for [`Area::feature`]: any of them, where
/// [`soulshale_plugin::Feature`](crate::Feature) is a tree-like one to grow in the world.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Feature<'a> {
    key: &'a str,
    flags: u32,
}

impl<'a> Feature<'a> {
    /// A configured feature (`minecraft:worldgen/feature`), e.g. `minecraft:amethyst_geode`: it is
    /// placed at the origin itself.
    #[must_use]
    pub const fn configured(key: &'a str) -> Feature<'a> {
        Feature { key, flags: 0 }
    }

    /// A placed feature (`minecraft:worldgen/placed_feature`), e.g. `minecraft:ore_diamond`: its
    /// placement rules (count, height, spread, biome) run from the origin, whose X and Z are the
    /// lowest of a chunk.
    #[must_use]
    pub const fn placed(key: &'a str) -> Feature<'a> {
        Feature {
            key,
            flags: area_feature_flag::PLACED,
        }
    }

    /// The biome rule accepts every biome; only a [placed](Feature::placed) feature has one.
    #[must_use]
    pub const fn any_biome(mut self) -> Feature<'a> {
        self.flags |= area_feature_flag::ANY_BIOME;
        self
    }

    /// Leaves the area as it was: the next feature does not see this one.
    #[must_use]
    pub const fn discard(mut self) -> Feature<'a> {
        self.flags |= area_feature_flag::DISCARD;
        self
    }
}

/// What a feature ([`Area::feature`]) or a structure ([`Area::structure`]) placed; empty when a
/// feature found no place.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct Placement {
    /// The blocks it changed, each once, with their states after it.
    pub blocks: Vec<(BlockPos, BlockState)>,
    /// The block entities it created or gave new data (spawners, chests with their loot table),
    /// with `id`, `x`, `y` and `z`. Those that were there before are not among them.
    pub block_entities: Vec<Compound>,
    /// The entities it added, each with its `id` and `Pos` and without a `UUID`. Mobs have their
    /// start values already.
    pub entities: Vec<Compound>,
}

/// How far an area is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AreaProgress {
    /// The steps done.
    pub done: u32,
    /// All steps, those of the chunks around the area included.
    pub total: u32,
}

impl AreaProgress {
    /// Whether the area can be read.
    pub const fn finished(self) -> bool {
        self.done == self.total
    }
}

/// What a finished chunk leaves to the live world. In the world Vanilla does it when the chunk
/// becomes live; without it a spring stays still and some fences do not connect.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct AreaUpdates {
    /// Blocks and fluids to work out from their neighbours.
    pub marks: Vec<BlockPos>,
    /// Blocks with a scheduled tick.
    pub block_ticks: Vec<BlockPos>,
    /// Fluids with a scheduled tick.
    pub fluid_ticks: Vec<BlockPos>,
}

/// Chunks generated apart from the world ([the module](self)); dropped, it is freed.
#[derive(Debug)]
pub struct Area(u64);

impl World {
    /// Opens an area for this world's generator; cheap, [`Area::generate`] does the work.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::WorldUnsupported`](crate::ErrorCode::WorldUnsupported) when the generator
    /// cannot run apart from its world: a debug world's, a plugin's that does not allow it
    /// ([`Generator::areas`](crate::slots::Generator::areas)), and any plugin's with another
    /// seed. [`ErrorCode::Limit`](crate::ErrorCode::Limit) for more than 32 chunks on a side.
    /// [`ErrorCode::Busy`](crate::ErrorCode::Busy) for more areas, chunks or other seeds than the
    /// server allows at once ([`area_limits`]): possible again once areas are dropped.
    /// [`ErrorCode::NotFound`](crate::ErrorCode::NotFound) when the world is not loaded.
    /// [`ErrorCode::InvalidArgument`](crate::ErrorCode::InvalidArgument) for no chunks or chunks
    /// outside the world.
    pub fn open_area(&self, chunks: AreaChunks, options: AreaOptions) -> Result<Area> {
        let mut flags = 0;
        if options.seed.is_some() {
            flags |= area_flag::SEED;
        }
        if options.without_structures {
            flags |= area_flag::NO_STRUCTURES;
        }
        raw::worldgen::area_open(
            self.0,
            &chunks.spec(flags, options.seed.unwrap_or_default()),
        )
        .map(Area)
    }
}

impl WorldMut<'_> {
    /// Copies loaded chunks into an area that is [finished](AreaProgress::finished) at once, to
    /// read them or plan [features](Area::feature) and [structures](Area::structure) on them on any
    /// thread. The copy shares the
    /// chunks' memory, so it costs this owner little, and later changes of the world do not reach
    /// it. Entities and scheduled ticks are not copied: [`Area::entities`] and [`Area::updates`]
    /// have only what was planned on it since.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotLoaded`](crate::ErrorCode::NotLoaded) when one of the chunks is not
    /// loaded. [`ErrorCode::Limit`](crate::ErrorCode::Limit) for more than 400 chunks, for more than
    /// 4096 block entities with [`AreaCopy::block_entities`]: copy fewer chunks at once.
    /// [`ErrorCode::Busy`](crate::ErrorCode::Busy) as [`World::open_area`].
    pub fn copy_area(&self, chunks: AreaChunks, copy: AreaCopy) -> Result<Area> {
        let flags = if copy.block_entities {
            area_flag::BLOCK_ENTITIES
        } else {
            0
        };
        raw::worldgen::area_copy(self.ctx(), self.world().0, &chunks.spec(flags, 0)).map(Area)
    }
}

impl Area {
    /// The area's handle, for the calls in [`raw::worldgen`].
    pub fn handle(&self) -> u64 {
        self.0
    }

    /// Generates for about `time` (rounded up to milliseconds, at most a second) and says how
    /// far the area is; call it until that is [finished](AreaProgress::finished).
    ///
    /// It can take up to one step longer, mostly a few milliseconds. While as many calls work
    /// as the server lets (half its chunk workers), it waits for its turn within `time`.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::WrongOwner`](crate::ErrorCode::WrongOwner) in a callback,
    /// [`crate::scheduler::run_async`] included, when the world's generation calls plugins (a
    /// plugin's generator, chunk populators): use a thread of your own there. So a WebAssembly
    /// plugin, which has none, cannot generate areas of such a world.
    /// [`ErrorCode::Other`](crate::ErrorCode::Other) once generating failed: the area stays
    /// without chunks. [`ErrorCode::NotFound`](crate::ErrorCode::NotFound) when its world was
    /// unloaded.
    pub fn generate(&mut self, time: Duration) -> Result<AreaProgress> {
        let progress = raw::worldgen::area_generate(self.0, millis(time))?;
        Ok(AreaProgress {
            done: progress.done,
            total: progress.total,
        })
    }

    /// Reads whole sections of a chunk into `out`, as
    /// [`WorldMut::read_chunk`](crate::WorldMut::read_chunk) reads a loaded one, on any thread.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::WrongPhase`](crate::ErrorCode::WrongPhase) before the area is finished,
    /// [`ErrorCode::InvalidArgument`](crate::ErrorCode::InvalidArgument) for a chunk outside the
    /// area, a section outside the world's height or [`ChunkRead::load`], which has no meaning
    /// here. [`ErrorCode::NotLoaded`](crate::ErrorCode::NotLoaded) for
    /// [`ChunkRead::block_entities`] of a copy made without [`AreaCopy::block_entities`]: no
    /// container there is known to be empty. `out` is empty after an error.
    pub fn read_chunk(
        &self,
        x: i32,
        z: i32,
        sections: impl IntoIterator<Item = i32>,
        read: ChunkRead,
        out: &mut ChunkSections,
    ) -> Result<()> {
        out.read((x, z), sections, read, |data| {
            // SAFETY: `ChunkSections` built the record from buffers it lends for the call.
            unsafe { raw::worldgen::area_read(self.0, data) }
        })
    }

    /// What the chunk (`x`, `z`) leaves to the live world; run it once its blocks and those of
    /// the chunks around it are written. Fails as [`Area::read_chunk`].
    pub fn updates(&self, x: i32, z: i32) -> Result<AreaUpdates> {
        let mut updates = AreaUpdates::default();
        raw::worldgen::area_updates(self.0, x, z, &mut |update| match update.kind {
            area_update::MARK => updates.marks.push(update.pos),
            area_update::BLOCK_TICK => updates.block_ticks.push(update.pos),
            area_update::FLUID_TICK => updates.fluid_ticks.push(update.pos),
            _ => {}
        })?;
        Ok(updates)
    }

    /// The entities generation put into the chunk (`x`, `z`), such as villagers, shulkers and
    /// item frames: each with its `id` and `Pos` and without a `UUID`. The animals a new chunk
    /// gets are not among them. Fails as [`Area::read_chunk`].
    pub fn entities(&self, x: i32, z: i32) -> Result<Vec<Compound>> {
        compounds(&raw::worldgen::area_entities(self.0, x, z)?, "entities")
    }

    /// Runs `feature` at `origin` with the random of `seed`, on the calling thread, and gives
    /// what it placed. The area keeps it, so the next feature sees it. The world does not change.
    ///
    /// The 3 × 3 chunks around the origin must be in the area: the feature writes into them (what
    /// it would write beyond is dropped, as in generation) and reads the area's other chunks up
    /// to 8 chunks away.
    ///
    /// # Errors
    ///
    /// The area is unchanged after each. [`ErrorCode::UnknownKey`](crate::ErrorCode::UnknownKey)
    /// for a feature the data packs do not have,
    /// [`ErrorCode::NotFound`](crate::ErrorCode::NotFound) when the world was unloaded.
    /// [`ErrorCode::InvalidArgument`](crate::ErrorCode::InvalidArgument) for an origin without its
    /// chunks or outside the world's height, for a [placed](Feature::placed) feature also when X
    /// or Z is not a multiple of 16, and for [`Feature::any_biome`] of a configured one.
    /// [`ErrorCode::WrongPhase`](crate::ErrorCode::WrongPhase) before the area is finished.
    /// [`ErrorCode::NotLoaded`](crate::ErrorCode::NotLoaded) when the feature reads a chunk the
    /// area does not have: a larger one helps.
    /// [`ErrorCode::WorldUnsupported`](crate::ErrorCode::WorldUnsupported) in a world without data
    /// packs. [`ErrorCode::Other`](crate::ErrorCode::Other) when its definition cannot be read or
    /// it failed.
    pub fn feature(
        &mut self,
        feature: &Feature<'_>,
        origin: BlockPos,
        seed: i64,
    ) -> Result<Placement> {
        let mut blocks = Vec::new();
        let (mut block_entities, mut entities) = (Vec::new(), Vec::new());
        raw::with_sink(&mut block_entities, |block_entities_out| {
            raw::with_sink(&mut entities, |entities_out| {
                let spec = abi::AreaFeature {
                    size: soulshale_abi::size_of::<abi::AreaFeature>(),
                    flags: feature.flags,
                    feature: Str::new(feature.key),
                    origin,
                    seed,
                    block_entities_out,
                    entities_out,
                };
                let block = &mut |b: &soulshale_abi::worlds::FeatureBlock| {
                    blocks.push((b.pos, BlockState(b.state)));
                };
                // SAFETY: every pointer in the record is borrowed for the call.
                unsafe { raw::worldgen::area_feature(self.0, &spec, block) }
            })
        })?;
        Ok(Placement {
            blocks,
            block_entities: compounds(&block_entities, "block_entities")?,
            entities: compounds(&entities, "entities")?,
        })
    }
}

/// The compounds of the list `name` in a binary compound.
fn compounds(bytes: &[u8], name: &str) -> Result<Vec<Compound>> {
    let Some(Nbt::List(list)) = Compound::from_bytes(bytes)?.remove(name) else {
        return Ok(Vec::new());
    };
    let compound = |tag| match tag {
        Nbt::Compound(compound) => Some(compound),
        _ => None,
    };
    Ok(list.into_iter().filter_map(compound).collect())
}

impl Drop for Area {
    fn drop(&mut self) {
        let _ = raw::worldgen::area_release(self.0);
    }
}

/// `time` in the milliseconds one call takes.
fn millis(time: Duration) -> u32 {
    let millis = time.as_nanos().div_ceil(1_000_000);
    u32::try_from(millis)
        .unwrap_or(u32::MAX)
        .clamp(1, area_limits::MAX_MILLIS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_and_chunks_are_as_the_host_takes_them() {
        assert_eq!(millis(Duration::ZERO), 1);
        assert_eq!(millis(Duration::from_micros(1001)), 2);
        assert_eq!(millis(Duration::from_millis(50)), 50);
        assert_eq!(millis(Duration::MAX), area_limits::MAX_MILLIS);
        let chunks = AreaChunks {
            x: -1,
            z: 4,
            width: 2,
            depth: 2,
        };
        let all: Vec<_> = chunks.iter().collect();
        assert_eq!(all, [(-1, 4), (-1, 5), (0, 4), (0, 5)]);
    }
}
