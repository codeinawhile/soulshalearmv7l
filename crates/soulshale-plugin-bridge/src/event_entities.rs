//! The entities a plugin callback inside the game reaches: those its event lends or its level
//! holds, and the writes on them.

use soulshale_abi::Uuid;
use soulshale_game::entities::Entities;
use soulshale_game::hooks::{DamageWorld, LentWrites};
use soulshale_game::level::Level;
use soulshale_nbt::{Compound, Tag};
use soulshale_plugin_host::api::{Error, Result};
use soulshale_world::entity::EntityId;

use super::{LevelView, ReadWorld, entity_ops, player_props};

impl LevelView<'_> {
    /// The item entity `entity` a block drop event announces: nothing else holds it before it
    /// joins the world, so its handlers change all of it at once. Not in a spawn event, which
    /// has the entity's plugin data out.
    pub(super) fn waiting_item(&mut self, entity: Uuid) -> Option<(&mut Entities, EntityId)> {
        if self.entity_data.is_some() {
            return None;
        }
        let entities = if self.level_mut.is_some() {
            &mut *self.level_mut.as_deref_mut()?.entities
        } else {
            self.event_entities().ok()?
        };
        let id = entities.store.by_uuid(entity.to_u128())?;
        (entities.unadded.contains(&id) && entities.item(id).is_some()).then_some((entities, id))
    }

    /// Removes the item entity `entity` at once, where the event lets it: one a drop event
    /// announces, and a lying one in a damage event of a tick. Another entity may be in the
    /// middle of its step there.
    pub(super) fn remove_event_item(&mut self, entity: Uuid) -> Option<Result<()>> {
        if let Some((entities, id)) = self.waiting_item(entity) {
            entities.despawn_unspawned(id);
            return Some(Ok(()));
        }
        let Some(DamageWorld::Split(level, entities)) = &mut self.damage else {
            return None;
        };
        let id = entities.store.by_uuid(entity.to_u128())?;
        entities.item(id)?;
        let done = entity_ops::remove_in_event(entities, *level, entity.to_u128());
        Some(done.map_err(Error::code))
    }

    pub(super) fn merge_event_nbt(&mut self, entity: Uuid, nbt: &Compound) -> Result<()> {
        let (seeds, data) = (crate::seeds_of(self), crate::game_data_of(self));
        if let Some((entities, id)) = self.waiting_item(entity) {
            // An item fires no events when it takes data.
            return entity_ops::merge_nbt_into(None, entities, id, &seeds, data.as_deref(), nbt)
                .map_err(Error::code);
        }
        if nbt.len() != 1 {
            return Err(Error::wrong_owner());
        }
        let uuid = entity.to_u128();
        // `Item.setItemStack` with no item, at once as a load of another item.
        if nbt.get("Item").is_some()
            && let Ok(entities) = self.event_entities()
            && let Some(id) = entities.store.by_uuid(uuid)
            && entity_ops::empties_item(entities, id, nbt)
        {
            return Ok(());
        }
        if let Some(tag) = nbt.get("respawn") {
            let respawn = entity_ops::respawn_config(tag).map_err(Error::code)?;
            let survival = if self.lent_play(uuid).is_some() {
                self.acting_player(uuid)?
                    .survival_mut()
                    .ok_or_else(Error::wrong_owner)?
            } else {
                let entities = self.event_entities()?;
                let id = player_props::any_entity(entities, uuid).map_err(Error::code)?;
                &mut entities
                    .player_mut(id)
                    .ok_or_else(Error::wrong_owner)?
                    .survival
            };
            survival.respawn = respawn;
            return Ok(());
        }
        // The pickup of an item goes on, or not, with the delay its handlers set.
        if let Some(delay) = soulshale_game::mob::nbt_get_int(nbt, "PickupDelay") {
            let entities = self.event_entities()?;
            let id = entities.store.by_uuid(uuid);
            let item = id.and_then(|id| entities.item_mut(id));
            // `getShortOr`: the low 16 bits.
            item.ok_or_else(Error::wrong_owner)?.pickup_delay = delay as i16;
            return Ok(());
        }
        let Some(Tag::List(tags)) = nbt.get("Tags") else {
            return Err(Error::wrong_owner());
        };
        let entities = self.event_entities()?;
        let id = player_props::any_entity(entities, uuid).map_err(Error::code)?;
        entity_ops::set_tags(entities, id, tags).map_err(Error::code)
    }

    pub(super) fn event_level(&mut self) -> Result<&mut soulshale_game::level::Level> {
        let level = match (&mut self.peers, &mut self.damage) {
            (Some(level), _) => Some(&mut **level),
            (None, Some(DamageWorld::Level(level))) => Some(&mut **level),
            _ => match (&mut self.play, &mut self.lent) {
                (Some(play), _) => play.level_mut(),
                (None, Some((_, lent))) => lent.play_mut().and_then(|play| play.level_mut()),
                (None, None) => None,
            },
        };
        level.ok_or_else(Error::wrong_owner)
    }

    /// The level of an event between two steps of its entities ([`LentWrites::Released`]).
    pub(super) fn released_level(&mut self) -> Option<&mut Level> {
        match &mut self.damage {
            Some(DamageWorld::Level(level)) if self.writes == LentWrites::Released => Some(level),
            _ => None,
        }
    }

    pub(super) fn event_entities(&mut self) -> Result<&mut Entities> {
        if self.lends_entities() {
            return Ok(self.lent_split()?.1);
        }
        Ok(&mut *self.event_level()?.entities)
    }

    /// Whether the event lends its entities next to the level, not the whole level.
    fn lends_entities(&self) -> bool {
        self.peers.is_none()
            && (self.lent_entities.is_some() || matches!(self.damage, Some(DamageWorld::Split(..))))
    }

    /// The entities the event lends and the level they are lent out of.
    fn lent_split(&mut self) -> Result<(Option<&Level>, &mut Entities)> {
        if let Some(entities) = self.lent_entities.as_deref_mut() {
            return Ok((self.world.level, entities));
        }
        match &mut self.damage {
            Some(DamageWorld::Split(level, entities)) => Ok((*level, entities)),
            _ => Err(Error::wrong_owner()),
        }
    }

    /// Runs `f` on the entities the event lends and the level they are lent out of.
    pub(super) fn with_event_entities<R>(
        &mut self,
        f: impl FnOnce(Option<&Level>, &mut Entities) -> R,
    ) -> Result<R> {
        if self.lends_entities() {
            let (level, entities) = self.lent_split()?;
            return Ok(f(level, entities));
        }
        let level = self.event_level()?;
        Ok(level.with_lent_entities(|level, entities| f(Some(level), entities)))
    }
}
