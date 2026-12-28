//! Structures laid out for areas (`structure_start`, `area_structure`).
//!
//! A start is in the table from before its layout runs until it is freed, so an unloading world
//! waits for the call that works on one as for those that work on its areas.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, sync_channel};

use soulshale_abi::worldgen::area_limits;
use soulshale_abi::{BlockPos, PluginId, WorldHandle, status};

use super::{AreaSource, Areas, FeatureResult, Table, WORLD_CHUNKS, full, reason};
use crate::api::{Error, Result};
use crate::{Inner, Plugin};

/// A structure to lay out ([`AreaSource::lay_out`]).
#[derive(Clone, Copy, Debug)]
pub struct StructureRequest<'a> {
    /// Its key as the plugin gave it.
    pub structure: &'a str,
    /// The chunk (x, z) it starts in.
    pub chunk: [i32; 2],
    /// The plugin that asks.
    pub plugin: &'a str,
}

/// What a plugin learns of a structure laid out for it.
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    /// The number of its pieces.
    pub pieces: u32,
    /// Whether some of them find the ground only while they are placed.
    pub settles: bool,
    /// The lowest block of its box.
    pub min: BlockPos,
    /// The highest block of its box.
    pub max: BlockPos,
}

/// What the areas of a source place ([`Area::structure`](super::Area::structure)); its type is
/// the source's.
pub type LaidOut = Box<dyn Any + Send + Sync>;

/// How a structure is placed on an area ([`Area::structure`](super::Area::structure)).
#[derive(Clone, Copy, Debug)]
pub struct StructurePlacing {
    /// The seed of its random.
    pub seed: i64,
    /// Blocks it is moved up.
    pub offset_y: i32,
    /// The area stays as it was.
    pub discard: bool,
}

/// A start in the table.
pub(super) struct Start {
    pub(super) plugin: PluginId,
    pub(super) world: u32,
    source: Arc<dyn AreaSource>,
    /// As [`super::Entry::tables`].
    pub(super) tables: Option<i64>,
    state: State,
}

enum State {
    /// A call lays it out or places it; disconnected when it has let go of the generator.
    Working(Receiver<()>),
    Ready(LaidOut),
}

impl Areas {
    /// `structure_start`: the start's handle and what the plugin learns of it.
    pub(crate) fn lay_out(
        &self,
        inner: &Inner,
        plugin: &Plugin,
        world: WorldHandle,
        structure: &str,
        chunk: [i32; 2],
    ) -> Result<(u64, Layout)> {
        if !chunk.iter().all(|at| WORLD_CHUNKS.contains(at)) {
            return Err(Error::invalid("the chunk is outside the world"));
        }
        let source = self.source(inner, world)?;
        let own_tables = source.own_tables();
        if own_tables && crate::crash::in_plugin_call() {
            return Err(Error::new(
                status::WRONG_OWNER,
                "this world's generation calls plugins: lay its structures out on a thread of \
                 your own, not in a plugin callback",
            ));
        }
        let (ending, ended) = sync_channel(0);
        let handle = {
            let mut table = self.lock();
            table.check_open(plugin, world.index, &source)?;
            let own = table.starts.values().filter(|s| s.plugin == plugin.abi_id);
            if own.count() >= area_limits::MAX_STARTS as usize {
                return Err(full(
                    "a plugin has at most 64 open structure starts: release some",
                ));
            }
            let tables = own_tables.then(|| source.seed());
            table.check_tables(world.index, tables)?;
            table.last += 1;
            let start = Start {
                plugin: plugin.abi_id,
                world: world.index,
                source: Arc::clone(&source),
                tables,
                state: State::Working(ended),
            };
            let handle = table.last;
            table.starts.insert(handle, start);
            handle
        };
        let request = StructureRequest {
            structure,
            chunk,
            plugin: plugin.id(),
        };
        let laid = catch_unwind(AssertUnwindSafe(|| source.lay_out(&request)));
        let laid = laid.unwrap_or_else(|panic| {
            let why = reason(&*panic);
            log::error!("Laying the structure {structure} out for an area panicked: {why}");
            Err(Error::new(status::ERROR, "the structure's layout failed"))
        });
        let result = laid.and_then(|(layout, laid)| {
            let mut table = self.lock();
            if let Some(start) = table.starts.get_mut(&handle) {
                start.state = State::Ready(laid);
                return Ok((handle, layout));
            }
            drop(table);
            drop(laid);
            Err(Error::not_found(
                "the world was unloaded or the plugin disabled",
            ))
        });
        if result.is_err() {
            self.freed(handle, world.index, &*source);
        }
        drop(source);
        drop(ending);
        result
    }

    /// `area_structure`; the start is used up, whatever comes of it.
    pub(crate) fn structure(
        &self,
        plugin: PluginId,
        handle: u64,
        start: u64,
        placing: &StructurePlacing,
    ) -> Result<FeatureResult> {
        let (laid, world, source, ending) = {
            let mut table = self.lock();
            let entry = table.starts.get_mut(&start);
            let entry = entry.filter(|s| s.plugin == plugin && s.is_ready());
            let entry = entry.ok_or_else(unknown)?;
            let (ending, ended) = sync_channel(0);
            let State::Ready(laid) = std::mem::replace(&mut entry.state, State::Working(ended))
            else {
                return Err(unknown());
            };
            (laid, entry.world, Arc::clone(&entry.source), ending)
        };
        let placed = self.plan(plugin, handle, "the structure", |area, from| {
            if !Arc::ptr_eq(from, &source) {
                return Err(Error::invalid(
                    "the structure was laid out for another world",
                ));
            }
            area.structure(laid, placing)
        });
        self.freed(start, world, &*source);
        drop(source);
        drop(ending);
        placed
    }

    /// `structure_release`.
    pub(crate) fn release_start(&self, plugin: PluginId, handle: u64) -> Result<()> {
        let mut table = self.lock();
        let start = table.starts.get(&handle);
        if !start.is_some_and(|s| s.plugin == plugin && s.is_ready()) {
            return Err(unknown());
        }
        let start = table.starts.remove(&handle);
        drop(table);
        self.end_starts(start.into_iter().collect());
        Ok(())
    }

    /// Frees starts already out of the table; what the calls working on the others disconnect.
    pub(super) fn end_starts(&self, starts: Vec<Start>) -> Vec<Receiver<()>> {
        let mut working = Vec::new();
        for start in starts {
            match start.state {
                State::Working(ended) => working.push(ended),
                State::Ready(laid) => {
                    drop(laid);
                    self.closed(start.world, &*start.source);
                }
            }
        }
        working
    }

    /// The call working on a start has freed it.
    fn freed(&self, handle: u64, world: u32, source: &dyn AreaSource) {
        let start = self.lock().starts.remove(&handle);
        drop(start);
        self.closed(world, source);
    }
}

impl Start {
    fn is_ready(&self) -> bool {
        matches!(self.state, State::Ready(_))
    }
}

impl Table {
    /// Takes the starts for which `gone` says so out of the table.
    pub(super) fn remove_starts(&mut self, gone: impl Fn(&Start) -> bool) -> Vec<Start> {
        let starts = self.starts.extract_if(|_, start| gone(start));
        starts.map(|(_, start)| start).collect()
    }
}

fn unknown() -> Error {
    Error::not_found("no such structure start: it was placed, released, or its world unloaded")
}
