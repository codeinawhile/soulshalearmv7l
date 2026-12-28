//! All slots of a player for plugins (`holder::PLAYER`, `player_stamps`): the inventory, the cursor,
//! the crafting grid and the ender chest, and where an event has them.
//!
//! No item exists twice here: a write replaces the live stack, wherever it is. The event of a
//! click holds the open menu apart from its player's inventory, so the cursor is read and written
//! there. A menu over another player's slots
//! ([`soulshale_game::hooks::LentMenu::storage_owner`]) shows that player's inventory, which the
//! click changes next: a write to it applies at once, or an item the plugin moved away would still
//! be in the slot that is clicked.

use soulshale_abi::Uuid;
use soulshale_command_exec::items::{self, EntitySlot};
use soulshale_game::entities::Entities;
use soulshale_game::inventory::PlayerInventory;
use soulshale_game::item::ItemStack;
use soulshale_game::menu::MenuSlots;
use soulshale_gamedata::GameData;
use soulshale_plugin_host::api::{Error, Result};
use soulshale_plugin_host::stamp;
use soulshale_world::entity::EntityId;

use super::{LevelView, PluginWorld, ReadWorld, inventories};

/// The slots of a player: 41 of its inventory, the cursor, 4 of its crafting grid, 27 of its ender
/// chest.
pub(crate) const SLOTS: usize = 73;
/// The slots of an `ENTITY` holder that is a player.
pub(super) const INVENTORY: usize = 41;

/// The slot `i` of the [`SLOTS`].
fn slot(i: usize) -> Option<EntitySlot> {
    Some(match i {
        0..INVENTORY => EntitySlot::Inventory(i),
        INVENTORY => EntitySlot::Cursor,
        42..46 => EntitySlot::Craft(i - 42),
        46..SLOTS => EntitySlot::EnderChest(i - 46),
        _ => return None,
    })
}

/// The slots from `first` on, with a stack of `new` for each.
fn each(first: usize, new: Vec<ItemStack>) -> impl Iterator<Item = (EntitySlot, ItemStack)> {
    (first..)
        .zip(new)
        .filter_map(|(i, stack)| Some((slot(i)?, stack)))
}

/// Whether only the player's own menu has the slot.
fn in_menu(slot: EntitySlot) -> bool {
    matches!(slot, EntitySlot::Cursor | EntitySlot::Craft(_))
}

/// The inventory of the player `uuid`, whose data has to be in `entities`: while its own action has
/// it, nothing here tells what it holds.
pub(super) fn inventory(entities: &Entities, uuid: Uuid) -> Result<(EntityId, &PlayerInventory)> {
    let id = entities
        .player_by_uuid(uuid.to_u128())
        .ok_or_else(|| Error::not_found("no such player in this world"))?;
    let data = entities.player(id).ok_or_else(Error::wrong_owner)?;
    Ok((id, &data.inventory))
}

/// The slots of a player as an event has them.
pub(crate) struct PlayerSlots<'a> {
    inventory: &'a PlayerInventory,
    /// The player's inventory slots or its ender chest, where a menu of another one shows them.
    shown: Option<(&'a dyn MenuSlots, bool)>,
    /// The cursor; `None` where nobody can read it.
    cursor: Option<&'a ItemStack>,
}

impl PlayerSlots<'_> {
    fn get(&self, slot: EntitySlot) -> Option<&ItemStack> {
        match (slot, self.shown) {
            (EntitySlot::Cursor, _) => self.cursor,
            (EntitySlot::Inventory(i @ 0..36), Some((slots, false)))
            | (EntitySlot::EnderChest(i), Some((slots, true))) => Some(slots.item(i)),
            _ => items::player_slot_ref(self.inventory, slot),
        }
    }

    /// A copy of the stack in `slot`.
    pub(super) fn stack(&self, slot: EntitySlot) -> Result<ItemStack> {
        self.get(slot).cloned().ok_or_else(Error::wrong_owner)
    }

    /// Copies of the stacks of the slots `slots`, numbered as [`slot`] does.
    pub(super) fn stacks(&self, slots: std::ops::Range<usize>) -> Result<Vec<ItemStack>> {
        slots
            .filter_map(slot)
            .map(|slot| self.stack(slot))
            .collect()
    }

    /// The inventory.
    pub(super) fn inventory(&self) -> &PlayerInventory {
        self.inventory
    }
}

/// The stamps of a player's stacks (`player_stamps`).
pub(crate) fn stamp_player(player: &PlayerSlots<'_>, out: &mut [u64]) -> Result<()> {
    if out.len() > SLOTS {
        return Err(Error::invalid("a player has 73 stamped slots"));
    }
    for (i, stamp) in out.iter_mut().enumerate() {
        let stack = slot(i).and_then(|slot| player.get(slot));
        // 0: read it.
        *stamp = stack.map_or(0, |stack| stamp::keyed(stack).max(1));
    }
    Ok(())
}

impl<'a> From<&'a PlayerInventory> for PlayerSlots<'a> {
    /// The slots of a player whose inventory holds its open menu.
    fn from(inventory: &'a PlayerInventory) -> Self {
        PlayerSlots {
            inventory,
            shown: None,
            cursor: Some(inventory.carried()),
        }
    }
}

impl LevelView<'_> {
    /// The slots of the player `uuid` as the view has them.
    pub(super) fn player_slots(&self, uuid: Uuid) -> Result<PlayerSlots<'_>> {
        let player = uuid.to_u128();
        let own = match self.player_inventory(player) {
            Some(own) => own,
            None => inventory(self.entities()?, uuid)?.1,
        };
        let menu_out = || self.entities().ok()?.menu_out_of(player);
        let cursor = if let Some(lent) = self.lent_ref(player) {
            Some(&lent.slots().state_ref().carried)
        } else if let Some(menu) = menu_out() {
            Some(&menu.carried)
        } else {
            Some(own.carried())
        };
        let shown = self.shown_storage(player).and_then(|ender| {
            let (_, lent) = self.lent.as_ref()?;
            Some((lent.slots(), ender))
        });
        Ok(PlayerSlots {
            inventory: own,
            shown,
            cursor,
        })
    }

    /// Whether the lent menu of another player shows the ender chest (`true`) or the inventory of
    /// `player`; `None` for neither.
    pub(super) fn shown_storage(&self, player: u128) -> Option<bool> {
        let (viewer, lent) = self.lent.as_ref()?;
        let (owner, ender) = lent.storage_owner()?;
        (owner == player && *viewer != player).then_some(ender)
    }

    /// Puts stacks into slots of the player `uuid`: into all or, with `WRONG_OWNER`, into none.
    /// `kept`: they are the stacks that lay there, changed.
    pub(super) fn write_player_slots(
        &mut self,
        uuid: Uuid,
        new: Vec<(EntitySlot, ItemStack)>,
        kept: bool,
    ) -> Result<()> {
        if new.is_empty() {
            return Ok(());
        }
        let data = super::game_data_of(self);
        let data = data.as_deref();
        let player = uuid.to_u128();
        let (stacks, world) = (self.stacks, self.id);
        if self.shown_storage(player).is_some() {
            if new.iter().any(|(slot, _)| in_menu(*slot)) {
                return Err(Error::wrong_owner());
            }
            return self.write_shown(uuid, data, new, kept);
        }
        // The acting player's own menu, which its event lends or its inventory has.
        let menu = self.picker.is_none() && self.player_inventory(player).is_some();
        let cursor_out = self
            .entities()
            .is_ok_and(|entities| entities.menu_out_of(player).is_some())
            && self.lent_ref(player).is_none();
        let refused =
            |slot: EntitySlot| in_menu(slot) && !menu || slot == EntitySlot::Cursor && cursor_out;
        if new.iter().any(|(slot, _)| refused(*slot)) {
            return Err(Error::wrong_owner());
        }
        if let Some(lent) = self.lent_menu(player) {
            for (slot, stack) in new {
                if slot == EntitySlot::Cursor {
                    lent.slots_mut().state().carried = stack;
                } else {
                    put(data, lent.inventory_mut(), slot, stack, kept)?;
                }
            }
        } else {
            let inventory = self.event_inventory(player)?;
            for (slot, stack) in new {
                put(data, inventory, slot, stack, kept)?;
            }
        }
        stacks.link_inventory(world);
        Ok(())
    }

    /// [`Self::write_player_slots`] for the player whose slots the lent menu of another one shows.
    fn write_shown(
        &mut self,
        uuid: Uuid,
        data: Option<&GameData>,
        new: Vec<(EntitySlot, ItemStack)>,
        kept: bool,
    ) -> Result<()> {
        let (stacks, world) = (self.stacks, self.id);
        let ender = self.shown_storage(uuid.to_u128());
        let (_, lent) = self.lent.as_mut().ok_or_else(Error::wrong_owner)?;
        // The owner is in the level the menu holds. Where only the slots it shows are lent, the
        // others have to wait.
        if let Some(entities) = lent.level_mut().map(|level| &mut *level.entities)
            && let Some(id) = entities.player_by_uuid(uuid.to_u128())
            && let Some(owner) = entities.player_mut(id)
        {
            for (slot, stack) in new {
                put(data, &mut owner.inventory, slot, stack, kept)?;
            }
        } else {
            let shown = |slot: EntitySlot| match (slot, ender) {
                (EntitySlot::Inventory(i @ 0..36), Some(false))
                | (EntitySlot::EnderChest(i), Some(true)) => Some(i),
                _ => None,
            };
            let new: Option<Vec<_>> = (new.into_iter())
                .map(|(slot, stack)| Some((shown(slot)?, stack)))
                .collect();
            let slots = lent.slots_mut();
            for (i, stack) in new.ok_or_else(Error::wrong_owner)? {
                slots.container_set_item(data, i, stack);
            }
        }
        stacks.link_inventory(world);
        Ok(())
    }

    /// Puts stacks into the slots of a player from `first` on, numbered as [`slot`] does.
    pub(super) fn write_player(
        &mut self,
        uuid: Uuid,
        first: usize,
        new: Vec<ItemStack>,
    ) -> Result<()> {
        self.write_player_slots(uuid, each(first, new).collect(), false)
    }
}

fn put(
    data: Option<&GameData>,
    inventory: &mut PlayerInventory,
    slot: EntitySlot,
    stack: ItemStack,
    kept: bool,
) -> Result<()> {
    let marks = match slot {
        EntitySlot::Inventory(i) if kept => Some((i, inventory.slot_marks(i))),
        _ => None,
    };
    if !items::player_slot_write(data, inventory, slot, stack, false) {
        return Err(Error::invalid("the slot does not take the stack"));
    }
    if let Some((i, marks)) = marks {
        inventory.note_kept(i, marks, true);
    }
    Ok(())
}

/// Puts stacks into the slots of a player from `first` on of the world its owner lends whole.
pub(super) fn write(
    w: &mut PluginWorld<'_>,
    uuid: Uuid,
    first: usize,
    new: Vec<ItemStack>,
) -> Result<()> {
    let (id, _) = inventory(w.0.entities(), uuid)?;
    if new.is_empty() {
        return Ok(());
    }
    w.link_inventory();
    let level = w.0.level_mut();
    for (slot, stack) in each(first, new) {
        items::slot_put(level, id, slot, stack, false);
    }
    send(w, uuid, id);
    Ok(())
}

/// Sends the changed slots of a player's inventory after a plugin wrote there. A new result of its
/// crafting grid goes to the handlers of `CRAFT_PREPARE` first, as when the player fills it.
pub(super) fn send(w: &mut PluginWorld<'_>, uuid: Uuid, id: EntityId) {
    let due = |p: &soulshale_game::player::PlayerData| {
        p.inventory.container.is_none() && p.inventory.craft_prepare_due()
    };
    if w.0.entities().player(id).is_some_and(due) {
        inventories::craft_prepare(w, id, uuid.to_u128());
    }
    soulshale_game::player::send_inventory(&mut w.0.level_mut().entities, id);
}

/// The type of the menu `uuid` has open (`open_menu_type`); empty without one.
pub(super) fn open_menu_type(w: &impl ReadWorld, uuid: Uuid) -> Result<String> {
    let player = uuid.to_u128();
    let entities = w.entities();
    // What its running action has comes first: its inventory misses that menu.
    if let Some(menu) = w.open_menu(player) {
        return Ok(menu.kind.name().to_owned());
    }
    if let Some(menu) = entities.ok().and_then(|e| e.menu_out_of(player)) {
        return Ok(menu.kind.to_owned());
    }
    if w.lent_inventory(player).is_none() {
        inventory(entities?, uuid)?;
    }
    Ok(String::new())
}

/// The slot of a player that slot `slot` of the open menu of `uuid` shows, as `/item` numbers it.
pub(super) fn menu_place(w: &impl ReadWorld, uuid: Uuid, slot: u32) -> Option<(u128, u32)> {
    let player = uuid.to_u128();
    if let Some(menu) = w.open_menu(player) {
        let (owner, ender, i) = menu.shown_slot(usize::try_from(slot).ok()?)?;
        let owner = match owner {
            Some(id) => w.entities().ok()?.store.get(id)?.uuid(),
            None => player,
        };
        let i = u32::try_from(i).ok()?;
        return Some((owner, if ender { i + 200 } else { i }));
    }
    // No menu, or one nobody can read here.
    if !open_menu_type(w, uuid).ok()?.is_empty() {
        return None;
    }
    let number = match slot {
        1..=4 => 500 + (slot - 1),
        5..=8 => 100 + (8 - slot),
        9..=35 => slot,
        36..=44 => slot - 36,
        45 => 99,
        _ => return None,
    };
    Some((player, number))
}

#[cfg(test)]
#[path = "player_slots_tests.rs"]
mod tests;
