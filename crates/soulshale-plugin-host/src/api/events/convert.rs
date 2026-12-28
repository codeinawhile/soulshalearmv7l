//! Values of event records from what the server fires: keys, block states, worlds and
//! item stacks. Item stacks made for a dispatch are released when it ends.

use std::cell::{Cell, OnceCell};
use std::ffi::c_void;
use std::panic::{self, AssertUnwindSafe};
use std::sync::Arc;

use soulshale_abi::{
    self as abi, BlockState, ItemStack, Items, ItemsOut, Key, WorldHandle, block_state, item_stack,
    key,
};

use crate::api::{BlocksGlobal, Caller, ItemsGlobal, Result, WorldsGlobal, keys};
use crate::held::Held;
use crate::{Inner, Plugin};

/// The place of an event record that names none.
pub(crate) const NO_PLACE: abi::Location = abi::Location {
    world: WorldHandle {
        index: 0,
        generation: 0,
    },
    pos: abi::Vec3 {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    },
    yaw: 0.0,
    pitch: 0.0,
};

/// The server and the plugin conversions are made for, when both exist.
type Resolved = (Option<Arc<dyn crate::ServerHost>>, Option<Arc<Plugin>>);

/// Converts values for the records of one dispatch, on behalf of the first listening
/// plugin.
pub(crate) struct Conv<'a> {
    inner: &'a Inner,
    /// The local id of the plugin the conversions are made for.
    plugin: u32,
    /// The server and that plugin, looked up at the first conversion that needs them: most
    /// dispatches convert nothing through the server.
    resolved: OnceCell<Resolved>,
    here: Option<WorldHandle>,
    worlds: Option<Vec<WorldHandle>>,
    made: Vec<ItemStack>,
    /// What the inputs of the record point to since a handler replaced them.
    pub(super) kept: Vec<super::later::Kept>,
}

impl<'a> Conv<'a> {
    /// Whether the handler that ran last ([`last_ran`](crate::events::bus::last_ran)) is the
    /// Java layer's.
    pub(crate) fn java_ran_last(&self) -> bool {
        let plugin = self.inner.plugin(crate::events::bus::last_ran());
        plugin.is_some_and(|p| p.id() == crate::commands::names::PAPER_LAYER)
    }

    /// A converter for a dispatch in world `here` (when the dispatch has a world).
    pub(crate) fn new(inner: &'a Inner, plugin: u32, here: Option<WorldHandle>) -> Conv<'a> {
        Conv {
            inner,
            plugin,
            resolved: OnceCell::new(),
            here,
            worlds: None,
            made: Vec::new(),
            kept: Vec::new(),
        }
    }

    fn resolved(&self) -> &Resolved {
        self.resolved
            .get_or_init(|| (self.inner.server().cloned(), self.inner.plugin(self.plugin)))
    }

    fn with<R>(
        &self,
        f: impl FnOnce(&dyn crate::api::Server, &Caller<'_>) -> Result<R>,
    ) -> Option<R> {
        let (server, plugin) = self.resolved();
        let (server, plugin) = (server.as_ref()?, plugin.as_ref()?);
        f(server.api(), &Caller::new(plugin)).ok()
    }

    /// The key of a name; [`key::NONE`] for none.
    pub(crate) fn key(name: &str) -> Key {
        if name.is_empty() {
            return key::NONE;
        }
        keys::intern(name).unwrap_or(key::NONE)
    }

    /// The block state the server gave as one (`id`), else that of its text.
    pub(crate) fn state_or(&self, id: Option<u32>, text: &str) -> BlockState {
        id.unwrap_or_else(|| self.state(text))
    }

    /// The block state of its text; [`block_state::NONE`] for none.
    pub(crate) fn state(&self, text: &str) -> BlockState {
        if text.is_empty() {
            return block_state::NONE;
        }
        let parse = |server: &dyn crate::api::Server, caller: &Caller<'_>| {
            BlocksGlobal::parse_state(server, caller, text)
        };
        // As for a plugin's own call: the constants answer it where the server has some.
        match (&self.inner.settings.constants, &self.resolved().1) {
            (Some(constants), Some(plugin)) => parse(&*constants.0, &Caller::new(plugin)).ok(),
            _ => self.with(parse),
        }
        .unwrap_or(block_state::NONE)
    }

    /// The stack of an event's one item; [`item_stack::EMPTY`] for none.
    pub(crate) fn item(items: &[ItemStack]) -> ItemStack {
        items.first().copied().unwrap_or(item_stack::EMPTY)
    }

    /// A stack of one item of a type (`minecraft:air` or empty for none) made for this
    /// dispatch.
    pub(crate) fn item_of(&mut self, item: &str) -> ItemStack {
        let kind = Conv::key(item);
        if kind == key::NONE || item == "minecraft:air" || item == "air" {
            return item_stack::EMPTY;
        }
        let stack = self
            .with(|server, caller| ItemsGlobal::create(server, caller, kind, 1))
            .unwrap_or(item_stack::EMPTY);
        if stack != item_stack::EMPTY {
            self.made.push(stack);
        }
        stack
    }

    /// Releases a stack the dispatch got when it ends.
    pub(super) fn release_later(&mut self, stack: ItemStack) {
        if stack != item_stack::EMPTY {
            self.made.push(stack);
        }
    }

    /// A copy of a stack, for the server to release; `None` for a released handle.
    pub(crate) fn copy(&self, stack: ItemStack) -> Option<ItemStack> {
        self.with(|server, caller| ItemsGlobal::copy(server, caller, stack))
    }

    /// `stack` as it is before the handlers, for [`Self::replaced`].
    pub(crate) fn before(&mut self, stack: ItemStack) -> Option<ItemStack> {
        let copy = self.copy(stack)?;
        self.release_later(copy);
        Some(copy)
    }

    /// What the handlers made of the stack that was `before`, for the server to release: `after`
    /// when it is another one now, also one changed in place. `None` for the same and for a
    /// released handle.
    pub(crate) fn replaced(
        &self,
        before: Option<ItemStack>,
        after: ItemStack,
    ) -> Option<Vec<ItemStack>> {
        let before = before?;
        let same = self.with(|server, caller| {
            Ok(ItemsGlobal::same(server, caller, before, after)?
                && ItemsGlobal::count(server, caller, before)?
                    == ItemsGlobal::count(server, caller, after)?)
        })?;
        if same {
            return None;
        }
        self.copy(after).map(|new| vec![new])
    }

    /// The stacks of an event's list, without the empty ones.
    pub(crate) fn items(items: &[ItemStack]) -> Vec<ItemStack> {
        let there = items.iter().copied();
        there.filter(|&s| s != item_stack::EMPTY).collect()
    }

    /// The handle of a world index.
    pub(crate) fn world(&mut self, index: u32) -> WorldHandle {
        if let Some(here) = self.here.filter(|h| h.index == index) {
            return here;
        }
        if self.worlds.is_none() {
            let mut all = Vec::new();
            self.with(|server, caller| {
                WorldsGlobal::list(server, caller, &mut |w: &WorldHandle| all.push(*w))
            });
            self.worlds = Some(all);
        }
        self.worlds
            .iter()
            .flatten()
            .find(|w| w.index == index)
            .copied()
            .unwrap_or(WorldHandle {
                index,
                generation: 0,
            })
    }

    /// A location as the ABI records it.
    pub(crate) fn location(&mut self, l: crate::Location) -> abi::Location {
        let [x, y, z] = l.pos;
        abi::Location {
            world: self.world(l.world),
            pos: abi::Vec3 { x, y, z },
            yaw: l.yaw,
            pitch: l.pitch,
        }
    }

    /// A slot for handlers that replace a list of stacks, read back as copies.
    pub(crate) fn items_slot(&self) -> ItemsSlot {
        let (server, plugin) = self.resolved();
        let data = Held::new(ItemsData {
            server: server.clone(),
            plugin: plugin.clone(),
            value: None,
            fresh: Cell::new(false),
        });
        ItemsSlot {
            record: ItemsOut {
                #[allow(clippy::cast_possible_truncation, reason = "a small record")]
                size: size_of::<ItemsOut>() as u32,
                state: data.as_ptr().cast(),
                set: set_items,
            },
            data,
        }
    }
}

/// A host location from one of the ABI.
pub(crate) fn from_location(l: abi::Location) -> crate::Location {
    crate::Location {
        world: l.world.index,
        pos: [l.pos.x, l.pos.y, l.pos.z],
        yaw: l.yaw,
        pitch: l.pitch,
    }
}

impl Drop for Conv<'_> {
    fn drop(&mut self) {
        let made = std::mem::take(&mut self.made);
        for stack in made {
            self.with(|server, caller| ItemsGlobal::release(server, caller, stack));
        }
    }
}

struct ItemsData {
    server: Option<Arc<dyn crate::ServerHost>>,
    plugin: Option<Arc<Plugin>>,
    /// Copies of the stacks set last.
    value: Option<Vec<ItemStack>>,
    /// Set since [`ItemsSlot::fresh`] was asked last.
    fresh: Cell<bool>,
}

impl ItemsData {
    /// Puts copies of `stacks` in place of the ones set before; a released handle among them
    /// changes nothing.
    fn set(&mut self, stacks: &[ItemStack]) {
        let (Some(server), Some(plugin)) = (&self.server, &self.plugin) else {
            return;
        };
        let (server, caller) = (server.api(), Caller::new(plugin));
        let mut new = Vec::with_capacity(stacks.len());
        for &stack in stacks {
            let Ok(copy) = ItemsGlobal::copy(server, &caller, stack) else {
                self.release(new);
                return;
            };
            new.push(copy);
        }
        self.fresh.set(true);
        if let Some(old) = self.value.replace(new) {
            self.release(old);
        }
    }

    fn release(&self, stacks: Vec<ItemStack>) {
        if let (Some(server), Some(plugin)) = (&self.server, &self.plugin) {
            for stack in stacks {
                let _ = ItemsGlobal::release(server.api(), &Caller::new(plugin), stack);
            }
        }
    }
}

impl Drop for ItemsData {
    fn drop(&mut self) {
        if let Some(left) = self.value.take() {
            self.release(left);
        }
    }
}

/// Collects copies of the stacks a handler sets through an [`ItemsOut`]; released with the slot
/// unless taken.
pub(crate) struct ItemsSlot {
    record: ItemsOut,
    data: Held<ItemsData>,
}

impl ItemsSlot {
    /// The record handed to plugins.
    pub(crate) fn record(&self) -> *const ItemsOut {
        &raw const self.record
    }

    /// The stacks, when a handler set some since the last call: copies for this dispatch.
    pub(super) fn fresh(&self, conv: &mut Conv<'_>) -> Option<Vec<ItemStack>> {
        let set = self
            .data
            .value
            .as_ref()
            .filter(|_| self.data.fresh.take())?;
        let copy = |&stack: &ItemStack| conv.before(stack).unwrap_or(item_stack::EMPTY);
        Some(set.iter().map(copy).collect())
    }

    /// The stacks the handlers set last, for the caller to release.
    pub(crate) fn take(mut self) -> Option<Vec<ItemStack>> {
        self.data.value.take()
    }
}

/// [`abi::ItemsSetFn`] of an [`ItemsSlot`]: the stacks are copied during the call.
unsafe extern "C" fn set_items(state: *mut c_void, items: Items<ItemStack>) {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the host passes its own slot as state for the dispatch.
        let Some(data) = (unsafe { state.cast::<ItemsData>().as_mut() }) else {
            return;
        };
        crate::events::bus::note_out_write();
        // SAFETY: the plugin passes `len` stacks valid for the call.
        data.set(unsafe { items.as_slice() });
    }));
}
