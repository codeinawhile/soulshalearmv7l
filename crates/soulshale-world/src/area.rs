//! Chunks generated apart from the world: a rectangle of chunks a generator
//! ([`ChunkGenerator::detached`]) brings up to and including [`ChunkStatus::Features`], one step
//! of one chunk at a time on the caller's thread.
//!
//! A finished chunk needs those around it at earlier steps ([`ChunkStatus::requirements`]), up to
//! 11 chunks out for the structure starts. The area is swept along X: a column of chunks (one X,
//! every Z) gets its starts, and the columns behind it, each as far back as its step needs, get
//! theirs. Only the columns between the first step and the last use of a chunk are held; the
//! chunks outside the rectangle are dropped behind them, those inside keep their packed blocks.
//!
//! The order of the steps depends on nothing but the rectangle, so the same area always comes
//! out the same, however its work is cut into calls. The features run in Vanilla's order (X, then
//! Z); in the world the order depends on which chunks were asked for, so at the borders of
//! decorations the two can differ.

use std::sync::Arc;

use soulshale_base::ChunkPos;
use soulshale_chunk::slots::{ChunkGenerator, ChunkStatus, Neighbours, ProtoChunk};

/// The steps of an area in order, each with how many chunks around the rectangle take it.
const STEPS: [(ChunkStatus, i32); 5] = [
    step(ChunkStatus::StructureStarts),
    step(ChunkStatus::StructureReferences),
    step(ChunkStatus::Biomes),
    step(ChunkStatus::Terrain),
    step(ChunkStatus::Features),
];

/// How far a step reaches: the farthest chunk any step needs.
const REACH: i32 = 8;

const fn step(status: ChunkStatus) -> (ChunkStatus, i32) {
    (status, status.reach() as i32)
}

/// How many chunks around the rectangle the first step takes.
const MARGIN: i32 = STEPS[0].1;

/// How many columns behind the front the last chunk that needs a column runs its features.
const HELD: i32 = MARGIN - STEPS[4].1 + REACH;

/// The generator of an area failed: the area cannot be finished.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GeneratorFailed;

/// A rectangle of chunks on its way through the generator ([the module](self)).
pub struct ChunkArea {
    /// Dropped with the last step.
    generator: Option<Arc<dyn ChunkGenerator>>,
    /// The lowest chunk of the rectangle.
    min: ChunkPos,
    /// Chunks along X and Z.
    width: i32,
    depth: i32,
    /// The chunks of the rectangle and [`MARGIN`] around it, X outer, Z inner.
    chunks: Vec<Option<Arc<ProtoChunk>>>,
    /// The next step: the front (the column, from the lowest one of [`Self::chunks`], that gets
    /// its starts), the index into [`STEPS`] and the place in the step's column.
    front: i32,
    step: usize,
    row: i32,
    done: u32,
    total: u32,
}

impl std::fmt::Debug for ChunkArea {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChunkArea")
            .field("min", &self.min)
            .field("width", &self.width)
            .field("depth", &self.depth)
            .field("done", &self.done)
            .field("total", &self.total)
            .finish_non_exhaustive()
    }
}

impl ChunkArea {
    /// An area of `width` × `depth` chunks (at least 1 each) from `min` for `generator`, which is
    /// apart from its world. Generates nothing yet.
    pub fn new(
        generator: Arc<dyn ChunkGenerator>,
        min: ChunkPos,
        (width, depth): (u32, u32),
    ) -> Self {
        let [width, depth] = [width, depth].map(|side| side.clamp(1, 1 << 10).cast_signed());
        let total = STEPS
            .iter()
            .map(|(_, around)| ((width + 2 * around) * (depth + 2 * around)).cast_unsigned())
            .sum();
        ChunkArea {
            generator: Some(generator),
            min,
            width,
            depth,
            chunks: Vec::new(),
            front: 0,
            step: 0,
            row: 0,
            done: 0,
            total,
        }
    }

    /// The steps done and all steps; equal when the area is finished.
    pub fn progress(&self) -> (u32, u32) {
        (self.done, self.total)
    }

    /// Whether every step is done.
    pub fn finished(&self) -> bool {
        self.done == self.total
    }

    /// The chunk at `pos`, `None` outside the rectangle and before the area is finished.
    pub fn chunk(&self, pos: ChunkPos) -> Option<&ProtoChunk> {
        let (x, z) = (pos.x - self.min.x, pos.z - self.min.z);
        if !self.finished() || !(0..self.width).contains(&x) || !(0..self.depth).contains(&z) {
            return None;
        }
        self.chunks.get(self.index(x, z))?.as_deref()
    }

    /// [`Self::chunk`] to change it.
    pub fn chunk_mut(&mut self, pos: ChunkPos) -> Option<&mut ProtoChunk> {
        self.chunk(pos)?;
        let index = self.index(pos.x - self.min.x, pos.z - self.min.z);
        self.chunks[index].as_mut().map(Arc::make_mut)
    }

    /// The heap bytes of the chunks held.
    pub fn heap_bytes(&self) -> usize {
        let of = |c: &Arc<ProtoChunk>| {
            c.chunk.heap_bytes() + c.stored_heap_bytes() + c.generation_heap_bytes()
        };
        self.chunks.iter().flatten().map(of).sum()
    }

    /// Runs the next step of one chunk; nothing when the area is finished. An error ends the
    /// area: its chunks are dropped and every further step fails.
    pub fn advance(&mut self) -> Result<(), GeneratorFailed> {
        if self.finished() {
            return Ok(());
        }
        let generator = self.generator.clone().ok_or(GeneratorFailed)?;
        if self.chunks.is_empty() {
            let len = (self.width + 2 * MARGIN) * (self.depth + 2 * MARGIN);
            self.chunks
                .resize_with(len.cast_unsigned() as usize, || None);
        }
        let (status, around) = STEPS[self.step];
        // Counted from the rectangle's lowest chunk.
        let x = self.front - 2 * MARGIN + around;
        let z = self.row - around;
        soulshale_base::fpenv::ensure_default();
        self.generate(&*generator, status, x, z);
        if generator.failed() {
            self.generator = None;
            self.chunks = Vec::new();
            return Err(GeneratorFailed);
        }
        if status == ChunkStatus::StructureStarts {
            self.settle(x - HELD - 1, z);
        } else if status == ChunkStatus::Features {
            // The last features that write into this chunk.
            self.pack(x - 1, z - 1);
        }
        self.done += 1;
        self.turn_to_next(around);
        Ok(())
    }

    /// Moves on to the next step after one of a step that takes `around` chunks around the
    /// rectangle.
    fn turn_to_next(&mut self, around: i32) {
        self.row += 1;
        if self.row < self.depth + 2 * around {
            return;
        }
        self.row = 0;
        if self.finished() {
            self.generator = None;
            for x in -MARGIN..self.width + MARGIN {
                for z in -MARGIN..self.depth + MARGIN {
                    self.settle(x, z);
                }
            }
            return;
        }
        loop {
            self.step += 1;
            if self.step == STEPS.len() {
                self.step = 0;
                self.front += 1;
            }
            let around = STEPS[self.step].1;
            let x = self.front - 2 * MARGIN + around;
            if (-around..self.width + around).contains(&x) {
                return;
            }
        }
    }

    /// The step to `status` of the chunk at (`x`, `z`).
    fn generate(&mut self, generator: &dyn ChunkGenerator, status: ChunkStatus, x: i32, z: i32) {
        let pos = ChunkPos::new(self.min.x + x, self.min.z + z);
        let index = self.index(x, z);
        let target = self.chunks[index].take();
        let mut target = [target.map_or_else(|| generator.new_chunk(pos), Arc::unwrap_or_clone)];
        // Moved out, not shared: the features write into them.
        let reach = status.requirement_radius().cast_signed();
        let mut around = Vec::new();
        for dx in -reach..=reach {
            for dz in -reach..=reach {
                let (x, z) = (x + dx, z + dz);
                if (-MARGIN..self.width + MARGIN).contains(&x)
                    && (-MARGIN..self.depth + MARGIN).contains(&z)
                {
                    let index = self.index(x, z);
                    around.extend(self.chunks[index].take());
                }
            }
        }
        generator.generate(status, &mut target, &mut Neighbours::new(&mut around));
        let [mut target] = target;
        target.reach(status);
        self.chunks[index] = Some(Arc::new(target));
        for chunk in around {
            let index = self.index(chunk.pos.x - self.min.x, chunk.pos.z - self.min.z);
            self.chunks[index] = Some(chunk);
        }
    }

    /// Packs the blocks of the chunk at (`x`, `z`), which no step writes into any more.
    fn pack(&mut self, x: i32, z: i32) {
        let index = self.index(x, z);
        if let Some(chunk) = &mut self.chunks[index] {
            Arc::make_mut(chunk).chunk.pack_blocks();
        }
    }

    /// No step needs the chunk at (`x`, `z`) any more: dropped outside the rectangle, else
    /// without what only the generator needs.
    fn settle(&mut self, x: i32, z: i32) {
        if x < -MARGIN {
            return;
        }
        let index = self.index(x, z);
        if !(0..self.width).contains(&x) || !(0..self.depth).contains(&z) {
            self.chunks[index] = None;
        } else if let Some(chunk) = &mut self.chunks[index] {
            let chunk = Arc::make_mut(chunk);
            chunk.chunk.pack_blocks();
            chunk.generation = None;
            chunk.noise_biomes = None;
        }
    }

    /// The place of the chunk at (`x`, `z`), counted from the rectangle's lowest, in
    /// [`Self::chunks`].
    fn index(&self, x: i32, z: i32) -> usize {
        ((x + MARGIN) * (self.depth + 2 * MARGIN) + z + MARGIN).cast_unsigned() as usize
    }
}

#[cfg(test)]
mod tests;
