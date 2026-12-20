//! The plugin state of each loaded world: its slot (`docs/architecture/plugin-world-access.md`).
//!
//! A world's hooks ([`crate::WorldHooks`], kept by its level) own its [`WorldSlot`]: it lives
//! as long as the world is loaded and goes with it. [`WorldSlots`], in [`crate::PluginParts`],
//! finds the slot of a world by id for the hooks that do not come from the level
//! ([`crate::Hooks::of`]); a slot of an unloaded world (an older generation) is not found.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, Weak};

use soulshale_plugin_host::api::World;
use soulshale_plugin_host::api::write_behind::WriteBehind;
use soulshale_plugin_host::lockcheck::CheckedRwLock;
use soulshale_server_state::WorldId;

/// The plugin state of one loaded world.
#[derive(Debug)]
pub struct WorldSlot {
    generation: u32,
    /// The writes plugins queued for the world's next apply point (W).
    pub writes: WriteBehind,
    /// Set while the world's apply points have work: the level checks it after each step
    /// ([`soulshale_game::level::Level::plugin_safe_point`]).
    due: Arc<AtomicBool>,
    /// Set while writes wait for the whole world (the next phase boundary): the world checks it
    /// at its phase boundaries ([`soulshale_game::level::Level::plugin_phase_due`]).
    phase: Arc<AtomicBool>,
}

impl WorldSlot {
    fn new(generation: u32) -> WorldSlot {
        let due = Arc::new(AtomicBool::new(false));
        WorldSlot {
            generation,
            writes: WriteBehind::new(Arc::clone(&due)),
            due,
            phase: Arc::new(AtomicBool::new(false)),
        }
    }

    /// The flag the world's level checks at its apply points.
    pub fn due(&self) -> &Arc<AtomicBool> {
        &self.due
    }

    /// The flag the world checks at its phase boundaries.
    pub fn phase(&self) -> &Arc<AtomicBool> {
        &self.phase
    }

    /// An apply point of the world: `world` is the world, writable; `whole` when it is the
    /// whole world with its ports (a phase boundary), not only the level of a step; `held` an
    /// entity the step still holds out of the world (its writes wait).
    pub fn safe_point(&self, world: &mut dyn World, whole: bool, held: Option<u128>) {
        let due = self.due.swap(false, Ordering::Relaxed);
        if !due && !(whole && self.phase.swap(false, Ordering::Relaxed)) {
            return;
        }
        self.writes.apply(world, whole, held);
        // Writes the world could not make here wait for its next phase boundary.
        if self.writes.is_pending() {
            self.phase.store(true, Ordering::Relaxed);
        }
    }
}

/// The slots of the loaded worlds by world id.
#[derive(Debug, Default)]
pub struct WorldSlots(CheckedRwLock<Vec<Weak<WorldSlot>>>);

impl WorldSlots {
    /// The slot of a world that is being loaded with this generation; its hooks own it.
    pub fn open(&self, world: WorldId, generation: u32) -> Arc<WorldSlot> {
        let slot = Arc::new(WorldSlot::new(generation));
        let mut slots = self.0.write().unwrap_or_else(PoisonError::into_inner);
        let index = usize::from(world.0);
        if slots.len() <= index {
            slots.resize_with(index + 1, Weak::new);
        }
        slots[index] = Arc::downgrade(&slot);
        slot
    }

    /// The slot of a loaded world with this generation.
    pub fn get(&self, world: WorldId, generation: u32) -> Option<Arc<WorldSlot>> {
        let slots = self.0.read().unwrap_or_else(PoisonError::into_inner);
        slots
            .get(usize::from(world.0))?
            .upgrade()
            .filter(|s| s.generation == generation)
    }
}

/// The slot a [`crate::Hooks`] reaches: its world's hooks lend it, other hooks find it.
#[derive(Debug)]
pub(crate) enum SlotRef<'a> {
    /// Lent by the world's hooks.
    Borrowed(&'a WorldSlot),
    /// Found in [`WorldSlots`]; `None` for no loaded world.
    Found(Option<Arc<WorldSlot>>),
}

impl SlotRef<'_> {
    /// The slot.
    pub(crate) fn get(&self) -> Option<&WorldSlot> {
        match self {
            SlotRef::Borrowed(slot) => Some(slot),
            SlotRef::Found(slot) => slot.as_deref(),
        }
    }
}
