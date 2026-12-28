//! Bulk edits: naming one's own ([`EditSource`], with [`ChunkWrite::source`] and
//! [`WorldMut::set_blocks_as`]) and hearing of those of every plugin
//! ([`BlocksEdited`](crate::event::BlocksEdited)).
//!
//! ```no_run
//! use soulshale_plugin::chunk::{ChunkRead, ChunkSections};
//! use soulshale_plugin::event::BlocksEditedEvent;
//! use soulshale_plugin::{ChunkCapture, Ctx, Result};
//!
//! /// Reads the few sections of a small edit at once and keeps the chunks of a large one, to
//! /// read them on another thread.
//! fn log_edit(
//!     ctx: &Ctx<'_>,
//!     event: &BlocksEditedEvent<'_>,
//!     buf: &mut ChunkSections,
//! ) -> Result<Vec<ChunkCapture>> {
//!     if let [only] = &event.edited().collect::<Vec<_>>()[..] {
//!         let sections = || only.sections().iter().copied();
//!         only.before().read(sections(), ChunkRead::new(), buf)?;
//!         let mut now = ChunkSections::new();
//!         let world = ctx.world(event.world());
//!         world.read_chunk(only.x(), only.z(), sections(), ChunkRead::new(), &mut now)?;
//!         return Ok(Vec::new());
//!     }
//!     event.edited().map(|chunk| chunk.before().share()).collect()
//! }
//! ```

use std::marker::PhantomData;

use soulshale_abi::events::edit_cause;
use soulshale_abi::{self as abi, Uuid};

#[allow(unused_imports, reason = "for the documentation")]
use crate::chunk::ChunkWrite;
use crate::chunk::{ChunkRead, ChunkSections};
use crate::error::Result;
use crate::event::BlocksEditedEvent;
use crate::raw;
use crate::world::{ChunkCapture, WorldMut};

/// Who and what is behind a bulk edit, for the plugins that hear of it, such as a block log.
/// The server passes it on and keeps nothing of it.
#[derive(Clone, Copy, Debug)]
pub struct EditSource<'a> {
    cause: u32,
    id: Uuid,
    player: Uuid,
    of: Uuid,
    label: &'a str,
}

impl PartialEq for EditSource<'_> {
    fn eq(&self, other: &Self) -> bool {
        let ids = |source: &Self| [source.id, source.player, source.of].map(Uuid::to_u128);
        (self.cause, self.label, ids(self)) == (other.cause, other.label, ids(other))
    }
}

impl Eq for EditSource<'_> {}

impl<'a> EditSource<'a> {
    const fn with(cause: u32, id: Uuid, of: Uuid) -> EditSource<'a> {
        EditSource {
            cause,
            id,
            player: Uuid::NIL,
            of,
            label: "",
        }
    }

    /// The edit `id`: the plugin chooses it and names it in every call of the edit, also in
    /// other worlds.
    pub const fn edit(id: Uuid) -> EditSource<'a> {
        Self::with(edit_cause::EDIT, id, Uuid::NIL)
    }

    /// The edit `id`, which takes the edit `of` back.
    pub const fn undo(id: Uuid, of: Uuid) -> EditSource<'a> {
        Self::with(edit_cause::UNDO, id, of)
    }

    /// The edit `id`, which makes the edit `of` again.
    pub const fn redo(id: Uuid, of: Uuid) -> EditSource<'a> {
        Self::with(edit_cause::REDO, id, of)
    }

    /// The edit `id`, which restores what a log or a backup holds of the edit `of`
    /// ([`Uuid::NIL`] for no single one).
    pub const fn rollback(id: Uuid, of: Uuid) -> EditSource<'a> {
        Self::with(edit_cause::ROLLBACK, id, of)
    }

    /// The player the edit is made for. The server does not check it: listeners get it as
    /// [`BlocksEditedEvent::claimed_player`].
    #[must_use]
    pub const fn player(mut self, player: Uuid) -> EditSource<'a> {
        self.player = player;
        self
    }

    /// What people read in a log, such as the command: at most
    /// [`edit_limits::MAX_LABEL`](abi::events::edit_limits::MAX_LABEL) bytes without control
    /// characters, or the write that names it is
    /// [`ErrorCode::InvalidArgument`](crate::ErrorCode::InvalidArgument).
    #[must_use]
    pub const fn label(mut self, label: &'a str) -> EditSource<'a> {
        self.label = label;
        self
    }

    /// The record of it, which borrows its label.
    pub(crate) fn record(&self) -> abi::events::EditSource {
        abi::events::EditSource {
            size: abi::size_of::<abi::events::EditSource>(),
            cause: self.cause,
            id: self.id,
            player: self.player,
            of: self.of,
            label: abi::Str::new(self.label),
        }
    }
}

impl WorldMut<'_> {
    /// [`WorldMut::set_blocks`] that names its edit for the plugins that hear of it.
    pub fn set_blocks_as(
        &self,
        area: abi::BlockBox,
        states: &[abi::BlockState],
        source: &EditSource<'_>,
    ) -> Result<u64> {
        let mode = abi::blocks::set_mode::UPDATE;
        // SAFETY: the record borrows its label from `source` for the call.
        unsafe {
            raw::blocks::set_box_as(self.ctx, self.world, area, states, mode, &source.record())
        }
    }
}

/// A chunk a bulk edit changed ([`BlocksEditedEvent::edited`]).
#[derive(Debug)]
pub struct EditedChunk<'a> {
    x: i32,
    z: i32,
    sections: &'a [i32],
    before: LentCapture<'a>,
}

impl<'a> EditedChunk<'a> {
    /// Chunk X.
    pub fn x(&self) -> i32 {
        self.x
    }

    /// Chunk Z.
    pub fn z(&self) -> i32 {
        self.z
    }

    /// The Ys of the sections the call wrote, ascending: those it had blocks, biomes or block
    /// entity data for. Not all of them have to differ.
    pub fn sections(&self) -> &'a [i32] {
        self.sections
    }

    /// The chunk right before the call changed it, with the block entities it had in
    /// [`EditedChunk::sections`]; those of other sections may be missing.
    pub fn before(&self) -> &LentCapture<'a> {
        &self.before
    }
}

/// A captured chunk an event lends its handler, on the thread the handler runs on:
/// [`LentCapture::share`] keeps it for later and for other threads.
#[derive(Debug)]
pub struct LentCapture<'a> {
    handle: u64,
    /// Not `Send`: the server knows the handle only on the handler's thread.
    _lent: PhantomData<*const &'a ()>,
}

impl LentCapture<'_> {
    /// Reads sections of it at once, as [`ChunkCapture::read`]: it is always in memory, so this
    /// never waits. The time it takes is the edit's and its world's.
    pub fn read(
        &self,
        sections: impl IntoIterator<Item = i32>,
        read: ChunkRead,
        out: &mut ChunkSections,
    ) -> Result<()> {
        out.read_capture(self.handle, sections, read)
    }

    /// The same capture as the plugin's own: it stays when the handler ends and reads on any
    /// thread. Nothing is copied now, but the memory of what the edit replaced stays in use
    /// until it is dropped. It is no whole chunk: [`ChunkCapture::nbt`] is
    /// [`ErrorCode::Unsupported`](crate::ErrorCode::Unsupported).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::Limit`](crate::ErrorCode::Limit) while the plugin holds
    /// [`chunk_limits::MAX_SHARED_CAPTURES`](abi::chunks::chunk_limits::MAX_SHARED_CAPTURES)
    /// of them.
    pub fn share(&self) -> Result<ChunkCapture> {
        raw::chunks::capture_share(self.handle).map(ChunkCapture::own)
    }
}

impl<'a> BlocksEditedEvent<'a> {
    /// The chunks in which the call changed something, each with what it was before.
    pub fn edited(&self) -> impl ExactSizeIterator<Item = EditedChunk<'a>> + use<'a> {
        self.chunks().iter().map(|chunk| EditedChunk {
            x: chunk.x,
            z: chunk.z,
            // SAFETY: the record is lent, its lists are valid while the view's `'a` is.
            sections: unsafe { chunk.sections.as_slice() },
            before: LentCapture {
                handle: chunk.before,
                _lent: PhantomData,
            },
        })
    }
}
