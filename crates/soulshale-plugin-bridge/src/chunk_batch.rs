//! Batch block functions for plugins: whole sections of a chunk read and written
//! as palette and indices (world editors), with biomes and block entities.

use soulshale_base::jcast;
use soulshale_platform::time::Duration;
use soulshale_plugin_host::lockcheck::CheckedMutex;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, Weak};

use soulshale_abi::chunks::SectionMask;
use soulshale_abi::{block_state, status};
use soulshale_base::{BlockMask, BlockPos, ChunkPos};
use soulshale_chunk::Chunk;
use soulshale_data::block::BlockState;
use soulshale_game::level::{Level, update};
use soulshale_nbt::Tag;
use soulshale_plugin_host::api::chunks::{self as host_chunks, ChunkRead, ChunkWrite, SectionRead};
use soulshale_plugin_host::{EditSource, EditedChunk, WorldTask};

use super::bounds::valid_chunk;
use super::bulk_edits::ReportsEdits;
use super::{PluginWorld, ReadWorld, chunk_state};
use crate::{PluginFrame, PluginPorts};
use soulshale_server_state::WorldId;

mod updates;

type Result<T> = std::result::Result<T, i32>;

/// How long a world's owner runs queued batch calls before it lets its next tick run.
const SLICE: Duration = Duration::from_millis(20);

/// The batch block calls of plugin threads, queued per world and run by the world's owner
/// between its ticks in slices of at most [`SLICE`]: an edit from many plugin threads at once
/// holds a tick back by one slice at most.
#[derive(Default)]
pub struct Queues(CheckedMutex<HashMap<u32, Arc<Queue>>>);

#[derive(Default)]
struct Queue {
    tasks: CheckedMutex<VecDeque<WorldTask>>,
    /// A drain of this queue is on its way to the world's owner.
    scheduled: AtomicBool,
}

impl Queue {
    fn pop(&self) -> Option<WorldTask> {
        self.tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
    }

    /// Drops every queued call unrun: their callers get [`status::NOT_FOUND`].
    fn abandon(&self) {
        self.tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        self.scheduled.store(false, Ordering::Release);
    }
}

/// A scheduled drain; abandons its queue when the world's owner drops it unrun (the world
/// unloaded, the server stopped).
struct Drain(Option<Arc<Queue>>);

impl Drop for Drain {
    fn drop(&mut self) {
        if let Some(queue) = self.0.take() {
            queue.abandon();
        }
    }
}

impl Queues {
    /// Queues `task` for the owner of `world`; `false` for an unknown or unloaded world.
    pub fn run(&self, frame: &Weak<dyn PluginFrame>, world: u32, task: WorldTask) -> bool {
        let queue = Arc::clone(
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(world)
                .or_default(),
        );
        queue
            .tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(task);
        if !queue.scheduled.swap(true, Ordering::AcqRel) && !schedule(frame, world, &queue) {
            queue.abandon();
            return false;
        }
        true
    }
}

/// Sends a drain of `queue` to the owner of `world`.
fn schedule(frame: &Weak<dyn PluginFrame>, world: u32, queue: &Arc<Queue>) -> bool {
    let (Some(live), Ok(id)) = (frame.upgrade(), u16::try_from(world)) else {
        return false;
    };
    let (weak, drain) = (Weak::clone(frame), Drain(Some(Arc::clone(queue))));
    live.run_in_world(WorldId(id), move |w| run_slice(w, &weak, world, drain))
}

/// Runs queued calls for one slice, then schedules the rest behind the world's next tick.
fn run_slice(
    w: &mut dyn PluginPorts,
    global: &Weak<dyn PluginFrame>,
    world: u32,
    mut drain: Drain,
) {
    let (Some(g), Some(queue)) = (global.upgrade(), drain.0.take()) else {
        return;
    };
    let start = soulshale_platform::time::now();
    while start.elapsed() < SLICE {
        if let Some(task) = queue.pop() {
            task(&mut PluginWorld(w, &*g));
            continue;
        }
        queue.scheduled.store(false, Ordering::Release);
        // A call queued between the pop and the store saw the drain still scheduled: take it.
        let empty = queue
            .tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty();
        if empty || queue.scheduled.swap(true, Ordering::AcqRel) {
            return;
        }
    }
    if !schedule(global, world, &queue) {
        queue.abandon();
    }
}

/// The chunk at `x`, `z` loaded full, loading it first with `load`; [`status::NOT_LOADED`]
/// when it is not loaded.
fn chunk(level: &mut Level, x: i32, z: i32, load: bool) -> Result<ChunkPos> {
    valid_chunk(x, z).map_err(|e| e.code)?;
    let pos = ChunkPos::new(x, z);
    if load && level.chunks.chunk(pos).is_none() {
        level.load_chunk_for_plugin(pos);
    }
    if level.chunks.chunk(pos).is_none() {
        return Err(status::NOT_LOADED);
    }
    Ok(pos)
}

thread_local! {
    /// Palette index by block state id plus one (0: not in the palette) of the section being
    /// read; cleared again after each section.
    static INDEX: RefCell<Vec<u16>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn read_chunk(w: &mut PluginWorld<'_>, read: &mut ChunkRead<'_>) -> Result<()> {
    let level = w.0.level_mut();
    let pos = chunk(level, read.x, read.z, read.load)?;
    read_sections(level, pos, read)
}

/// `chunks.read` in a read-only view (an event fired while the world ticks): a chunk that is
/// loaded reads as from its owner; one that would have to be loaded first is `WRONG_OWNER`.
pub(super) fn read_loaded(w: &impl ReadWorld, read: &mut ChunkRead<'_>) -> Result<()> {
    let level = w.level()?;
    valid_chunk(read.x, read.z).map_err(|e| e.code)?;
    let pos = ChunkPos::new(read.x, read.z);
    match level.chunks.chunk(pos) {
        Some(_) => read_sections(level, pos, read),
        None if read.load => Err(status::WRONG_OWNER),
        None => Err(status::NOT_LOADED),
    }
}

/// `chunks.write` where an event lends its level for writing (a chunk's load event): into a
/// chunk that is loaded, as from its owner. `WRONG_OWNER` where nothing is lent, and for a chunk
/// that would have to be loaded first.
pub(super) fn write_loaded<W: super::LevelWrite>(
    w: &mut W,
    write: &ChunkWrite<'_>,
    source: &EditSource<'_>,
) -> Result<u32> {
    let level = w.level_mut()?;
    valid_chunk(write.x, write.z).map_err(|e| e.code)?;
    if write.load
        && level
            .chunks
            .chunk(ChunkPos::new(write.x, write.z))
            .is_none()
    {
        return Err(status::WRONG_OWNER);
    }
    write_chunk(w, W::level_mut, write, source)
}

/// `chunks.update_blocks` on the level `w` lends for writing.
pub(super) fn update_blocks(
    w: &mut impl super::LevelWrite,
    chunk: (i32, i32),
    sections: &[SectionMask],
    flags: u32,
) -> soulshale_plugin_host::api::Result<u64> {
    update_marked(w.level_mut()?, chunk, sections, flags)
}

/// [`update_blocks`] on the level.
fn update_marked(
    level: &mut Level,
    chunk: (i32, i32),
    sections: &[SectionMask],
    flags: u32,
) -> soulshale_plugin_host::api::Result<u64> {
    // SAFETY: the records come from the plugin's call, their pointers valid for it.
    let marked: Vec<_> = unsafe { host_chunks::marked_blocks(sections, flags) }?
        .into_iter()
        .map(|(y, words)| (y, BlockMask::from_words(words)))
        .collect();
    Ok(updates::update_blocks(level, chunk, &marked, flags)?)
}

/// Fills a batch read from the loaded chunk at `pos`.
pub(super) fn read_sections(level: &Level, pos: ChunkPos, read: &mut ChunkRead<'_>) -> Result<()> {
    let proto = level.chunks.chunk(pos).ok_or(status::NOT_LOADED)?;
    read_blocks(&proto.chunk, &mut read.sections)?;
    if let Some(out) = &mut read.block_entities {
        let mut positions: Vec<BlockPos> =
            level.block_entities.in_chunk(pos).map(|(p, _)| p).collect();
        positions.extend(proto.block_entities.iter().map(|d| d.pos));
        positions.sort_unstable_by_key(|p| (p.y, p.z, p.x));
        positions.dedup();
        out.extend(
            positions
                .into_iter()
                .filter_map(|p| level.block_entity_nbt(p)),
        );
    }
    Ok(())
}

/// Writes `states` as palette (in the order they first appear) and indices of `section`; the
/// palette's length.
fn index_states(states: &[u16; 4096], section: &mut SectionRead<'_>) -> u32 {
    let mut len = 0u32;
    INDEX.with_borrow_mut(|lookup| {
        if lookup.is_empty() {
            lookup.resize(usize::from(u16::MAX) + 1, 0);
        }
        for (i, &state) in states.iter().enumerate() {
            let slot = &mut lookup[usize::from(state)];
            if *slot == 0 {
                section.palette[len as usize] = u32::from(state);
                len += 1;
                *slot = len as u16;
            }
            section.indices[i] = *slot - 1;
        }
        for &state in &section.palette[..len as usize] {
            lookup[state as usize] = 0;
        }
    });
    len
}

/// Fills the sections of a batch read with the blocks and biomes of `chunk`;
/// [`status::INVALID_ARGUMENT`] for one outside its height.
pub(super) fn read_blocks(chunk: &Chunk, sections: &mut [SectionRead<'_>]) -> Result<()> {
    let min = chunk.min_section();
    let count = chunk.section_count();
    let mut states = [0u16; 4096];
    for section in sections {
        let index = usize::try_from(section.y - min)
            .ok()
            .filter(|&i| i < count)
            .ok_or(status::INVALID_ARGUMENT)?;
        let blocks = chunk.section_blocks(index);
        section.palette_len = if let Some(state) = blocks.single() {
            section.palette[0] = u32::from(state);
            section.indices.fill(0);
            1
        } else {
            blocks.copy_to(&mut states);
            index_states(&states, section)
        };
        if let Some(biomes) = section.biomes.as_deref_mut() {
            let cells = &chunk.biome_sections()[index];
            let blocks = biomes.len() == 4096;
            for (i, biome) in biomes.iter_mut().enumerate() {
                // A 4³ cell of the API gives the biome of its first block (biomes are kept per
                // block since 26.4).
                let (x, y, z) = if blocks {
                    ((i & 15) as u32, (i >> 8) as u32, ((i >> 4) & 15) as u32)
                } else {
                    let i = i as u32;
                    ((i & 3) << 2, (i >> 4) << 2, ((i >> 2) & 3) << 2)
                };
                *biome = u32::from(cells.biome(x, y, z));
            }
        }
    }
    Ok(())
}

/// Writes a chunk of the world `w`, whose level is `level`, and tells the plugins that listen.
pub(super) fn write_chunk<W: ReportsEdits>(
    w: &mut W,
    level: impl Fn(&mut W) -> Result<&mut Level>,
    write: &ChunkWrite<'_>,
    source: &EditSource<'_>,
) -> Result<u32> {
    let reports = w.reports_edits();
    let level = level(w)?;
    let biome_count = level.climate().map_or(0, |c| c.biomes.all().len());
    if !reports {
        return write_sections(level, write, biome_count);
    }
    let (result, edited) = write_reported(level, write, biome_count);
    if let Some(edited) = edited {
        w.report_edit(source, &[edited]);
    }
    result
}

/// [`write_chunk`] on the level, whose biomes have the ids below `biome_count`.
fn write_sections(level: &mut Level, write: &ChunkWrite<'_>, biome_count: usize) -> Result<u32> {
    let target = check_write(level, write, biome_count)?;
    // Nobody asks: whether block entity data differs is not looked at.
    apply_write(level, write, &target, &mut true)
}

/// [`write_sections`] with the chunk as it was, if the call changed something in it, also when
/// it then failed.
pub(super) fn write_reported(
    level: &mut Level,
    write: &ChunkWrite<'_>,
    biome_count: usize,
) -> (Result<u32>, Option<EditedChunk>) {
    let target = match check_write(level, write, biome_count) {
        Ok(target) => target,
        Err(e) => return (Err(e), None),
    };
    let sections = target.sections(write);
    let before =
        chunk_state::captured_sections(level, target.pos, |y| sections.binary_search(&y).is_ok());
    let mut changed = false;
    let result = apply_write(level, write, &target, &mut changed);
    let edited = changed.then(|| EditedChunk {
        x: target.pos.x,
        z: target.pos.z,
        sections,
        before,
    });
    (result, edited)
}

/// The chunk a checked batch write goes to.
struct WriteTarget {
    pos: ChunkPos,
    /// The Ys of its sections.
    heights: Range<i32>,
    /// The index in the chunk of each section of the write.
    indices: Vec<usize>,
}

impl WriteTarget {
    /// The Ys of the sections `write` has blocks, biomes or block entity data for, ascending.
    fn sections(&self, write: &ChunkWrite<'_>) -> Vec<i32> {
        let sections = write
            .sections
            .iter()
            .filter(|s| s.indices.is_some() || s.biomes.is_some())
            .map(|s| s.y);
        let block_entities = write
            .block_entities
            .iter()
            .filter_map(position)
            .filter(|p| p.chunk() == self.pos && self.heights.contains(&(p.y >> 4)))
            .map(|p| p.y >> 4);
        let mut all: Vec<i32> = sections.chain(block_entities).collect();
        all.sort_unstable();
        all.dedup();
        all
    }
}

/// Checks a batch write whole and loads its chunk if it asks for it; nothing is written.
fn check_write(
    level: &mut Level,
    write: &ChunkWrite<'_>,
    biome_count: usize,
) -> Result<WriteTarget> {
    let pos = chunk(level, write.x, write.z, write.load)?;
    let (min, count) = {
        let chunk = &level.chunks.chunk(pos).ok_or(status::NOT_LOADED)?.chunk;
        (chunk.min_section(), chunk.section_count())
    };
    let heights = min..min + jcast::len(count);
    let mut indices = Vec::with_capacity(write.sections.len());
    for section in &write.sections {
        let index = usize::try_from(section.y - min)
            .ok()
            .filter(|&i| i < count)
            .ok_or(status::INVALID_ARGUMENT)?;
        let block_ok = |&s: &u32| {
            s == block_state::NONE || u16::try_from(s).is_ok_and(|s| BlockState(s).is_valid())
        };
        let biome_ok = |&b: &u32| b == u32::MAX || (b as usize) < biome_count;
        if !section.palette.iter().all(block_ok)
            || !section.biomes.is_none_or(|b| b.iter().all(biome_ok))
        {
            return Err(status::INVALID_ARGUMENT);
        }
        indices.push(index);
    }
    if write.replace_block_entities
        && !write.block_entities.iter().all(|nbt| {
            position(nbt).is_some_and(|p| p.chunk() == pos && heights.contains(&(p.y >> 4)))
        })
    {
        return Err(status::INVALID_ARGUMENT);
    }
    Ok(WriteTarget {
        pos,
        heights,
        indices,
    })
}

/// Writes what [`check_write`] checked; how many blocks changed. Sets `any` once something
/// changed; when it is set from the start, block entity data is not compared for it.
fn apply_write(
    level: &mut Level,
    write: &ChunkWrite<'_>,
    target: &WriteTarget,
    any: &mut bool,
) -> Result<u32> {
    let pos = target.pos;
    let mut changed = 0usize;
    for section in &write.sections {
        let Some(ids) = section.indices else {
            continue;
        };
        let palette = section.palette;
        let state = |i: usize| {
            let s = palette[usize::from(ids[i])];
            (s != block_state::NONE).then_some(s as u16)
        };
        if write.update {
            for i in 0..4096 {
                let Some(s) = state(i) else {
                    continue;
                };
                let at = BlockPos::new(
                    (pos.x << 4) | jcast::len(i & 15),
                    (section.y << 4) | jcast::len(i >> 8),
                    (pos.z << 4) | jcast::len((i >> 4) & 15),
                );
                if level.set_block(at, BlockState(s), update::ALL) {
                    changed += 1;
                }
            }
            *any |= changed > 0;
        } else {
            changed += level
                .set_section_blocks(pos, section.y, state)
                .ok_or(status::NOT_LOADED)?;
            *any |= changed > 0;
        }
    }
    if write.sections.iter().any(|s| s.biomes.is_some()) {
        let biomes_changed = level
            .chunks
            .modify_chunk(pos, |proto| {
                let mut any = false;
                for (section, &index) in write.sections.iter().zip(&target.indices) {
                    let Some(biomes) = section.biomes else {
                        continue;
                    };
                    let blocks = proto.chunk.biomes_mut(index);
                    if biomes.len() == 4096 {
                        for (i, &b) in biomes.iter().enumerate() {
                            if b != u32::MAX {
                                let at = ((i & 15) as u32, (i >> 8) as u32, ((i >> 4) & 15) as u32);
                                any |= blocks.set_at(at.0, at.1, at.2, b as u16) != b as u16;
                            }
                        }
                        continue;
                    }
                    let mut cells = [None; 64];
                    for (cell, &b) in cells.iter_mut().zip(biomes) {
                        *cell = (b != u32::MAX).then_some(b as u16);
                    }
                    any |= blocks.set_cells(&cells);
                }
                any
            })
            .ok_or(status::NOT_LOADED)?;
        if biomes_changed {
            *any = true;
            soulshale_command_exec::resend_biomes(level, &[pos]);
        }
    }
    for nbt in &write.block_entities {
        let Some(at) = position(nbt).filter(|p| p.chunk() == pos) else {
            continue;
        };
        let own = soulshale_plugin_host::api::calling_sandboxed()
            .then(|| super::items::own_commands(nbt.clone()));
        let nbt = own.as_ref().unwrap_or(nbt);
        if write.replace_block_entities {
            let old = (!*any).then(|| level.block_entity_nbt(at));
            // Refused only where the new block has no block entity: its data goes nowhere.
            level.load_block_entity_nbt_paper(at, nbt);
            *any |= old.is_some_and(|old| old != level.block_entity_nbt(at));
            continue;
        }
        match super::block_spawn::merge_into(level, at, nbt) {
            Ok(changed) => *any |= changed,
            Err(status::NOT_FOUND) => {}
            Err(s) => return Err(s),
        }
    }
    Ok(u32::try_from(changed).unwrap_or(u32::MAX))
}

/// The absolute position in block entity data.
fn position(nbt: &soulshale_nbt::Compound) -> Option<BlockPos> {
    let int = |key: &str| match nbt.get(key) {
        Some(Tag::Int(v)) => Some(*v),
        _ => None,
    };
    Some(BlockPos::new(int("x")?, int("y")?, int("z")?))
}

#[cfg(test)]
pub(crate) mod sdk_tests;
#[cfg(test)]
pub(super) mod tests;
