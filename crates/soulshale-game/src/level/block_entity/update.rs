//! Prepare block entity replacements before committing a plugin block update.

use super::{
    BlockEntity, BlockPos, BlockState, Compound, Level, Tag, foreign_key, foreign_of, load,
    new_block_entity, save, saved_components,
};
use crate::block::chest_loot::loot_mut;
use crate::level::update;
use crate::state::block::loot::RECORDS_KEY;
use soulshale_item::item_nbt::{component_from_nbt, stack_from_nbt};
use soulshale_protocol::components_nbt::type_by_name;
use soulshale_protocol::text::Component;

impl Level {
    /// Apply top-level replacements and deletions to the target block as one change.
    /// No callbacks run between the chunk write and installing the prepared entity.
    /// `id`, `x`, `y` and `z` in `fields` are ignored. An error says which data the block would
    /// not keep as given; nothing changed then.
    pub fn update_block_state(
        &mut self,
        pos: BlockPos,
        state: BlockState,
        flags: u32,
        fields: &Compound,
        remove: &[&str],
    ) -> Result<bool, String> {
        let Some(old) = self.loaded_block(pos) else {
            return Ok(false);
        };
        if !self.in_height(pos.y) {
            return Ok(false);
        }
        let replace = state.block() != old.block();
        let data = fields.iter().any(|(key, _)| !metadata(key)) || !remove.is_empty();
        let prepared = if data {
            Some(self.prepare_entity(pos, state, replace, fields, remove)?)
        } else {
            None
        };
        let install = |level: &mut Self, old: BlockState| {
            let removed = if replace {
                let entity = level.block_entities.remove(pos);
                if old.block().info().block_entity != u16::MAX
                    && entity.is_none()
                    && let Some(entries) = level.chunks.block_entities_mut(pos.chunk())
                {
                    entries.retain(|d| d.pos != pos);
                }
                entity
            } else {
                None
            };
            if let Some((entity, nbt)) = prepared {
                level.install_entity(pos, entity, &nbt, removed.as_ref(), old);
                level.block_entities.touch(pos.chunk());
                crate::block::technical::structure_block::loaded(level, pos);
                level.send_block_entity_updated(pos);
            } else if replace {
                level.block_entity_placed(state, pos);
                level.finish_removal(pos, old, removed.as_ref());
            }
            true
        };
        if old == state {
            return Ok(install(self, old));
        }
        Ok(self.change_block(
            pos,
            state,
            flags | update::SKIP_BLOCK_ENTITY_SIDEEFFECTS,
            crate::level::UPDATE_LIMIT,
            install,
        ))
    }

    fn prepare_entity(
        &self,
        pos: BlockPos,
        state: BlockState,
        replace: bool,
        fields: &Compound,
        remove: &[&str],
    ) -> Result<(BlockEntity, Compound), String> {
        let no_data = || format!("{} holds no data", state.block().name());
        let mut nbt = if replace {
            save(&new_block_entity(state).ok_or_else(no_data)?, state, pos)
        } else {
            self.block_entity(pos)
                .and_then(|_| self.block_entity_nbt(pos))
                .ok_or_else(no_data)?
        };
        for key in remove {
            if metadata(key) || fields.get(key).is_some() {
                return Err(format!("`{key}` cannot be removed"));
            }
            nbt.remove(key);
        }
        for (key, value) in fields.iter().filter(|(key, _)| !metadata(key)) {
            nbt.insert(key, value.clone());
        }
        if let Some(Tag::List(entries)) = nbt.get_mut("Items") {
            entries.0.sort_by_key(|t| {
                t.as_compound()
                    .and_then(|c| c.get("Slot"))
                    .and_then(Tag::as_i64)
            });
        }
        // The disk loader is tolerant: invalid slots, components and unknown fields may
        // silently disappear. Reject a lossy conversion before changing either object.
        let mut entity = load(self.game_data(), state, &nbt).ok_or_else(no_data)?;
        let mut saved = save(&entity, state, pos);
        self.listener_uuids(&entity, &mut saved);
        if !matches!(entity, BlockEntity::CopperGolemStatue(_))
            && let Some(c) = saved_components(&nbt)
        {
            saved.insert("components", c);
        }
        let table = saved.get("LootTable").is_some();
        for (key, value) in nbt.iter() {
            // Saved only next to a loot table, as on Paper.
            let unsaved = !table && matches!(key, "LootTable" | "LootTableSeed" | RECORDS_KEY);
            if foreign_key(key) || unsaved {
                continue;
            }
            let kept = match saved.get(key) {
                Some(actual) => equivalent(key, value, actual),
                None => omitted_default(key, value),
            };
            if !kept {
                let block = state.block().name();
                return Err(format!("{block} does not keep `{key}` as given"));
            }
        }
        if let Some(key) = remove.iter().find(|key| saved.get(key).is_some()) {
            return Err(format!("`{key}` cannot be removed"));
        }
        let mut bytes = Vec::new();
        soulshale_nbt::write::write_named("", &nbt, &mut bytes)
            .map_err(|e| format!("the data cannot be saved: {e}"))?;
        let mut budget = soulshale_nbt::Budget::input(bytes.len());
        soulshale_nbt::read::read_named(&mut bytes.as_slice(), &mut budget)
            .map_err(|e| format!("the data cannot be saved: {e}"))?;
        // The seed of data without a table is not saved, so `BlockState.update` loses it.
        if !table && let Some(Some(loot)) = loot_mut(&mut entity) {
            loot.seed = 0;
        }
        if !replace && let Some(live) = self.block_entity(pos) {
            super::runtime::keep_loot(live, &mut entity);
        }
        Ok((entity, nbt))
    }

    pub(super) fn finish_removal(
        &mut self,
        pos: BlockPos,
        old: BlockState,
        removed: Option<&BlockEntity>,
    ) {
        match removed {
            Some(BlockEntity::Jukebox(_)) => crate::block::jukebox::removed(self, pos, old),
            Some(BlockEntity::Beacon(_)) => crate::block::beacon::removed(self, pos),
            _ => {}
        }
    }

    pub(super) fn install_entity(
        &mut self,
        pos: BlockPos,
        entity: BlockEntity,
        nbt: &Compound,
        removed: Option<&BlockEntity>,
        old: BlockState,
    ) {
        let previous_auto = match self.block_entities.get(pos) {
            Some(BlockEntity::CommandBlock(c)) => Some(c.auto),
            _ => None,
        };
        let statue = matches!(entity, BlockEntity::CopperGolemStatue(_));
        let sign = match &entity {
            BlockEntity::Sign(sign) if sign.allow_op_features => Some(sign.clone()),
            _ => None,
        };
        self.block_entities.insert(pos, entity);
        if !statue {
            self.block_entities
                .set_kept_components(pos, saved_components(nbt));
        }
        self.block_entities.set_kept_foreign(pos, foreign_of(nbt));
        self.finish_removal(pos, old, removed);
        if let Some(mut sign) = sign {
            crate::block::sign::resolve_lines(self, pos, &mut sign);
            if let Some(BlockEntity::Sign(current)) = self.block_entity_mut(pos) {
                *current = sign;
            }
        }
        crate::block::technical::command_block::loaded(self, pos, previous_auto);
    }
}

/// What the block and its position say already.
fn metadata(key: &str) -> bool {
    matches!(key, "id" | "x" | "y" | "z")
}

fn omitted_default(key: &str, value: &Tag) -> bool {
    match value {
        Tag::List(list) => key == "Items" && list.0.is_empty(),
        Tag::Compound(c) => {
            c.is_empty() && matches!(key, "lock" | "components" | "Book" | "RecordItem" | "item")
        }
        Tag::Long(0) => key == "LootTableSeed",
        _ => false,
    }
}

/// Whether nothing given is lost in what is saved under `key`: the block may add defaults and
/// write numbers and texts in its own form.
fn equivalent(key: &str, given: &Tag, saved: &Tag) -> bool {
    match (given, saved) {
        (Tag::Compound(x), Tag::Compound(y))
            if x.iter()
                .all(|(k, v)| y.get(k).is_some_and(|other| equivalent(k, v, other)))
                || same_item(x, y) =>
        {
            true
        }
        (Tag::List(x), Tag::List(y)) => {
            x.0.len() == y.0.len()
                && x.0
                    .iter()
                    .zip(&y.0)
                    .all(|(given, saved)| equivalent(key, given, saved))
        }
        _ => given == saved || same_whole_number(given, saved) || same_text(key, given, saved),
    }
}

fn same_whole_number(given: &Tag, saved: &Tag) -> bool {
    let whole = |t: &Tag| match t {
        Tag::Byte(_) | Tag::Short(_) | Tag::Int(_) | Tag::Long(_) => t.as_i64(),
        _ => None,
    };
    whole(given).is_some() && whole(given) == whole(saved)
}

/// The same text component in another form, such as `{text:"a"}` for `"a"`.
fn same_text(key: &str, given: &Tag, saved: &Tag) -> bool {
    matches!(key, "messages" | "filtered_messages" | "CustomName")
        && Component::try_from_nbt(given)
            .is_ok_and(|given| Component::try_from_nbt(saved).is_ok_and(|saved| given == saved))
}

/// Whether an item reads back whole though its saved form spells it differently: a count of 1
/// or a component's default written out, components in another order.
fn same_item(given: &Compound, saved: &Compound) -> bool {
    let number =
        |c: &Compound, key: &str, default: Option<i64>| c.get(key).map_or(default, Tag::as_i64);
    let known = |key: &str| matches!(key, "id" | "count" | "components" | "Slot");
    let whole = match given.get("components") {
        None => true,
        Some(Tag::Compound(components)) => {
            components
                .iter()
                .all(|(key, value)| match key.strip_prefix('!') {
                    Some(name) => type_by_name(name).is_some(),
                    None => {
                        type_by_name(key).is_some_and(|t| component_from_nbt(t, value).is_some())
                    }
                })
        }
        Some(_) => false,
    };
    whole
        && given.iter().all(|(key, _)| known(key))
        && number(given, "count", Some(1)) == number(saved, "count", Some(1))
        && number(given, "Slot", None) == number(saved, "Slot", None)
        && !stack_from_nbt(saved).is_empty()
        && stack_from_nbt(given) == stack_from_nbt(saved)
}
