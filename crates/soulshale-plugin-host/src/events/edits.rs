//! Bulk edits: who is behind one ([`EditSource`]) and the event that tells the plugins of it
//! (`BLOCKS_EDITED`), with the captures it lends its handlers ([`LentCaptures`]).

use std::borrow::Cow;
use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use soulshale_abi::events::{self as ev, edit_cause, edit_limits, event};
use soulshale_abi::{self as abi, Uuid};

use super::bus::{self, record};
use crate::PluginHost;
use crate::api::chunks::ChunkCaptured;
use crate::api::events::convert::Conv;
use crate::api::{Error, Result};

/// Who and what is behind a bulk edit ([`ev::EditSource`], checked).
#[derive(Clone, Debug)]
pub struct EditSource<'a> {
    cause: u32,
    id: Uuid,
    player: Uuid,
    of: Uuid,
    label: Cow<'a, str>,
}

impl EditSource<'static> {
    /// The source of a call that names none.
    pub const NONE: EditSource<'static> = EditSource {
        cause: edit_cause::EDIT,
        id: Uuid::NIL,
        player: Uuid::NIL,
        of: Uuid::NIL,
        label: Cow::Borrowed(""),
    };
}

impl<'a> EditSource<'a> {
    /// The source a plugin passed for its running call: an unknown cause, a label that is too
    /// long and one with control characters (it ends up in consoles and logs) are refused.
    ///
    /// # Safety
    /// `raw` comes from a plugin call: its label is valid for `'a`, at most until the call ends.
    pub unsafe fn of(raw: &'a ev::EditSource) -> Result<EditSource<'a>> {
        if (raw.size as usize) < size_of::<ev::EditSource>() {
            return Err(Error::invalid("the edit source record is too small"));
        }
        if raw.cause > edit_cause::ROLLBACK {
            return Err(Error::invalid("unknown edit cause"));
        }
        // SAFETY: guaranteed by the caller.
        let label = unsafe { crate::api::generate::str_arg(raw.label) }?;
        if label.len() > edit_limits::MAX_LABEL as usize {
            return Err(Error::invalid("the label of an edit is too long"));
        }
        if label.chars().any(char::is_control) {
            return Err(Error::invalid(
                "the label of an edit has control characters",
            ));
        }
        Ok(EditSource {
            cause: raw.cause,
            id: raw.id,
            player: raw.player,
            of: raw.of,
            label: Cow::Borrowed(label),
        })
    }

    /// Its own copy, for another thread.
    pub(crate) fn into_owned(self) -> EditSource<'static> {
        EditSource {
            label: Cow::Owned(self.label.into_owned()),
            ..self
        }
    }

    /// The record of it, which borrows its label.
    pub(crate) fn raw(&self) -> ev::EditSource {
        ev::EditSource {
            size: abi::size_of::<ev::EditSource>(),
            cause: self.cause,
            id: self.id,
            player: self.player,
            of: self.of,
            label: abi::Str::new(&self.label),
        }
    }
}

/// A chunk a bulk edit changed.
pub struct EditedChunk {
    /// Chunk X.
    pub x: i32,
    /// Chunk Z.
    pub z: i32,
    /// The Ys of the sections the edit wrote, ascending.
    pub sections: Vec<i32>,
    /// The chunk before the edit.
    pub before: Arc<dyn ChunkCaptured>,
}

impl std::fmt::Debug for EditedChunk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EditedChunk")
            .field("x", &self.x)
            .field("z", &self.z)
            .field("sections", &self.sections)
            .finish_non_exhaustive()
    }
}

/// Set in the handle of a lent capture, never in one a plugin holds.
const LENT: u64 = 1 << 63;
/// The bits of a lent handle that name the chunk of its event.
const INDEX_BITS: u32 = 10;
const _: () = assert!(edit_limits::MAX_CHUNKS == 1 << INDEX_BITS);

/// Whether `handle` is one an event lent, by now or once.
pub(crate) fn is_lent(handle: u64) -> bool {
    handle & LENT != 0
}

/// The captures the running dispatch lends its handlers, found by their handles on the thread a
/// handler runs on: no lock and nothing shared between worlds. A handler that runs on the thread
/// holding its plugin's lock finds them there ([`bus::CallState`]).
#[derive(Clone)]
pub(crate) struct LentCaptures(Option<Arc<Lending>>);

struct Lending {
    /// The bits all handles of this event share.
    base: u64,
    captures: Vec<Arc<dyn ChunkCaptured>>,
    /// Those of the event whose handler caused this one.
    outer: LentCaptures,
}

thread_local! {
    static LENDING: RefCell<LentCaptures> = const { RefCell::new(LentCaptures(None)) };
}

impl std::fmt::Debug for LentCaptures {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self.0.as_ref().map_or(0, |lending| lending.captures.len());
        f.debug_tuple("LentCaptures").field(&count).finish()
    }
}

impl LentCaptures {
    /// None.
    pub(crate) const NONE: LentCaptures = LentCaptures(None);

    /// Those this thread's handlers find.
    pub(crate) fn current() -> LentCaptures {
        LENDING.with_borrow(Clone::clone)
    }

    /// Makes them this thread's; those it had.
    pub(crate) fn enter(self) -> LentCaptures {
        LENDING.replace(self)
    }

    /// The capture lent as `handle`.
    pub(crate) fn find(handle: u64) -> Option<Arc<dyn ChunkCaptured>> {
        if !is_lent(handle) {
            return None;
        }
        let index = usize::try_from(handle & ((1 << INDEX_BITS) - 1)).ok()?;
        LENDING.with_borrow(|lent| {
            let mut next = lent.0.as_ref();
            while let Some(lending) = next {
                if lending.base == handle >> INDEX_BITS << INDEX_BITS {
                    return lending.captures.get(index).map(Arc::clone);
                }
                next = lending.outer.0.as_ref();
            }
            None
        })
    }
}

/// Lends captures on this thread until it is dropped.
struct Lend {
    base: u64,
    outer: LentCaptures,
}

impl Lend {
    fn new(captures: Vec<Arc<dyn ChunkCaptured>>) -> Lend {
        /// The number of the last event, so no handle comes twice.
        static LAST: AtomicU64 = AtomicU64::new(0);
        let event = LAST.fetch_add(1, Ordering::Relaxed);
        let base = LENT | (event << INDEX_BITS);
        let outer = LentCaptures::current();
        LentCaptures(Some(Arc::new(Lending {
            base,
            captures,
            outer: outer.clone(),
        })))
        .enter();
        Lend { base, outer }
    }
}

impl Drop for Lend {
    fn drop(&mut self) {
        std::mem::replace(&mut self.outer, LentCaptures::NONE).enter();
    }
}

impl PluginHost {
    /// Whether a plugin hears of bulk edits: only then they are captured and reported
    /// ([`PluginHost::blocks_edited`]).
    #[inline]
    pub fn wants_edits(&self) -> bool {
        self.wants(event::BLOCKS_EDITED)
    }

    /// The plugin whose call runs changed `chunks` of `world` in bulk (`BLOCKS_EDITED`), one
    /// event per [`edit_limits::MAX_CHUNKS`] of them. `world` is the world after the change,
    /// read-only, with its queue of writes; `number` counts its events.
    pub fn blocks_edited(
        &self,
        world: &mut dyn crate::api::World,
        number: &AtomicU64,
        source: &EditSource<'_>,
        chunks: &[EditedChunk],
    ) {
        let kind = event::BLOCKS_EDITED;
        if chunks.is_empty() || !self.wants(kind) {
            return;
        }
        let plugin = crate::api::calling_plugin_id().unwrap_or_default();
        let index = world.handle().index;
        for chunks in chunks.chunks(edit_limits::MAX_CHUNKS as usize) {
            let number = number.fetch_add(1, Ordering::Relaxed) + 1;
            let lend = Lend::new(chunks.iter().map(|c| Arc::clone(&c.before)).collect());
            let records: Vec<ev::EditedChunk> = (lend.base..)
                .zip(chunks)
                .map(|(before, chunk)| ev::EditedChunk {
                    x: chunk.x,
                    z: chunk.z,
                    sections: abi::Items::new(&chunk.sections),
                    before,
                })
                .collect();
            self.inner
                .fire_kind(kind, Some(&mut *world), false, &mut |c: &mut bool,
                                                                 conv: &mut Conv,
                                                                 h: bus::Handlers<
                    '_,
                >| {
                    record!(
                        h,
                        c,
                        event::BLOCKS_EDITED,
                        ev::BlocksEditedEvent {
                            world: conv.world(index),
                            number,
                            plugin: abi::Str::new(&plugin),
                            cause: source.cause,
                            edit: source.id,
                            claimed_player: source.player,
                            of: source.of,
                            label: abi::Str::new(&source.label),
                            chunks: abi::Items::new(&records),
                        }
                    );
                });
        }
    }
}
