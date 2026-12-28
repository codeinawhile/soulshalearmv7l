//! The commands that wait for their turn in another world (`execute in` of a plugin's
//! `dispatchCommand`, a change to a player of another world). Whoever ran one goes on meanwhile:
//! what it changed before and what the command changes belong to one save point.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::world::{ServerWorld, WorldId, WorldTask};

/// The waiting commands in the order they came. A save point waits for them or runs them itself
/// ([`crate::server`]), else each runs with its [`Turn`].
#[derive(Clone, Default)]
pub(crate) struct HeldCommands(Arc<Mutex<Waiting>>);

#[derive(Default)]
struct Waiting {
    next: u64,
    commands: BTreeMap<u64, (WorldId, WorldTask)>,
}

/// The turn of one waiting command. Dropped unused (its world is gone), the command goes too.
pub(crate) struct Turn {
    held: HeldCommands,
    id: u64,
}

impl HeldCommands {
    fn lock(&self) -> MutexGuard<'_, Waiting> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn hold(&self, world: WorldId, command: WorldTask) -> Turn {
        let mut waiting = self.lock();
        let id = waiting.next;
        waiting.next += 1;
        waiting.commands.insert(id, (world, command));
        let held = self.clone();
        Turn { held, id }
    }

    /// How many commands wait.
    pub(crate) fn count(&self) -> usize {
        self.lock().commands.len()
    }

    /// Whether a command waits.
    pub(crate) fn waiting(&self) -> bool {
        !self.lock().commands.is_empty()
    }

    /// The oldest waiting command, to run it ahead of its turn.
    pub(crate) fn take_first(&self) -> Option<(WorldId, WorldTask)> {
        self.lock().commands.pop_first().map(|(_, command)| command)
    }
}

impl Turn {
    fn take(&self) -> Option<(WorldId, WorldTask)> {
        self.held.lock().commands.remove(&self.id)
    }

    /// Runs the command, unless a save point did.
    pub(crate) fn run(self, world: &mut ServerWorld) {
        if let Some((_, command)) = self.take() {
            command(world);
        }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        // Dropped after the lock is free again.
        drop(self.take());
    }
}

impl std::fmt::Debug for HeldCommands {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HeldCommands").finish_non_exhaustive()
    }
}
