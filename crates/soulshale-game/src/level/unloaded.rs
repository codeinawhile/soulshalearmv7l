//! Entities a plugin holds whose chunk is no longer loaded. As on Paper, where they are objects
//! until the chunk leaves memory, a plugin still removes them: a hologram it takes away shortly
//! after the last player left must not be back when the chunk loads again. One that is loaded
//! again before the chunk left memory is still the same entity. A plugin also changes one: it is
//! in the level for that change only ([`Level::open_unloaded`]) and is stored again after it.
//!
//! Only entities whose removal a plugin watches (`entities.watch_removal`) are noted. Chunks with
//! such an entity that a plugin made stay loaded for 10 seconds after the last player left them
//! ([`Level::linger`]) and then in memory as long as on Paper; the others, for example those with a
//! natural mob a listener has seen, unload as usual.

use std::sync::Arc;

use soulshale_base::{BlockPos, ChunkPos};
use soulshale_nbt::{Budget, Compound, Tag};
use soulshale_world::chunks::{FULL_LEVEL, Visibility};
use soulshale_world::entity::EntityId;

use super::Level;
use crate::hooks::codes::spawn_reason;
use crate::state::level::unloaded::{Noted, Opened};

/// Ticks a chunk with an entity a plugin made and holds stays in memory after it was hidden.
/// Paper unloads the chunks of a player who left after 10 seconds.
const HELD_TICKS: u64 = 200;

/// Ticks a chunk with such an entity stays loaded after the last player left it, as Paper's
/// delayed unload keeps a player's chunks (`delay-chunk-unloads-by`).
const LINGER_TICKS: u64 = 200;

/// How far around a loaded chunk Paper has chunks in memory (`ChunkLevel.RADIUS_AROUND_FULL_CHUNK`):
/// within it, a chunk with such an entity stays longer.
const NEAR_LOADED: i32 = 11;

/// Ticks between two looks at the chunks to hold near loaded ones.
const HOLD_EVERY: u64 = 40;

/// The chunk of a stored entity, the chunk's other records and the entity's data.
type Unloaded = (ChunkPos, Vec<Arc<[u8]>>, Compound);

impl Level {
    /// Notes the watched ones of `ids`, about to leave the level with `chunk`, whose stored
    /// entities hold them.
    pub(super) fn note_unloaded(&mut self, chunk: ChunkPos, ids: &[EntityId]) {
        let hooks = &self.entities.hooks.0;
        let known = &mut self.unloaded_watched.entities;
        if hooks.is_none() && known.is_empty() {
            return;
        }
        for opened in &mut self.unloaded_watched.open {
            // Stored by a save: their change has nothing left to store.
            opened.members.retain(|(id, _)| !ids.contains(id));
        }
        let known = &mut self.unloaded_watched.entities;
        let mut hold = false;
        for &id in ids {
            let Some(uuid) = self.entities.store.get(id).map(|e| e.uuid()) else {
                continue;
            };
            let same = known
                .get(&uuid)
                .is_some_and(|n| n.back.map_or(n.chunk == chunk, |back| back == id));
            if !same && !hooks.as_ref().is_some_and(|h| h.watches_removal(uuid)) {
                known.remove(&uuid);
                continue;
            }
            let info = self.entities.spawn_info(id);
            let held = info.is_some_and(|i| u32::from(i.reason) == spawn_reason::PLUGIN);
            hold |= held;
            let back = None;
            known.insert(uuid, Noted { chunk, held, back });
        }
        if hold {
            self.chunks.hold_unload(chunk, HELD_TICKS);
        }
    }

    /// The entities of `chunk` are in the level again.
    pub(super) fn note_returned(&mut self, chunk: ChunkPos) {
        let store = &self.entities.store;
        self.unloaded_watched.entities.retain(|&uuid, noted| {
            if noted.chunk == chunk && noted.back.is_none() {
                noted.back = store.by_uuid(uuid);
                return noted.back.is_some();
            }
            true
        });
    }

    /// Holds the chunks of noted entities a plugin made while Paper has them in memory, and
    /// forgets the entities that are gone.
    pub(super) fn hold_unloaded(&mut self) {
        if self.unloaded_watched.entities.is_empty()
            || !self.chunks.ticks().is_multiple_of(HOLD_EVERY)
        {
            return;
        }
        let (chunks, store) = (&self.chunks, &self.entities.store);
        let mut held = Vec::new();
        self.unloaded_watched.entities.retain(|&uuid, noted| {
            if let Some(back) = noted.back {
                return store.by_uuid(uuid) == Some(back);
            }
            let stored = chunks.is_loaded_full(noted.chunk);
            if stored && noted.held {
                held.push(noted.chunk);
            }
            stored
        });
        held.sort_unstable_by_key(|c| (c.x, c.z));
        held.dedup();
        for chunk in held {
            if self.chunks.is_near_loaded(chunk, NEAR_LOADED) {
                self.chunks.hold_unload(chunk, 2 * HOLD_EVERY);
            }
        }
    }

    /// The chunk whose stored entities hold the entity `uuid`, which a plugin watched and which
    /// left the level with it: only until the chunk leaves memory or its entities load again.
    pub fn unloaded_in(&self, uuid: u128) -> Option<ChunkPos> {
        let noted = self.unloaded_watched.entities.get(&uuid)?;
        let stored = noted.back.is_none()
            && self.chunks.is_loaded_full(noted.chunk)
            && !self.chunks.entities_loaded(noted.chunk)
            && self.entities.store.by_uuid(uuid).is_none();
        stored.then_some(noted.chunk)
    }

    /// Whether the entity `uuid`, which a plugin watched, is in the level again after it left
    /// with its chunk, and the chunk never left memory meanwhile: it is the same entity.
    pub fn is_back(&self, uuid: u128) -> bool {
        let noted = self.unloaded_watched.entities.get(&uuid);
        noted.is_some_and(|n| n.back.is_some() && n.back == self.entities.store.by_uuid(uuid))
    }

    /// Whether the entity is still the same one, stored in its chunk or in the level again.
    pub fn still_unloaded(&self, uuid: u128) -> bool {
        self.unloaded_in(uuid).is_some() || self.is_back(uuid)
    }

    /// Keeps the chunks loaded that the last player left and that hold a watched entity a plugin
    /// made, for [`LINGER_TICKS`]; before the chunks take their new levels. Returns those
    /// whose time is over, for [`Level::end_linger`].
    pub(super) fn linger(&mut self) -> Vec<ChunkPos> {
        let now = self.chunks.ticks();
        let mut ended = Vec::new();
        let mut stay = Vec::new();
        if let Some(hooks) = &self.entities.hooks.0 {
            let (ents, store) = (&self.entities, &self.entities.store);
            stay = self.chunks.left_by_players();
            stay.retain(|c| {
                store.sections().in_chunk(c.x, c.z).any(|id| {
                    let made = ents.spawn_info(id);
                    made.is_some_and(|i| u32::from(i.reason) == spawn_reason::PLUGIN)
                        && store
                            .get(id)
                            .is_some_and(|e| hooks.watches_removal(e.uuid()))
                })
            });
        }
        let chunks = &mut self.chunks;
        let lingering = &mut self.unloaded_watched.lingering;
        lingering.retain(|&pos, &mut (ticket, until)| {
            let over = until <= now;
            // Something else needs it again: its time starts anew once that left it.
            if over || chunks.level(pos) < FULL_LEVEL {
                chunks.remove_ticket(ticket);
                if over {
                    ended.push(pos);
                }
                return false;
            }
            true
        });
        for pos in stay {
            let ticket = chunks.add_ticket_deferred(pos, FULL_LEVEL);
            lingering.insert(pos, (ticket, now + LINGER_TICKS));
        }
        ended.sort_unstable_by_key(|c| (c.x, c.z));
        ended
    }

    /// The chunks of [`Level::linger`] whose time is over unload at once, or stay in memory near
    /// loaded ones.
    pub(super) fn end_linger(&mut self, ended: &[ChunkPos]) {
        for &chunk in ended {
            if self.chunks.visibility(chunk) == Visibility::Hidden {
                self.chunks.request_unload(chunk, true);
                if self.chunks.is_near_loaded(chunk, NEAR_LOADED) {
                    self.chunks.hold_unload(chunk, 2 * HOLD_EVERY);
                }
            }
        }
    }

    /// The stored record of the entity `uuid` of [`Level::unloaded_in`]: its chunk, the chunk's
    /// other records and its data, with its vehicle and passengers.
    fn unloaded_record(&self, uuid: u128) -> Option<Unloaded> {
        let chunk = self.unloaded_in(uuid)?;
        let mut rest = self.chunks.stored_entities(chunk).to_vec();
        let (i, nbt) = rest.iter().enumerate().find_map(|(i, record)| {
            // The UUID as an int array, wherever the record names it.
            let bytes = uuid.to_be_bytes();
            if !record.windows(bytes.len()).any(|w| w == bytes) {
                return None;
            }
            let mut input = &record[..];
            let budget = &mut Budget::record(record.len());
            match soulshale_nbt::read::read_network(&mut input, budget) {
                Ok(Some(Tag::Compound(nbt))) if holds(&nbt, uuid) => Some((i, nbt)),
                _ => None,
            }
        })?;
        rest.remove(i);
        Some((chunk, rest, nbt))
    }

    /// Runs `f` without the plugins' events: they were told that the entity left the world.
    fn unheard<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let hooks = std::mem::take(&mut self.entities.hooks);
        let level_hooks = self.hooks.take();
        let result = f(self);
        self.entities.hooks = hooks;
        self.hooks = level_hooks;
        result
    }

    /// Creates the entity `uuid` of a stored record in the level, with its vehicle and passengers.
    /// Empty, with nothing done, when it cannot load.
    fn load_unloaded(&mut self, uuid: u128, nbt: Compound) -> Vec<EntityId> {
        let mut loaded = Vec::new();
        let created = self.load_with_passengers(nbt, &mut loaded, true, false);
        let id = self.entities.store.by_uuid(uuid);
        if created.is_none() || !id.is_some_and(|id| loaded.contains(&id)) {
            self.discard_loaded(&loaded);
            return Vec::new();
        }
        self.discard_duplicate_uuids(&loaded);
        loaded
    }

    /// `Entity.discard` by a plugin of an entity of [`Level::unloaded_in`]: it leaves its chunk's
    /// stored entities. Its passengers stay there on their own and what it held drops, as when a
    /// loaded one is removed. The plugins were told that it left the world when it unloaded; no
    /// event follows here. Whether it was there.
    pub fn remove_unloaded(&mut self, uuid: u128) -> bool {
        let Some((chunk, rest, nbt)) = self.unloaded_record(uuid) else {
            return false;
        };
        let removed = self.unheard(|level| {
            // Only this record goes through the level, the others wait as they are.
            let loaded = level.load_unloaded(uuid, nbt);
            let id = level.entities.store.by_uuid(uuid);
            let Some(id) = id.filter(|id| loaded.contains(id)) else {
                return false;
            };
            level.entities.cut_loaded(chunk, &loaded);
            level.parked_entities.insert(chunk, rest);
            level.remove_by_plugin(id);
            level.write_entities(chunk);
            level.remove_entities(chunk);
            true
        });
        self.unloaded_watched.entities.remove(&uuid);
        removed
    }

    /// Brings an entity of [`Level::unloaded_in`] into the level for one change by a plugin, with
    /// its vehicle and passengers: they leave the stored entities, so they exist once, also for a
    /// save meanwhile. [`Level::close_unloaded`] ends it, at the latest the next chunk tick does.
    /// No event is fired. Whether it was there.
    pub fn open_unloaded(&mut self, uuid: u128) -> bool {
        let Some((chunk, rest, nbt)) = self.unloaded_record(uuid) else {
            return false;
        };
        let loaded = self.unheard(|level| level.load_unloaded(uuid, nbt));
        if loaded.is_empty() {
            return false;
        }
        self.entities.cut_loaded(chunk, &loaded);
        self.put_entities(chunk, rest);
        let store = &self.entities.store;
        let members = loaded
            .iter()
            .filter_map(|&id| Some((id, store.get(id)?.uuid())))
            .collect();
        self.unloaded_watched.open.push(Opened { uuid, members });
        true
    }

    /// Ends [`Level::open_unloaded`]: what is left of the entity and those with it is stored in the
    /// chunk it is in now. One that is among loaded entities or that a player rides stays in the level.
    pub fn close_unloaded(&mut self, uuid: u128) {
        let open = &mut self.unloaded_watched.open;
        let Some(i) = open.iter().rposition(|o| o.uuid == uuid) else {
            return;
        };
        let opened = open.remove(i);
        let mut stored = Vec::new();
        self.unheard(|level| {
            for &(id, _) in &opened.members {
                level.store_opened(id, &mut stored);
            }
        });
        // One that got on during the change is stored with its vehicle, whoever opened it.
        for other in &mut self.unloaded_watched.open {
            (other.members).retain(|(id, _)| !stored.iter().any(|s| s.0 == *id));
        }
        let store = &self.entities.store;
        let known = &mut self.unloaded_watched.entities;
        for (id, uuid) in opened.members {
            if store.contains(id) {
                if let Some(noted) = known.get_mut(&uuid) {
                    noted.back = Some(id);
                }
            } else if !stored.iter().any(|s| s.0 == id) {
                // removed, or gone to another world
                known.remove(&uuid);
            }
        }
        for (_, uuid, chunk) in stored {
            if let Some(noted) = known.get_mut(&uuid) {
                (noted.chunk, noted.back) = (chunk, None);
            }
        }
    }

    /// Ends every [`Level::open_unloaded`] nobody ended.
    pub(super) fn close_all_unloaded(&mut self) {
        while let Some(uuid) = self.unloaded_watched.open.last().map(|o| o.uuid) {
            self.close_unloaded(uuid);
        }
    }

    /// Stores the root vehicle `id` with all its passengers in its chunk when that is hidden; adds
    /// them to `out` with it.
    fn store_opened(&mut self, id: EntityId, out: &mut Vec<(EntityId, u128, ChunkPos)>) {
        let Some(pos) = self.entities.store.get(id).map(|e| e.pos()) else {
            return;
        };
        let chunk = BlockPos::containing(pos.x, pos.y, pos.z).chunk();
        // A visible chunk whose stored entities are still to come brings it with them, announced.
        let waits = self.chunks.is_loaded_full(chunk) && !self.chunks.entities_loaded(chunk);
        if self.entities.vehicle_of(id).is_some()
            || self.player_passengers(id) > 0
            || self.chunks.visibility(chunk) != Visibility::Hidden && !waits
        {
            return;
        }
        if !self.chunks.is_loaded_full(chunk) || self.chunks.entities_loaded(chunk) {
            // moved to a chunk that is not in memory
            self.unload_hidden_entities(chunk);
            return;
        }
        let (records, members) = self.entity_records(&[id]);
        let mut stored = self.chunks.stored_entities(chunk).to_vec();
        stored.extend(records);
        self.put_entities(chunk, stored);
        for &member in members.iter().rev() {
            if let Some(e) = self.entities.store.get(member) {
                out.push((member, e.uuid(), chunk));
            }
            self.with_lent_entities(|level, ents| ents.despawn_kept(Some(level), member));
            self.entity_nbt.remove(&member);
        }
        self.entities.cut_written(chunk, &[]);
    }
}

/// Whether the stored entity or one of its passengers is `uuid`.
fn holds(nbt: &Compound, uuid: u128) -> bool {
    nbt.get_uuid("UUID") == Some(uuid)
        || matches!(nbt.get("Passengers"), Some(Tag::List(list))
            if list.0.iter().any(|p| matches!(p, Tag::Compound(p) if holds(p, uuid))))
}
