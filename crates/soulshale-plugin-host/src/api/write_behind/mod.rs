//! W, write-behind: the writes a plugin makes to its own world inside a hook that lends the
//! world read-only (`docs/architecture/plugin-world-access.md`, "W").
//!
//! Each world owns one [`WriteBehind`] (the bridge keeps it in the world's slot). A `[write]`
//! call the hook's view cannot make at once is queued there with its arguments copied
//! ([`keep`]) and answered at once; the world applies the queue at its next apply point, where
//! its owner holds the whole world again and no borrow of the step is alive ([`WriteBehind::apply`]).
//! Until then reads of the same world see the queued writes ([`overlay`]).
//!
//! A taking write (an entity removed, an inventory slot replaced) records what it takes
//! ([`Take`]) and that subject's stamp when it is called; when the rest of the step changed the
//! subject before the apply point, the write fails and so does every later write of the same
//! callback, with one error line naming the plugin: a plugin never hands out something for a
//! subject the game consumed first.

pub mod keep;
pub mod overlay;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use soulshale_abi::{self as abi, BlockPos, Uuid, WorldHandle};

use super::{Result, Subject, World};
use crate::lockcheck::CheckedMutex;
use keep::CallArgs;

pub use overlay::{Aspect, Seen};

/// A queued write: the bridge's write function with its own copies of the arguments. It lends
/// them to each run, so a write a world could not make (`WRONG_OWNER`) runs again later.
pub type QueuedWrite = Box<dyn FnMut(&mut dyn World) -> Result<()> + Send>;

/// What a taking write takes, checked when it is applied ([`super::Owned::stamp`]).
#[derive(Clone, Debug)]
pub enum Take {
    /// An entity, by its identity and generation.
    Entity(Uuid),
    /// A named slot of an entity's inventory.
    Slot(Uuid, String),
    /// `count` slots of a holder from `first`.
    Slots(abi::inventories::Holder, u32, u32),
    /// A block.
    Block(WorldHandle, BlockPos),
}

/// One queued write.
struct Write {
    /// Its place in the order of the world's writes.
    seq: u64,
    /// What it writes to.
    subject: Subject,
    /// The plugin that made it.
    plugin: abi::PluginId,
    /// The callback that made it: a failed take drops the callback's later writes.
    callback: u64,
    /// What it takes and the stamp the subject had when the plugin made the write.
    take: Option<(Take, u64)>,
    apply: QueuedWrite,
}

/// The queue and its overlay, under the lock of [`WriteBehind`].
#[derive(Default)]
struct PluginWrites {
    writes: Vec<Write>,
    overlay: overlay::Overlay,
    /// Entities a queued spawn adds: writes to them wait for the spawn.
    drafts: rustc_hash::FxHashSet<u128>,
    /// The order number of the next write.
    next: u64,
}

/// One world's plugin writes waiting for its next apply point. The world owns it; any thread
/// that holds the world (its owner, or a caller the owner lends it to) queues into it.
pub struct WriteBehind {
    /// Whether a write waits: what reads check before they look at the overlay.
    pending: AtomicBool,
    /// The world's flag of due apply points, set with each queued write.
    due: Arc<AtomicBool>,
    queue: CheckedMutex<PluginWrites>,
}

impl WriteBehind {
    /// The queue of a world whose apply points check `due`.
    pub fn new(due: Arc<AtomicBool>) -> WriteBehind {
        WriteBehind {
            pending: AtomicBool::new(false),
            due,
            queue: CheckedMutex::new("the plugin writes of a world", PluginWrites::default()),
        }
    }
}

impl std::fmt::Debug for WriteBehind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WriteBehind")
            .field("pending", &self.is_pending())
            .finish_non_exhaustive()
    }
}

/// At most this many rounds per apply point: writes that events of applied writes queue again
/// apply in the next round; a plugin that answers every write with another one stops here.
const MAX_ROUNDS: usize = 64;

impl WriteBehind {
    /// Whether writes wait for the apply point.
    pub fn is_pending(&self) -> bool {
        self.pending.load(Ordering::Relaxed)
    }

    fn lock(&self) -> crate::lockcheck::CheckedMutexGuard<'_, PluginWrites> {
        self.queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Queues a write of the calling plugin's running callback. `take` is checked against
    /// its stamp when it applies; `seen` is what reads of the world see until then.
    pub fn push(
        &self,
        subject: Subject,
        take: Option<(Take, u64)>,
        seen: Vec<(Aspect, Seen)>,
        apply: QueuedWrite,
    ) {
        let (plugin, callback) = crate::context::calling_callback().unwrap_or((0, 0));
        let mut queue = self.lock();
        let seq = queue.next;
        queue.next += 1;
        for (aspect, seen) in seen {
            queue.overlay.set(aspect, seen, seq);
        }
        queue.writes.push(Write {
            seq,
            subject,
            plugin,
            callback,
            take,
            apply,
        });
        self.pending.store(true, Ordering::Relaxed);
        self.due.store(true, Ordering::Relaxed);
    }

    /// What reads see of `aspect` until the queued writes apply; `None` when no queued write
    /// changed it.
    pub fn seen<R>(&self, aspect: &Aspect, f: impl FnOnce(&Seen) -> R) -> Option<R> {
        if !self.is_pending() {
            return None;
        }
        self.lock().overlay.get(aspect).map(f)
    }

    /// Notes an entity a queued spawn adds (its draft): writes to it wait for the spawn.
    pub fn add_draft(&self, entity: Uuid) {
        self.lock().drafts.insert(entity.to_u128());
    }

    /// Whether `subject` is an entity a queued spawn adds.
    pub fn is_draft(&self, subject: &super::Subject) -> bool {
        match subject {
            super::Subject::Entity(uuid) if self.is_pending() => {
                self.lock().drafts.contains(&uuid.to_u128())
            }
            _ => false,
        }
    }

    /// Whether a queued write already changed `aspect` (a later take of it is covered by that
    /// write's own check).
    pub fn changed(&self, aspect: &Aspect) -> bool {
        self.seen(aspect, |_| ()).is_some()
    }

    /// Applies the queued writes in the order the plugins made them, on `world`, which its
    /// owner lends writable: events the writes fire run there as their own events. On a world
    /// that is not `whole` (the level of a step, without the world's ports), a write it cannot
    /// make (`WRONG_OWNER`) stays queued with every write after them, in order, for an apply
    /// point with the whole world. So do the writes to `held`, an entity the step still holds
    /// out of the world (the player whose packets are handled), and every write after them.
    pub fn apply(&self, world: &mut dyn World, whole: bool, held: Option<u128>) {
        for _ in 0..MAX_ROUNDS {
            if !self.is_pending() {
                return;
            }
            // Reads during the writes (in the events they fire) read the world they change.
            let writes = {
                let mut queue = self.lock();
                self.pending.store(false, Ordering::Relaxed);
                std::mem::take(&mut queue.writes)
            };
            let rest = apply_writes(writes, world, whole, held);
            let stop = rest.is_some();
            let mut queue = self.lock();
            if let Some(mut rest) = rest {
                rest.append(&mut queue.writes);
                queue.writes = rest;
            }
            // What reads see stays only for the writes that still wait.
            if let Some(first) = queue.writes.first().map(|w| w.seq) {
                queue.overlay.retain_from(first);
                self.pending.store(true, Ordering::Relaxed);
            } else {
                queue.overlay.clear();
                queue.drafts.clear();
            }
            if stop {
                return;
            }
        }
        let mut queue = self.lock();
        let dropped = std::mem::take(&mut queue.writes).len();
        queue.overlay.clear();
        queue.drafts.clear();
        self.pending.store(false, Ordering::Relaxed);
        log::error!(
            "Plugins kept answering their own writes in events; {dropped} writes were dropped"
        );
    }
}

/// Applies `writes` on `world`; the writes from the first one `world` cannot make on, when there
/// is one.
fn apply_writes(
    writes: Vec<Write>,
    world: &mut dyn World,
    whole: bool,
    held: Option<u128>,
) -> Option<Vec<Write>> {
    let mut failed: Vec<u64> = Vec::new();
    let mut writes = writes.into_iter();
    while let Some(mut write) = writes.next() {
        if failed.contains(&write.callback) {
            continue;
        }
        if matches!(write.subject, Subject::Entity(e) if Some(e.to_u128()) == held) {
            let mut rest = vec![write];
            rest.extend(writes);
            return Some(rest);
        }
        if let Some((take, stamp)) = &write.take
            && world.stamp(take) != Some(*stamp)
        {
            failed.push(write.callback);
            log::error!(
                "Plugin {}: an event changed {take:?} in the world before the plugin's write \
                 applied; the write and the rest of the plugin's writes of that event were \
                 dropped",
                plugin_name(write.plugin)
            );
            continue;
        }
        let result = {
            let _calling = crate::context::Calling::new(write.plugin, write.callback);
            (write.apply)(world)
        };
        match result {
            Ok(()) => {}
            Err(e) if e.code == abi::status::WRONG_OWNER && !whole => {
                // Only a world with its ports makes it: it and every later write wait.
                let mut rest = vec![write];
                rest.extend(writes);
                return Some(rest);
            }
            Err(e) => log::warn!(
                "Plugin {}: a write made in an event failed at the end of the step: {}",
                plugin_name(write.plugin),
                e.message()
            ),
        }
    }
    None
}

/// The id of a plugin for a log line.
fn plugin_name(plugin: abi::PluginId) -> String {
    crate::Inner::resolve(plugin).map_or_else(|| format!("#{plugin}"), |(_, p)| p.id().to_owned())
}

impl Take {
    /// The aspect a queued write of the same subject changes: a take of an aspect a queued
    /// write changed already is checked by that write.
    fn aspect(&self) -> Aspect {
        match self {
            Take::Entity(uuid) => Aspect::Location(uuid.to_u128()),
            Take::Slot(holder, name) => Aspect::Slot(holder.to_u128(), name.clone()),
            Take::Slots(holder, first, _) => Aspect::HolderSlot(holder.into(), *first),
            Take::Block(_, pos) => Aspect::block(*pos),
        }
    }
}

/// What the `[write]` call `$f` of trait `$w` with arguments `($p…)` takes (an
/// `Option<Take>`): the writes that can hand out something the rest of the step consumes.
macro_rules! take {
    (EntitiesWrite remove ($entity:ident)) => {
        Some($crate::api::write_behind::Take::Entity($entity))
    };
    (InventoriesWrite set_slot ($holder:ident, $slot:ident, $stack:ident)) => {
        Some($crate::api::write_behind::Take::Slot(
            $holder,
            $slot.to_owned(),
        ))
    };
    (InventoriesWrite set_slots ($holder:ident, $first:ident, $stacks:ident)) => {
        Some($crate::api::write_behind::Take::Slots(
            *$holder,
            $first,
            u32::try_from($stacks.len()).unwrap_or(u32::MAX),
        ))
    };
    (InventoriesWrite set_slot_contents ($holder:ident, $first:ident, $contents:ident)) => {
        Some($crate::api::write_behind::Take::Slots(
            *$holder,
            $first,
            u32::try_from($contents.len()).unwrap_or(u32::MAX),
        ))
    };
    ($w:ident $f:ident $p:tt) => {
        None::<$crate::api::write_behind::Take>
    };
}

pub(crate) use take;

/// What the queue function of a `[write]` call makes: what it takes, what reads see until it
/// applies, and the write.
pub(crate) type Queued = (Option<Take>, Vec<(Aspect, Seen)>, QueuedWrite);

/// Queues a write the calling context's view of its own world cannot make now (it answered
/// `WRONG_OWNER`): with the stamp of what it takes, unless a queued write changed that already.
/// `WRONG_OWNER` stays the answer when a take cannot be checked (the view cannot read it).
pub(crate) fn queue(
    world: &dyn World,
    behind: &WriteBehind,
    subject: Subject,
    (take, seen, write): Queued,
) -> super::Result<()> {
    let take = match take {
        // A queued write before it took over the subject, or a queued spawn adds it.
        Some(take) if !behind.changed(&take.aspect()) && !behind.is_draft(&subject) => {
            let stamp = world.stamp(&take).ok_or_else(super::Error::wrong_owner)?;
            Some((take, stamp))
        }
        _ => None,
    };
    behind.push(subject, take, seen, write);
    Ok(())
}

/// Runs a `[write]` function that adds an entity and answers its UUID, as
/// [`crate::api::write_or_queue`]. Queued, the entity is a draft until its write applies:
/// `queue` answers its UUID, and writes to it wait for the write that adds it.
pub(crate) fn draft_or_queue(
    raw: abi::Ctx,
    subject: Subject,
    f: impl FnOnce(&mut dyn World) -> Result<Uuid>,
    queue: impl FnOnce(&CallArgs, &dyn World) -> Result<(Uuid, Option<Take>, QueuedWrite)>,
) -> Result<Uuid> {
    let mut answer = None;
    super::write_or_queue(
        raw,
        subject,
        f,
        |args, w| {
            let (entity, take, write) = queue(args, w)?;
            let behind = w.write_behind().ok_or_else(super::Error::wrong_owner)?;
            behind.add_draft(entity);
            Ok((entity, (take, Vec::new(), write)))
        },
        |entity| {
            answer = Some(entity);
            Ok(())
        },
    )?;
    answer.ok_or_else(super::Error::wrong_owner)
}
