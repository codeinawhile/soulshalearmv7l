//! Structures on areas: laid out with a world's generator, then placed on an area of that world.

use soulshale_abi::worldgen::{self as abi, area_feature_flag, structure_plan_flag};
use soulshale_abi::worlds::FeatureBlock;
use soulshale_abi::{self, BlockBox, Str};

use super::{Area, AreaChunks, Placement, compounds};
use crate::error::Result;
use crate::raw;
use crate::world::{BlockState, World};

/// A structure laid out by [`World::structure_start`]: which pieces it has and where, but no
/// blocks yet. It is no part of the world; dropped, it is freed.
#[derive(Debug)]
pub struct StructureStart {
    handle: u64,
    bounds: BlockBox,
    pieces: u32,
    settles: bool,
    discard: bool,
}

impl StructureStart {
    /// The box around its pieces.
    pub fn bounds(&self) -> BlockBox {
        self.bounds
    }

    /// The number of its pieces.
    pub fn pieces(&self) -> u32 {
        self.pieces
    }

    /// Whether some of its pieces look for the ground only while they are placed (temples, swamp
    /// huts, igloos, shipwrecks, ocean ruins, buried treasure): the heights of
    /// [`Self::bounds`] can then differ from the placed ones, and it takes no
    /// offset.
    pub fn settles(&self) -> bool {
        self.settles
    }

    /// The chunks of its box and one more on each side, for the area it is placed on: with them it
    /// comes out as in the world. One of data packs can need more than a
    /// [copy](crate::WorldMut::copy_area) has.
    pub fn chunks(&self) -> AreaChunks {
        let BlockBox { min, max } = self.bounds;
        let (x, z) = ((min.x >> 4) - 1, (min.z >> 4) - 1);
        let side = |low: i32, high: i32| low.abs_diff((high >> 4) + 1) + 1;
        AreaChunks {
            x,
            z,
            width: side(x, max.x),
            depth: side(z, max.z),
        }
    }

    /// Leaves the area it is placed on as it was.
    #[must_use]
    pub fn discard(mut self) -> StructureStart {
        self.discard = true;
        self
    }

    /// Its handle, for the calls in [`raw::worldgen`].
    pub fn handle(&self) -> u64 {
        self.handle
    }
}

impl Drop for StructureStart {
    fn drop(&mut self) {
        let _ = raw::worldgen::structure_release(self.handle);
    }
}

impl World {
    /// Lays out any structure of the data packs, e.g. `minecraft:village_plains`, as
    /// `/place structure` does in the chunk (`x`, `z`): in every biome, and each time the same.
    /// The world does not change.
    ///
    /// It takes from under a millisecond to some, the first use of a generator and large ones of
    /// data packs more, and cannot be interrupted: call it on a thread of the plugin or in
    /// [`crate::scheduler::run_async`], never in a tick.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::UnknownKey`](crate::ErrorCode::UnknownKey) for a structure the data packs do not
    /// have. [`ErrorCode::CannotStart`](crate::ErrorCode::CannotStart) when it cannot start in this
    /// chunk; try another one. [`ErrorCode::WorldUnsupported`](crate::ErrorCode::WorldUnsupported)
    /// in a world without a built-in generator, such as a debug one, and where a plugin's
    /// generator gives biomes or heights without allowing it
    /// ([`Generator::areas`](crate::slots::Generator::areas)); with such a one
    /// [`ErrorCode::WrongOwner`](crate::ErrorCode::WrongOwner) in a callback, as for
    /// [`Area::generate`]. [`ErrorCode::Busy`](crate::ErrorCode::Busy) for more than 64 starts at
    /// once.
    pub fn structure_start(&self, structure: &str, (x, z): (i32, i32)) -> Result<StructureStart> {
        let spec = abi::StructureSpec {
            size: soulshale_abi::size_of::<abi::StructureSpec>(),
            flags: 0,
            structure: Str::new(structure),
            x,
            z,
        };
        // SAFETY: the key in the record is borrowed for the call.
        let plan = unsafe { raw::worldgen::structure_start(self.0, &spec) }?;
        Ok(StructureStart {
            handle: plan.start,
            bounds: BlockBox {
                min: plan.min,
                max: plan.max,
            },
            pieces: plan.pieces,
            settles: plan.flags & structure_plan_flag::SETTLES != 0,
            discard: false,
        })
    }
}

impl Area {
    /// Places a structure laid out in this area's world with the random of `seed`, moved up by
    /// `offset_y` blocks, on the calling thread, and gives what it placed. The area keeps it, so
    /// what is planned next sees it. The world does not change.
    ///
    /// The area must have every chunk of its box; [`StructureStart::chunks`] has the ones for the
    /// same result as in the world. What it would write beyond the area or the world's height is
    /// dropped. A moved ocean monument keeps its water up to the world's sea level.
    ///
    /// # Errors
    ///
    /// The area is unchanged after each, the start is used up.
    /// [`ErrorCode::InvalidArgument`](crate::ErrorCode::InvalidArgument) when the box is not in
    /// the area, the start is another world's, the offset moves it out of the world, or it
    /// [settles](StructureStart::settles) and has an offset.
    /// [`ErrorCode::WrongPhase`](crate::ErrorCode::WrongPhase) before the area is finished.
    /// [`ErrorCode::NotLoaded`](crate::ErrorCode::NotLoaded) when the structure reads a chunk the
    /// area does not have.
    /// [`ErrorCode::NotFound`](crate::ErrorCode::NotFound) when the world was unloaded.
    #[expect(clippy::needless_pass_by_value, reason = "a start is placed once")]
    pub fn structure(
        &mut self,
        start: StructureStart,
        seed: i64,
        offset_y: i32,
    ) -> Result<Placement> {
        let mut blocks = Vec::new();
        let (mut block_entities, mut entities) = (Vec::new(), Vec::new());
        raw::with_sink(&mut block_entities, |block_entities_out| {
            raw::with_sink(&mut entities, |entities_out| {
                let block = &mut |b: &FeatureBlock| blocks.push((b.pos, BlockState(b.state)));
                let sinks = (block_entities_out, entities_out);
                self.place(&start, (seed, offset_y), sinks, block)
            })
        })?;
        Ok(Placement {
            blocks,
            block_entities: compounds(&block_entities, "block_entities")?,
            entities: compounds(&entities, "entities")?,
        })
    }

    /// As [`Self::structure`] without the list of what it placed, for large ones (a woodland
    /// mansion has some hundred thousand blocks): [`Self::read_chunk`] and [`Self::entities`]
    /// give the area with it.
    ///
    /// # Errors
    ///
    /// As [`Self::structure`].
    #[expect(clippy::needless_pass_by_value, reason = "a start is placed once")]
    pub fn place_structure(
        &mut self,
        start: StructureStart,
        seed: i64,
        offset_y: i32,
    ) -> Result<()> {
        let nowhere = std::ptr::null();
        self.place(&start, (seed, offset_y), (nowhere, nowhere), &mut |_| {})
    }

    fn place(
        &mut self,
        start: &StructureStart,
        (seed, offset_y): (i64, i32),
        (block_entities_out, entities_out): Sinks,
        block: &mut dyn FnMut(&FeatureBlock),
    ) -> Result<()> {
        let spec = abi::AreaStructure {
            size: soulshale_abi::size_of::<abi::AreaStructure>(),
            flags: if start.discard {
                area_feature_flag::DISCARD
            } else {
                0
            },
            seed,
            offset_y,
            block_entities_out,
            entities_out,
        };
        // SAFETY: the sinks in the record are null or borrowed by the caller for the call.
        unsafe { raw::worldgen::area_structure(self.0, start.handle, &spec, block) }
    }
}

/// Where the block entities and the entities go; null to skip.
type Sinks = (
    *const soulshale_abi::ByteSink,
    *const soulshale_abi::ByteSink,
);

#[cfg(test)]
mod tests {
    use soulshale_abi::BlockPos;

    use super::*;

    #[test]
    fn its_chunks_are_those_of_the_box_and_one_around() {
        let start = std::mem::ManuallyDrop::new(StructureStart {
            handle: 0,
            bounds: BlockBox {
                min: BlockPos { x: -1, y: 0, z: 16 },
                max: BlockPos { x: 16, y: 9, z: 31 },
            },
            pieces: 1,
            settles: false,
            discard: false,
        });
        let chunks = AreaChunks {
            x: -2,
            z: 0,
            width: 5,
            depth: 3,
        };
        assert_eq!(start.chunks(), chunks);
    }
}
