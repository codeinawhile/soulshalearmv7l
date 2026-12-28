//! Bulk edits told to the plugins (`BLOCKS_EDITED`): the calls that fire it take each chunk they
//! reach as it was before, and only while a plugin listens.

use std::ops::RangeInclusive;
use std::sync::Arc;

use soulshale_base::{BlockPos, ChunkPos};
use soulshale_data::block::BlockState;
use soulshale_game::hooks::HookWorld;
use soulshale_game::level::Level;
use soulshale_plugin_host::api::chunks::ChunkCaptured;
use soulshale_plugin_host::{BlockBox, EditSource, EditedChunk};

use crate::{ChunkDataWrite, Hooks, LevelView, PluginWorld, chunk_state};

/// A writable world that tells the plugins of the bulk edits made through it.
pub trait ReportsEdits {
    /// Whether a plugin listens: only then an edit is captured and reported.
    fn reports_edits(&self) -> bool;
    /// Fires the event about `chunks`, which the call that runs changed.
    fn report_edit(&mut self, source: &EditSource<'_>, chunks: &[EditedChunk]);
}

impl ReportsEdits for PluginWorld<'_> {
    fn reports_edits(&self) -> bool {
        self.1.plugin().plugins.wants_edits()
    }

    fn report_edit(&mut self, source: &EditSource<'_>, chunks: &[EditedChunk]) {
        let hooks = Hooks::of_world(self.1.plugin(), self.1.parts().world, self.0.id());
        hooks.blocks_edited(HookWorld::of(self.0.level()), source, chunks);
    }
}

impl ReportsEdits for LevelView<'_> {
    fn reports_edits(&self) -> bool {
        self.hooks.is_some_and(|hooks| hooks.host.wants_edits())
    }

    fn report_edit(&mut self, source: &EditSource<'_>, chunks: &[EditedChunk]) {
        let (hooks, outside) = (self.hooks, self.world);
        let (Some(hooks), Ok(level)) = (hooks, self.plugin_data_level()) else {
            return;
        };
        // What the hook site holds out of the level stays readable for the handlers.
        let level = HookWorld::of(level);
        let world = HookWorld {
            player: outside.player.or(level.player),
            attributes: outside.attributes.or(level.attributes),
            ..level
        };
        hooks.blocks_edited(world, source, chunks);
    }
}

impl Hooks<'_> {
    fn blocks_edited(&self, world: HookWorld<'_>, source: &EditSource<'_>, chunks: &[EditedChunk]) {
        // Without a slot the world is no longer loaded: nobody can look at it.
        if let Some(slot) = self.slot.get() {
            self.host
                .blocks_edited(&mut self.view(world), &slot.edits, source, chunks);
        }
    }
}

/// Sets the states of a box, in array order, where chunks are loaded; how many blocks changed.
/// With `edited` it also collects the chunks that did, each captured right before its first
/// block is set.
pub(crate) fn set_box(
    level: &mut Level,
    area: BlockBox,
    states: impl Iterator<Item = Option<BlockState>>,
    flags: u32,
    edited: Option<&mut Vec<EditedChunk>>,
) -> u64 {
    let blocks = area
        .positions()
        .zip(states)
        .filter_map(|([x, y, z], state)| Some((BlockPos::new(x, y, z), state?)));
    let mut changed = 0;
    let Some(edited) = edited else {
        for (pos, state) in blocks {
            if level.is_loaded(pos) && level.set_block(pos, state, flags) {
                changed += 1;
            }
        }
        return changed;
    };
    let mut chunks = Reached::new(area);
    for (pos, state) in blocks {
        if !level.is_loaded(pos) {
            continue;
        }
        let chunk = chunks.at(level, pos);
        if level.set_block(pos, state, flags) {
            chunk.changed = true;
            changed += 1;
        }
    }
    let chunks = chunks.chunks.into_iter();
    edited.extend(chunks.flatten().filter_map(Chunk::edited));
    changed
}

/// The chunks of a box, row by row; `None` for one no block was set in so far.
struct Reached {
    chunks: Vec<Option<Chunk>>,
    /// The chunk of the first entry, and how many there are in a row.
    min: ChunkPos,
    width: usize,
    /// The Ys of the box's sections.
    heights: RangeInclusive<i32>,
}

struct Chunk {
    pos: ChunkPos,
    before: Arc<dyn ChunkCaptured>,
    /// Ascending, as the blocks of a box come by height.
    sections: Vec<i32>,
    changed: bool,
}

impl Reached {
    fn new(area: BlockBox) -> Reached {
        let chunk = |[x, y, z]: [i32; 3]| BlockPos::new(x, y, z).chunk();
        let (min, max) = (chunk(area.min), chunk(area.max));
        let count = |min: i32, max: i32| max.abs_diff(min) as usize + 1;
        let width = count(min.x, max.x);
        let mut chunks = Vec::new();
        chunks.resize_with(width * count(min.z, max.z), || None);
        Reached {
            chunks,
            min,
            width,
            heights: area.min[1] >> 4..=area.max[1] >> 4,
        }
    }

    /// The chunk of `pos`, in which a block is about to be set.
    fn at(&mut self, level: &Level, pos: BlockPos) -> &mut Chunk {
        let (at, min) = (pos.chunk(), self.min);
        let index = at.z.abs_diff(min.z) as usize * self.width + at.x.abs_diff(min.x) as usize;
        let heights = &self.heights;
        let chunk = self.chunks[index].get_or_insert_with(|| Chunk {
            pos: at,
            before: chunk_state::captured_sections(level, at, |y| heights.contains(&y)),
            sections: Vec::new(),
            changed: false,
        });
        if chunk.sections.last() != Some(&(pos.y >> 4)) {
            chunk.sections.push(pos.y >> 4);
        }
        chunk
    }
}

impl Chunk {
    fn edited(self) -> Option<EditedChunk> {
        self.changed.then_some(EditedChunk {
            x: self.pos.x,
            z: self.pos.z,
            sections: self.sections,
            before: self.before,
        })
    }
}

#[cfg(test)]
mod tests;
