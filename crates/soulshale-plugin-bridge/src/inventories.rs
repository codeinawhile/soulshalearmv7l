//! `soulshale.inventories` for plugins: slots of entities (as `/item` names them),
//! `/give`, plugin menus and the containers they share.

use soulshale_data::names;
use soulshale_plugin_host::lockcheck::CheckedMutex;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError};

use soulshale_abi::inventories::{
    AnvilState, Holder, MenuSpec, MerchantMenuInfo, MerchantOffer, SlotContent, SlotItem,
    give_effect,
};
use soulshale_abi::{ItemStack as Handle, Key, Uuid, status};
use soulshale_data::registry::qualify;
use soulshale_game::advancements::{TriggerContext, predicate::EntityView};
use soulshale_game::entities::Entities;
use soulshale_game::item::ItemStack;
use soulshale_game::menu::{self, MenuSlots, SharedContainer};
use soulshale_game::mob::Kind;
use soulshale_plugin_host::api::{
    Caller, Error, InventoriesGlobal, InventoriesRead, InventoriesWrite, Result,
    calling_plugin_number, generate, may_use_handle,
};
use soulshale_protocol::packets::play::clientbound::ContainerSetSlot;
use soulshale_world::entity::EntityId;

use super::items::Stacks;
use super::player_slots::{self, PlayerSlots};
use super::{LevelView, PluginWorld, ReadWorld, holders, menu_extras};
use soulshale_command_exec::items;
use soulshale_command_exec::items::EntitySlot;
use soulshale_game::hooks::{LentMenu, LentWrites};
use soulshale_game::inventory::PlayerInventory;

/// The longest menu title in bytes.
pub(super) const MAX_TITLE: usize = 32 * 1024;
/// The most containers plugins hold at once: plugins that never release theirs cannot grow
/// the server's memory without bound.
const MAX_CONTAINERS: usize = 1 << 16;
/// The most slots of a container (a large chest).
const MAX_CONTAINER_SLOTS: u32 = 54;

/// The containers of plugin menus (`inventories.create_container`) by handle.
#[derive(Debug, Default)]
pub struct Containers {
    /// The server drains these viewer notifications with its global tasks.
    pub clicks: std::sync::OnceLock<soulshale_platform::thread::mailbox::Sender<(u32, u128)>>,
    by_handle: CheckedMutex<HashMap<u64, OwnedContainer>>,
    last: AtomicU64,
}

/// A container with the number of the plugin that made it (`None`: the server).
type OwnedContainer = (Option<u32>, Arc<SharedContainer>);

impl Containers {
    fn map(
        &self,
    ) -> soulshale_plugin_host::lockcheck::CheckedMutexGuard<'_, HashMap<u64, OwnedContainer>> {
        self.by_handle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn create(&self, plugin: Option<u32>, size: u32) -> Result<u64> {
        if size == 0 || size > MAX_CONTAINER_SLOTS {
            return Err(Error::invalid("a container has 1 to 54 slots"));
        }
        let mut map = self.map();
        if map.len() >= MAX_CONTAINERS {
            return Err(Error::code(status::LIMIT));
        }
        let handle = self.last.fetch_add(1, Ordering::Relaxed) + 1;
        map.insert(handle, (plugin, SharedContainer::new(size as usize)));
        Ok(handle)
    }

    fn release(&self, plugin: Option<u32>, handle: u64) -> Result<()> {
        self.get(plugin, handle)?;
        let gone = self.map().remove(&handle);
        gone.map(drop).ok_or_else(no_container)
    }

    /// A container `plugin` made.
    pub(super) fn get(&self, plugin: Option<u32>, handle: u64) -> Result<Arc<SharedContainer>> {
        let (owner, container) = self.map().get(&handle).cloned().ok_or_else(no_container)?;
        if may_use_handle(plugin, owner) {
            Ok(container)
        } else {
            Err(no_container())
        }
    }

    /// A container of the plugin whose owner-bound call runs on this thread.
    pub(super) fn called(&self, handle: u64) -> Result<Arc<SharedContainer>> {
        self.get(calling_plugin_number(), handle)
    }
}

fn no_container() -> Error {
    Error::not_found("no such container of the plugin")
}

/// A player or another entity of a world by UUID.
pub(super) fn entity(entities: &Entities, uuid: u128) -> Result<EntityId> {
    entities
        .store
        .by_uuid(uuid)
        .ok_or_else(|| Error::not_found("no such entity in this world"))
}

/// A player of a world by UUID.
fn player(entities: &Entities, uuid: u128) -> Result<EntityId> {
    entities
        .player_by_uuid(uuid)
        .ok_or_else(|| Error::not_found("no such player in this world"))
}

/// The player `uuid`, whose menu may open or close now: that of a player whose own event runs
/// this command waits for the event's end ([`Entities::menu_in_use`]).
pub(super) fn viewer(entities: &Entities, uuid: u128) -> Result<EntityId> {
    let id = player(entities, uuid)?;
    if entities.menu_in_use(id) {
        return Err(Error::wrong_owner());
    }
    Ok(id)
}

/// The slot of an entity named as `/item` names it (`SlotArgument`: one slot only). Plugins also
/// reach the inventory of an allay, which has no slot for commands.
pub(super) fn entity_slot(entities: &Entities, id: EntityId, name: &str) -> Result<EntitySlot> {
    match soulshale_command::slot_range(name).as_deref() {
        Some(&[index]) => items::entity_slot(entities, id, index)
            .or_else(|| {
                let allay = entities.mob(id).is_some_and(|m| m.kind == Kind::Allay);
                (allay && index == 300).then_some(EntitySlot::MobInventory(0))
            })
            .ok_or_else(|| Error::invalid(format!("the entity has no slot {name}"))),
        _ => Err(Error::invalid(format!("{name} is no single slot"))),
    }
}

/// The stack in a slot of an entity (the empty stack for an empty slot).
pub(super) fn slot_stack(w: &impl ReadWorld, holder: u128, slot: &str) -> Result<ItemStack> {
    let entities = w.entities()?;
    let id = entity(entities, holder)?;
    let slot = entity_slot(entities, id, slot)?;
    Ok(items::slot_get(entities, id, slot))
}

impl PluginWorld<'_> {
    pub(super) fn link_inventory(&self) {
        self.1.plugin().item_stacks.link_inventory(self.world_id());
    }
}

/// `setItemSlot`: any stack in any slot (armour slots too, unlike `/item`);
/// [`status::INVALID_ARGUMENT`] when the entity has no such slot. `kept`: it is the stack that lay
/// there, changed.
pub(super) fn set_slot_stack(
    w: &mut PluginWorld<'_>,
    holder: u128,
    slot: &str,
    stack: ItemStack,
    kept: bool,
) -> Result<()> {
    let id = entity(w.0.entities(), holder)?;
    let slot = entity_slot(w.0.entities(), id, slot)?;
    w.link_inventory();
    let level = w.0.level_mut();
    let kept = match slot {
        EntitySlot::Inventory(i) if kept => level
            .entities
            .player(id)
            .map(|p| (i, p.inventory.slot_marks(i))),
        _ => None,
    };
    if !items::slot_put(level, id, slot, stack, false) {
        return Err(Error::invalid("the slot does not take the stack"));
    }
    if let Some((i, marks)) = kept
        && let Some(p) = level.entities.player_mut(id)
    {
        p.inventory.note_kept(i, marks, true);
    }
    player_slots::send(w, Uuid::from_u128(holder), id);
    Ok(())
}

/// `/give`: the count may go up to a hundred stacks; what does not fit drops for the player.
pub(super) fn give_stack(w: &mut PluginWorld<'_>, uuid: u128, stack: &ItemStack) -> Result<()> {
    if stack.is_empty() {
        return Err(Error::invalid("the empty stack cannot be given"));
    }
    let prototype = stack.with_count(1);
    let max = soulshale_game::item::max_stack_size(&prototype);
    if stack.count < 1 || stack.count > max.saturating_mul(100) {
        return Err(Error::invalid("the count is more than a hundred stacks"));
    }
    let id = player(w.0.entities(), uuid)?;
    w.link_inventory();
    let level = w.0.level_mut();
    items::give_to(level, id, &prototype, stack.count, max);
    Ok(())
}

/// Opens a plugin menu like `ServerPlayer.openMenu`; returns the container id. `items` holds
/// the stacks by slot.
pub(super) fn open_menu(
    w: &mut PluginWorld<'_>,
    uuid: u128,
    menu_type: &str,
    title: soulshale_plugin_host::Text<'_>,
    items: impl IntoIterator<Item = (usize, ItemStack)>,
    shared: Option<&Arc<SharedContainer>>,
    placeless: bool,
) -> Result<u32> {
    if title.as_str().len() > MAX_TITLE {
        return Err(Error::invalid("the title is too long"));
    }
    let name = qualify(menu_type);
    let kind = menu::plugin_kind(&name)
        .ok_or_else(|| Error::invalid(format!("{menu_type} is no plugin menu type")))?;
    if let Some(shared) = shared {
        if shared.size() < kind.container_slots() {
            return Err(Error::invalid("the container is smaller than the menu"));
        }
        let id = viewer(w.0.entities(), uuid)?;
        let title = super::component(title);
        let container = menu::open_shared(w.0.level_mut(), id, kind, title, shared)
            .ok_or_else(|| Error::not_found("the player cannot open a menu now"))?;
        return u32::try_from(container).map_err(|_| Error::code(status::ERROR));
    }
    let mut stacks = vec![ItemStack::EMPTY; kind.container_slots()];
    for (slot, stack) in items {
        *stacks
            .get_mut(slot)
            .ok_or_else(|| Error::invalid("a slot is outside the menu"))? = stack;
    }
    let id = viewer(w.0.entities(), uuid)?;
    let title = super::component(title);
    let open = if placeless && matches!(kind, menu::MenuKind::Grindstone | menu::MenuKind::Loom) {
        menu::open_placeless
    } else {
        menu::open_plugin
    };
    let container = open(w.0.level_mut(), id, kind, title, stacks)
        .ok_or_else(|| Error::not_found("the player cannot open a menu now"))?;
    u32::try_from(container).map_err(|_| Error::code(status::ERROR))
}

/// The stack in a slot of a player's open menu.
pub(super) fn menu_stack(w: &impl ReadWorld, uuid: u128, slot: u32) -> Result<ItemStack> {
    let entities = w.entities()?;
    let id = player(entities, uuid)?;
    let slot = usize::try_from(slot).map_err(|_| Error::invalid("slot out of range"))?;
    menu::open_menu_item(w.level()?, entities, id, slot)
        .ok_or_else(|| Error::invalid("the open menu has no such slot"))
}

/// Puts a stack into a slot of a player's open menu (`Slot.set`) and sends the slot.
pub(super) fn set_menu_stack(
    w: &mut PluginWorld<'_>,
    uuid: u128,
    slot: u32,
    stack: ItemStack,
) -> Result<()> {
    let w_data = crate::game_data_of(&*w);
    let id = player(w.0.entities(), uuid)?;
    let slot = usize::try_from(slot).map_err(|_| Error::invalid("slot out of range"))?;
    let stacks = &w.1.plugin().item_stacks;
    let world = w.world_id();
    let set = menu::with_open_menu(w.0.level_mut(), id, |slots, sink| {
        if slot >= slots.slot_count() {
            return false;
        }
        stacks.link_inventory(world);
        slots.container_set_item(w_data.as_deref(), slot, stack);
        let current = slots.item(slot).clone();
        let state = slots.state();
        state.set_remote(slot, &current);
        let state_id = state.next_state_id();
        sink.send(&ContainerSetSlot {
            container_id: state.container_id,
            state_id,
            slot: i16::try_from(slot).unwrap_or(0),
            item: current,
        });
        true
    })
    .ok_or_else(|| Error::has_none("the player has no open menu"))?;
    if !set {
        return Err(Error::invalid("the open menu has no such slot"));
    }
    craft_prepare(w, id, uuid);
    Ok(())
}

/// `CraftingContainer.setItem` calls `slotsChanged` at once: Bukkit's `PrepareItemCraftEvent` of
/// the new result comes within the call.
pub(super) fn craft_prepare(w: &mut PluginWorld<'_>, id: EntityId, uuid: u128) {
    let dimension = w.0.dimension().to_owned();
    let hooks = w.1.hooks(&dimension);
    menu::craft_prepare_now(w.0.level_mut(), id, &hooks, uuid);
}

/// `AbstractContainerMenu.broadcastChanges` as a plugin asks for it: the changed slots of
/// the player's inventory are sent and fire `INVENTORY_SLOT_CHANGE` and their
/// `inventory_changed` triggers now; what they complete is awarded.
fn broadcast_changes(w: &mut PluginWorld<'_>, uuid: u128) -> Result<()> {
    let id = player(w.0.entities(), uuid)?;
    let global = w.1;
    let parts = global.parts();
    let mut env = super::player_props::env(w, &parts);
    items::sync_inventory(env.level, id);
    let dimension = global.parts().world.dimensions.name_or_overworld(env.world);
    global.settle_advancements(&mut env, dimension);
    Ok(())
}

/// `InventoryView.setTitle`: the open container menu's screen opens again with the title.
fn set_menu_title(
    w: &mut PluginWorld<'_>,
    uuid: u128,
    title: soulshale_plugin_host::Text<'_>,
) -> Result<()> {
    if title.as_str().len() > MAX_TITLE {
        return Err(Error::invalid("the title is too long"));
    }
    let id = player(w.0.entities(), uuid)?;
    menu::set_title(w.0.level_mut(), id, super::component(title))
        .ok_or_else(|| Error::has_none("the player has no open menu"))
}

/// `HumanEntity.setItemOnCursor`.
fn set_menu_cursor(w: &mut PluginWorld<'_>, uuid: u128, stack: ItemStack) -> Result<()> {
    let id = player(w.0.entities(), uuid)?;
    w.link_inventory();
    menu::set_cursor(w.0.level_mut(), id, stack)
        .ok_or_else(|| Error::not_found("no such player in this world"))
}

/// The stack on a player's cursor as a new handle.
fn cursor_handle(stacks: &Stacks, w: &impl ReadWorld, uuid: Uuid) -> Result<Handle> {
    let entities = w.entities()?;
    let id = player(entities, uuid.to_u128())?;
    let stack = menu::cursor(entities, id)
        .ok_or_else(|| Error::not_found("no such player in this world"))?;
    stacks.insert(stack)
}

/// `ServerPlayer.closeContainer` of a player's open container menu.
pub(super) fn close_menu(w: &mut PluginWorld<'_>, uuid: u128) -> Result<()> {
    let id = viewer(w.0.entities(), uuid)?;
    if menu::close_any_for(w.0.level_mut(), id) {
        Ok(())
    } else {
        Err(Error::has_none("the player has no open menu"))
    }
}

/// `what` for a player without such an open menu, or that the player is not there at all.
pub(super) fn no_menu(w: &impl ReadWorld, uuid: Uuid, what: &'static str) -> Error {
    let known = || player(w.entities()?, uuid.to_u128());
    known().map_or_else(|error| error, |_| Error::has_none(what))
}

/// A data slot of a player's open menu.
fn menu_data(w: &impl ReadWorld, uuid: Uuid, index: u32) -> Result<i32> {
    let menu = w
        .open_menu(uuid.to_u128())
        .ok_or_else(|| no_menu(w, uuid, "the player has no open menu"))?;
    menu::open_menu_data(w.level()?, menu, index as usize)
        .ok_or_else(|| Error::invalid("the open menu has no such data slot"))
}

/// The name typed into a player's open anvil menu.
fn anvil_text(w: &impl ReadWorld, uuid: Uuid) -> Result<String> {
    w.open_menu(uuid.to_u128())
        .and_then(menu::anvil_text)
        .ok_or_else(|| no_menu(w, uuid, "the player has no open anvil"))
}

/// The anvil fields of a player's open anvil menu.
fn anvil_state(w: &impl ReadWorld, uuid: Uuid) -> Result<AnvilState> {
    let f = w
        .open_menu(uuid.to_u128())
        .and_then(menu::anvil_fields)
        .ok_or_else(|| no_menu(w, uuid, "the player has no open anvil"))?;
    Ok(AnvilState {
        size: u32::try_from(size_of::<AnvilState>()).unwrap_or(u32::MAX),
        repair_item_count_cost: f.repair_item_count_cost,
        maximum_repair_cost: f.maximum_repair_cost,
        bypass_enchantment_level_restriction: u32::from(f.bypass_enchantment_level_restriction),
    })
}

/// A slot of an entity as a new handle.
fn slot_handle(stacks: &Stacks, w: &impl ReadWorld, holder: Uuid, slot: &str) -> Result<Handle> {
    stacks.insert(slot_stack(w, holder.to_u128(), slot)?)
}

/// A slot of a player's open menu as a new handle.
fn menu_handle(stacks: &Stacks, w: &impl ReadWorld, player: Uuid, slot: u32) -> Result<Handle> {
    stacks.insert(menu_stack(w, player.to_u128(), slot)?)
}

impl InventoriesRead for PluginWorld<'_> {
    fn slot(&self, holder: Uuid, slot: &str) -> Result<Handle> {
        slot_handle(&self.1.plugin().item_stacks, self, holder, slot)
    }

    fn open_menu_type(&self, player: Uuid) -> Result<String> {
        player_slots::open_menu_type(self, player)
    }

    fn menu_slot(&self, player: Uuid, slot: u32) -> Result<Handle> {
        menu_handle(&self.1.plugin().item_stacks, self, player, slot)
    }

    fn menu_cursor(&self, player: Uuid) -> Result<Handle> {
        cursor_handle(&self.1.plugin().item_stacks, self, player)
    }

    fn menu_data(&self, player: Uuid, index: u32) -> Result<i32> {
        menu_data(self, player, index)
    }

    fn anvil_text(&self, player: Uuid) -> Result<String> {
        anvil_text(self, player)
    }

    fn anvil(&self, player: Uuid) -> Result<AnvilState> {
        anvil_state(self, player)
    }

    fn menu_recipe(&self, player: Uuid) -> Result<Key> {
        menu_extras::menu_recipe(self, player)
    }

    fn merchant(&self, player: Uuid) -> Result<MerchantMenuInfo> {
        menu_extras::merchant(self, player)
    }

    fn menu_offers(&self, player: Uuid) -> Result<String> {
        menu_extras::menu_offers(self, player)
    }

    fn holder_size(&self, holder: &Holder) -> Result<u32> {
        let stacks = &self.1.plugin().item_stacks;
        let n = holders::size(self, stacks, holders::checked(holder)?)?;
        u32::try_from(n).map_err(|_| Error::code(status::ERROR))
    }

    fn slots(&self, holder: &Holder, first: u32, out: &mut [Handle]) -> Result<()> {
        let stacks = &self.1.plugin().item_stacks;
        let items = holders::read(self, stacks, holders::checked(holder)?, first, out.len())?;
        holders::deliver(stacks, items, out)
    }

    fn offers(&self, holder: &Holder, out: &mut dyn FnMut(&MerchantOffer)) -> Result<()> {
        let offers = holders::offers(self, holders::checked(holder)?)?;
        holders::deliver_offers(&self.1.plugin().item_stacks, &offers, out)
    }

    fn holder_max_stack(&self, holder: &Holder) -> Result<u32> {
        holders::max_stack(
            self.0.level(),
            &self.1.plugin().item_stacks,
            holders::checked(holder)?,
        )
    }

    fn slot_contents(&self, holder: &Holder, first: u32, out: &mut [SlotContent]) -> Result<()> {
        let stacks = &self.1.plugin().item_stacks;
        let items = holders::read(self, stacks, holders::checked(holder)?, first, out.len())?;
        holders::deliver_contents(stacks, items, out)
    }

    fn rolled_slot_contents(
        &self,
        holder: &Holder,
        first: u32,
        out: &mut [SlotContent],
    ) -> Result<()> {
        holders::rolled(self, holders::checked(holder)?, first, out.len())?;
        self.slot_contents(holder, first, out)
    }

    fn player_stamps(&self, player: Uuid, out: &mut [u64]) -> Result<()> {
        let (_, inventory) = player_slots::inventory(self.0.entities(), player)?;
        player_slots::stamp_player(&inventory.into(), out)
    }

    fn give_outcome(&self, player: Uuid, stacks: &[Handle]) -> Result<u32> {
        let stacks = stacks_of(&self.1.plugin().item_stacks, stacks)?;
        let entities = self.0.entities();
        let id = self::player(entities, player.to_u128())?;
        let data = entities
            .player(id)
            .ok_or_else(|| Error::not_found("no such player"))?;
        Ok(give_outcome(self, player, &data.inventory, &stacks))
    }
}

/// `give_outcome`: the stacks put into a copy of `inventory`, the player's.
fn give_outcome(
    w: &impl ReadWorld,
    player: Uuid,
    inventory: &PlayerInventory,
    stacks: &[ItemStack],
) -> u32 {
    let entities = w.entities().ok();
    let id = entities.and_then(|e| e.player_by_uuid(player.to_u128()));
    let data = entities.zip(id).and_then(|(e, id)| e.player(id));
    let infinite = data.is_some_and(|p| p.game_mode == soulshale_config::GameMode::Creative);
    let mut after = inventory.clone();
    let mut effects = 0;
    for stack in stacks.iter().filter(|s| !s.is_empty()) {
        let mut rest = stack.clone();
        if !after.add(None, &mut rest, infinite) {
            effects |= give_effect::LEFT_OVER;
        }
    }
    let at = entities
        .zip(id)
        .and_then(|(e, id)| e.store.get(id))
        .map(|e| e.pos());
    if let (Some(data), Some(at), Ok(level)) = (data, at, w.level()) {
        // The player's own condition sees only where it is.
        let world = soulshale_game::enchant::PredicateWorld(level);
        let view = EntityView::new(names::entity_type::PLAYER, at);
        let ctx = TriggerContext::new(&world, &view, &after);
        let data_of = level.game_data();
        if (data.advancements).would_award(data_of, &ctx, inventory, &after) {
            effects |= give_effect::ADVANCES;
        }
    }
    effects
}

/// The stacks of handles a plugin passed.
fn stacks_of(stacks: &Stacks, handles: &[Handle]) -> Result<Vec<ItemStack>> {
    handles.iter().map(|&h| stacks.get(h)).collect()
}

impl InventoriesWrite for PluginWorld<'_> {
    fn set_slot(&mut self, holder: Uuid, slot: &str, stack: Handle) -> Result<()> {
        let stack = self.1.plugin().item_stacks.get(stack)?;
        set_slot_stack(self, holder.to_u128(), slot, stack, false)
    }

    fn change_slot(&mut self, holder: Uuid, slot: &str, stack: Handle) -> Result<()> {
        let stack = self.1.plugin().item_stacks.get(stack)?;
        set_slot_stack(self, holder.to_u128(), slot, stack, true)
    }

    fn give(&mut self, player: Uuid, stack: Handle) -> Result<()> {
        let stack = self.1.plugin().item_stacks.get(stack)?;
        give_stack(self, player.to_u128(), &stack)
    }

    fn open_menu(&mut self, player: Uuid, spec: &MenuSpec) -> Result<u32> {
        let size = spec.size as usize;
        if size < std::mem::offset_of!(MenuSpec, container) {
            return Err(Error::invalid("the menu record is too small"));
        }
        // 2.0 records end before the container.
        let handle = if size >= std::mem::offset_of!(MenuSpec, bound) {
            spec.container
        } else {
            0
        };
        let shared = match handle {
            0 => None,
            h => Some(self.1.plugin().item_stacks.containers.called(h)?),
        };
        // Since 1.3: a workstation bound to its block, a plugin merchant.
        if size >= std::mem::offset_of!(MenuSpec, placeless) {
            // SAFETY: the plugin's strings are valid for the call.
            let (menu_type, title, offers) = unsafe {
                (
                    generate::str_arg(spec.menu_type)?,
                    generate::text_arg(spec.title)?,
                    generate::str_arg(spec.offers)?,
                )
            };
            let name = qualify(menu_type);
            if title.as_str().len() > MAX_TITLE {
                return Err(Error::invalid("the title is too long"));
            }
            if spec.bound != 0 {
                let title = super::component(title);
                return menu_extras::open_bound(self, player.to_u128(), &name, title, spec.block);
            }
            if name == names::menu::MERCHANT {
                let title = super::component(title);
                return menu_extras::open_merchant(self, player.to_u128(), title, offers);
            }
        }
        // SAFETY: the plugin's strings and items are valid for the call.
        let (menu_type, title, items) = unsafe {
            (
                generate::str_arg(spec.menu_type)?,
                generate::text_arg(spec.title)?,
                spec.items.as_slice(),
            )
        };
        let stacks = &self.1.plugin().item_stacks;
        let items = items
            .iter()
            .map(|&SlotItem { slot, stack }| {
                let slot =
                    usize::try_from(slot).map_err(|_| Error::invalid("slot out of range"))?;
                Ok((slot, stacks.get(stack)?))
            })
            .collect::<Result<Vec<_>>>()?;
        open_menu(
            self,
            player.to_u128(),
            menu_type,
            title,
            items,
            shared.as_ref(),
            size >= size_of::<MenuSpec>() && spec.placeless != 0,
        )
    }

    fn set_menu_slot(&mut self, player: Uuid, slot: u32, stack: Handle) -> Result<()> {
        let stack = self.1.plugin().item_stacks.get(stack)?;
        set_menu_stack(self, player.to_u128(), slot, stack)
    }

    fn close_menu(&mut self, player: Uuid) -> Result<()> {
        close_menu(self, player.to_u128())
    }

    fn set_menu_title(
        &mut self,
        player: Uuid,
        title: soulshale_plugin_host::Text<'_>,
    ) -> Result<()> {
        set_menu_title(self, player.to_u128(), title)
    }

    fn set_menu_cursor(&mut self, player: Uuid, stack: Handle) -> Result<()> {
        let stack = self.1.plugin().item_stacks.get(stack)?;
        set_menu_cursor(self, player.to_u128(), stack)
    }

    fn set_menu_data(&mut self, player: Uuid, index: u32, value: i32) -> Result<()> {
        let id = self::player(self.0.entities(), player.to_u128())?;
        match menu::set_open_menu_data(self.0.level_mut(), id, index as usize, value) {
            Some(true) => Ok(()),
            Some(false) => Err(Error::invalid("the open menu has no such data slot")),
            None => Err(Error::has_none("the player has no open menu")),
        }
    }

    fn broadcast_changes(&mut self, player: Uuid) -> Result<()> {
        broadcast_changes(self, player.to_u128())
    }

    fn move_slot(&mut self, holder: Uuid, from: &str, to: &str, count: u32) -> Result<u32> {
        super::slot_moves::move_slot(self, holder.to_u128(), from, to, count)
    }

    fn swap_slots(&mut self, holder: Uuid, a: &str, b: &str) -> Result<()> {
        super::slot_moves::swap_slots(self, holder.to_u128(), a, b)
    }

    fn take_into(
        &mut self,
        holder: Uuid,
        slot: &str,
        container: u64,
        container_slot: u32,
        count: u32,
    ) -> Result<u32> {
        let global = self.1;
        super::slot_moves::take_into(
            self,
            &global.plugin().item_stacks,
            holder.to_u128(),
            slot,
            (container, container_slot),
            count,
        )
    }

    fn set_slots(&mut self, holder: &Holder, first: u32, stacks: &[Handle]) -> Result<()> {
        let new = holders::handle_stacks(&self.1.plugin().item_stacks, stacks)?;
        holders::write(self, holders::checked(holder)?, first, new)
    }

    fn set_slot_contents(
        &mut self,
        holder: &Holder,
        first: u32,
        contents: &[SlotContent],
    ) -> Result<()> {
        let new = holders::content_stacks(&self.1.plugin().item_stacks, contents)?;
        holders::write(self, holders::checked(holder)?, first, new)
    }

    fn roll_loot(&mut self, holder: &Holder, first: u32, count: u32) -> Result<bool> {
        holders::roll_loot(self, holders::checked(holder)?, first, count)
    }

    fn set_offers(&mut self, holder: &Holder, offers: &[MerchantOffer]) -> Result<()> {
        holders::set_offers(self, holders::checked(holder)?, offers)
    }

    fn set_holder_max_stack(&mut self, holder: &Holder, max: u32) -> Result<()> {
        holders::set_max_stack(self, holders::checked(holder)?, max)
    }

    fn set_anvil(&mut self, player: Uuid, state: &AnvilState) -> Result<()> {
        if (state.size as usize) < size_of::<AnvilState>() {
            return Err(Error::invalid("the anvil record is too small"));
        }
        let id = self::player(self.0.entities(), player.to_u128())?;
        let fields = menu::AnvilFields {
            repair_item_count_cost: state.repair_item_count_cost,
            maximum_repair_cost: state.maximum_repair_cost,
            bypass_enchantment_level_restriction: state.bypass_enchantment_level_restriction != 0,
        };
        menu::set_anvil_fields(self.0.level_mut(), id, fields)
            .ok_or_else(|| Error::has_none("the player has no open anvil"))
    }
}

impl InventoriesGlobal for super::Services {
    fn create_container(&self, caller: &Caller<'_>, size: u32) -> Result<u64> {
        self.stacks.containers.create(caller.plugin_number(), size)
    }

    fn release_container(&self, caller: &Caller<'_>, container: u64) -> Result<()> {
        self.stacks
            .containers
            .release(caller.plugin_number(), container)
    }

    fn container_slot(&self, caller: &Caller<'_>, container: u64, slot: u32) -> Result<Handle> {
        let shared = self
            .stacks
            .containers
            .get(caller.plugin_number(), container)?;
        let stack = shared
            .get(slot as usize)
            .ok_or_else(|| Error::invalid("the container has no such slot"))?;
        self.stacks.insert(stack)
    }

    fn set_container_slot(
        &self,
        caller: &Caller<'_>,
        container: u64,
        slot: u32,
        stack: Handle,
    ) -> Result<()> {
        let shared = self
            .stacks
            .containers
            .get(caller.plugin_number(), container)?;
        let stack = self.stacks.get(stack)?;
        if shared.set(slot as usize, stack) {
            Ok(())
        } else {
            Err(Error::invalid("the container has no such slot"))
        }
    }

    fn container_version(&self, caller: &Caller<'_>, container: u64) -> Result<u64> {
        Ok(self
            .stacks
            .containers
            .get(caller.plugin_number(), container)?
            .version())
    }

    fn set_container_max_stack(&self, caller: &Caller<'_>, container: u64, max: u32) -> Result<()> {
        self.stacks
            .containers
            .get(caller.plugin_number(), container)?
            .set_max_stack(max);
        Ok(())
    }
}

/// The slot of a player's inventory named as `/item` names it.
fn lent_slot(inventory: &PlayerInventory, name: &str) -> Result<EntitySlot> {
    match soulshale_command::slot_range(name).as_deref() {
        Some(&[index]) => items::player_slot(inventory, index)
            .ok_or_else(|| Error::invalid(format!("the player has no slot {name}"))),
        _ => Err(Error::invalid(format!("{name} is no single slot"))),
    }
}

/// A slot index of a lent menu, checked.
fn lent_menu_slot(lent: &dyn LentMenu, slot: u32) -> Result<usize> {
    usize::try_from(slot)
        .ok()
        .filter(|&s| s < lent.slots().slot_count())
        .ok_or_else(|| Error::invalid("the open menu has no such slot"))
}

impl InventoriesRead for LevelView<'_> {
    fn slot(&self, holder: Uuid, slot: &str) -> Result<Handle> {
        if self.lends_slots(holder) {
            let player = self.player_slots(holder)?;
            let slot = lent_slot(player.inventory(), slot)?;
            return self.stacks.insert(player.stack(slot)?);
        }
        slot_handle(self.stacks, self, holder, slot)
    }

    fn open_menu_type(&self, player: Uuid) -> Result<String> {
        player_slots::open_menu_type(self, player)
    }

    fn menu_slot(&self, player: Uuid, slot: u32) -> Result<Handle> {
        if let Some(lent) = self.lent_ref(player.to_u128()) {
            let slot = lent_menu_slot(lent, slot)?;
            return self.stacks.insert(lent.slots().item(slot).clone());
        }
        if let Some(inventory) = self.own_menu(player.to_u128()) {
            let slot = usize::try_from(slot)
                .ok()
                .filter(|&s| s < inventory.slot_count())
                .ok_or_else(|| Error::invalid("the open menu has no such slot"))?;
            return self.stacks.insert(inventory.item(slot).clone());
        }
        if let Some(inventory) = self.menu_inventory(player.to_u128()) {
            let slot = usize::try_from(slot).ok();
            let (level, entities) = (self.level()?, self.entities()?);
            let stack = slot.and_then(|s| menu::menu_item(level, entities, inventory, s));
            let stack = stack.ok_or_else(|| Error::invalid("the open menu has no such slot"))?;
            return self.stacks.insert(stack);
        }
        menu_handle(self.stacks, self, player, slot)
    }

    fn menu_cursor(&self, player: Uuid) -> Result<Handle> {
        if let Some(lent) = self.lent_ref(player.to_u128()) {
            return self.stacks.insert(lent.slots().state_ref().carried.clone());
        }
        if let Ok(player) = self.player_slots(player) {
            return self.stacks.insert(player.stack(EntitySlot::Cursor)?);
        }
        cursor_handle(self.stacks, self, player)
    }

    fn menu_data(&self, player: Uuid, index: u32) -> Result<i32> {
        menu_data(self, player, index)
    }

    fn anvil_text(&self, player: Uuid) -> Result<String> {
        anvil_text(self, player)
    }

    fn anvil(&self, player: Uuid) -> Result<AnvilState> {
        anvil_state(self, player)
    }

    fn menu_recipe(&self, player: Uuid) -> Result<Key> {
        menu_extras::menu_recipe(self, player)
    }

    fn merchant(&self, player: Uuid) -> Result<MerchantMenuInfo> {
        menu_extras::merchant(self, player)
    }

    fn menu_offers(&self, player: Uuid) -> Result<String> {
        if let Some(lent) = self.lent_ref(player.to_u128()) {
            return Ok(menu_extras::offers_text(menu_extras::lent_offers(lent)?));
        }
        menu_extras::menu_offers(self, player)
    }

    fn holder_size(&self, holder: &Holder) -> Result<u32> {
        let holder = holders::checked(holder)?;
        let n = match self.lent_holder(holder) {
            Some(Lent::Player(_, size)) => size,
            Some(Lent::Menu(lent)) => lent.slots().slot_count(),
            Some(Lent::OwnMenu(inventory)) => inventory.slot_count(),
            None => holders::size(self, self.stacks, holder)?,
        };
        u32::try_from(n).map_err(|_| Error::code(status::ERROR))
    }

    fn slots(&self, holder: &Holder, first: u32, out: &mut [Handle]) -> Result<()> {
        let items = self.holder_stacks(holder, first, out.len())?;
        holders::deliver(self.stacks, items, out)
    }

    fn slot_contents(&self, holder: &Holder, first: u32, out: &mut [SlotContent]) -> Result<()> {
        let items = self.holder_stacks(holder, first, out.len())?;
        holders::deliver_contents(self.stacks, items, out)
    }

    fn rolled_slot_contents(
        &self,
        holder: &Holder,
        first: u32,
        out: &mut [SlotContent],
    ) -> Result<()> {
        if self.lent_holder(holders::checked(holder)?).is_none() {
            match self.lent_container(holder) {
                Some((entities, id)) if loot_waits(entities, id) => {
                    return Err(Error::code(status::WRONG_PHASE));
                }
                Some(_) => {}
                None => holders::rolled(self, holder, first, out.len())?,
            }
        }
        self.slot_contents(holder, first, out)
    }

    fn give_outcome(&self, player: Uuid, stacks: &[Handle]) -> Result<u32> {
        let stacks = stacks_of(self.stacks, stacks)?;
        if let Some(inventory) = self.player_inventory(player.to_u128()) {
            return Ok(give_outcome(self, player, inventory, &stacks));
        }
        let entities = self.entities()?;
        let id = self::player(entities, player.to_u128())?;
        let data = entities
            .player(id)
            .ok_or_else(|| Error::not_found("no such player"))?;
        Ok(give_outcome(self, player, &data.inventory, &stacks))
    }

    fn player_stamps(&self, player: Uuid, out: &mut [u64]) -> Result<()> {
        player_slots::stamp_player(&self.player_slots(player)?, out)
    }

    fn offers(&self, holder: &Holder, out: &mut dyn FnMut(&MerchantOffer)) -> Result<()> {
        let holder = holders::checked(holder)?;
        if let Some(Lent::Menu(lent)) = self.lent_holder(holder) {
            return holders::deliver_offers(self.stacks, menu_extras::lent_offers(lent)?, out);
        }
        let offers = holders::offers(self, holder)?;
        holders::deliver_offers(self.stacks, &offers, out)
    }

    fn holder_max_stack(&self, holder: &Holder) -> Result<u32> {
        holders::max_stack(self.level()?, self.stacks, holders::checked(holder)?)
    }
}

impl LevelView<'_> {
    /// Copies of the stacks of `len` slots of a holder from `first` on.
    fn holder_stacks(&self, holder: &Holder, first: u32, len: usize) -> Result<Vec<ItemStack>> {
        let holder = holders::checked(holder)?;
        let start = first as usize;
        let slots = start..start.saturating_add(len);
        Ok(match self.lent_holder(holder) {
            Some(Lent::Player(player, size)) if slots.end <= size => player.stacks(slots)?,
            Some(Lent::Menu(lent)) if slots.end <= lent.slots().slot_count() => {
                slots.map(|i| lent.slots().item(i).clone()).collect()
            }
            Some(Lent::OwnMenu(inventory)) if slots.end <= inventory.slot_count() => {
                slots.map(|i| inventory.item(i).clone()).collect()
            }
            Some(_) => return Err(Error::invalid("the slots go beyond the holder")),
            None => match self.lent_container(holder) {
                Some((entities, id)) => entities
                    .container_items(id)
                    .and_then(|items| items.get(slots))
                    .ok_or_else(|| Error::invalid("the slots go beyond the holder"))?
                    .to_vec(),
                None => holders::read(self, self.stacks, holder, first, len)?,
            },
        })
    }

    /// The minecart or boat with slots `holder` names among the entities the event lends apart
    /// from their level.
    fn lent_container(&self, holder: &Holder) -> Option<(&Entities, EntityId)> {
        if holder.kind != soulshale_abi::inventories::holder::ENTITY || self.peers.is_some() {
            return None;
        }
        let entities = self.lent_entities.as_deref()?;
        let id = entities.store.by_uuid(holder.entity.to_u128())?;
        entities.container_items(id)?;
        Some((entities, id))
    }

    /// Writes slots of a [`Self::lent_container`]; its loot table needs the level to be rolled.
    fn write_lent_container(
        &mut self,
        id: EntityId,
        first: usize,
        new: Vec<ItemStack>,
    ) -> Result<()> {
        let entities = self.event_entities()?;
        if loot_waits(entities, id) {
            return Err(Error::wrong_owner());
        }
        let slots = entities
            .container_items_mut(id)
            .and_then(|items| items.get_mut(first..first.saturating_add(new.len())))
            .ok_or_else(|| Error::invalid("the slots go beyond the holder"))?;
        for (slot, mut stack) in slots.iter_mut().zip(new) {
            stack.count = stack
                .count
                .min(soulshale_game::item::max_stack_size(&stack));
            *slot = stack;
        }
        Ok(())
    }

    /// Writes the stacks into `new.len()` slots of a holder from `first` on.
    fn write_holder_stacks(
        &mut self,
        holder: &Holder,
        first: u32,
        new: Vec<ItemStack>,
    ) -> Result<()> {
        let data_arc = crate::game_data_of(self);
        let data = data_arc.as_deref();
        let holder = holders::checked(holder)?;
        let start = first as usize;
        let end = start.saturating_add(new.len());
        let (store, world) = (self.stacks, self.id);
        let uuid = holder.entity.to_u128();
        match holder.kind {
            soulshale_abi::inventories::holder::ENTITY => {
                if let Some((_, id)) = self.lent_container(holder) {
                    store.link_inventory(world);
                    return self.write_lent_container(id, start, new);
                }
                if let Some(id) = holders::container_entity(self, holder) {
                    return holders::write_container(self, id, first, new);
                }
                if end > player_slots::INVENTORY {
                    return Err(Error::invalid("the slots go beyond the holder"));
                }
                self.write_player(holder.entity, start, new)
            }
            soulshale_abi::inventories::holder::PLAYER => {
                if end > player_slots::SLOTS {
                    return Err(Error::invalid("the slots go beyond the holder"));
                }
                self.write_player(holder.entity, start, new)
            }
            soulshale_abi::inventories::holder::MENU => {
                let lent = self
                    .lent_menu(uuid)
                    .ok_or_else(|| Error::code(status::WRONG_OWNER))?;
                let slots = lent.slots_mut();
                if end > slots.slot_count() {
                    return Err(Error::invalid("the slots go beyond the holder"));
                }
                if !new.is_empty() {
                    store.link_inventory(world);
                }
                for (i, stack) in (start..end).zip(new) {
                    slots.container_set_item(data, i, stack);
                }
                Ok(())
            }
            soulshale_abi::inventories::holder::OWN_MENU => {
                let inventory = self.event_inventory(uuid)?;
                if end > inventory.slot_count() {
                    return Err(Error::invalid("the slots go beyond the holder"));
                }
                if !new.is_empty() {
                    store.link_inventory(world);
                }
                for (i, stack) in (start..end).zip(new) {
                    inventory.container_set_item(data, i, stack);
                }
                Ok(())
            }
            // A block container, when the hook site lends its level writable.
            soulshale_abi::inventories::holder::BLOCK
            | soulshale_abi::inventories::holder::BLOCK_ENTITY => {
                holders::write_block(self, holder, first, new)
            }
            _ => Err(Error::code(status::WRONG_OWNER)),
        }
    }
}

/// Whether the loot table of the container entity `id` is not rolled yet.
pub(super) fn loot_waits(entities: &Entities, id: EntityId) -> bool {
    let loot = entities.container_loot(id).flatten();
    loot.is_some_and(|l| l.unrolled().is_some())
}

/// A holder an event lends with its acting player.
enum Lent<'a> {
    /// The slots of a player, and how many of them the holder has.
    Player(PlayerSlots<'a>, usize),
    Menu(&'a dyn LentMenu),
    /// The player's own inventory menu.
    OwnMenu(&'a PlayerInventory),
}

impl LevelView<'_> {
    /// Whether the event lends the slots of `player`: it acts, or another player's menu shows them.
    fn lends_slots(&self, player: Uuid) -> bool {
        let player = player.to_u128();
        self.player_inventory(player).is_some() || self.shown_storage(player).is_some()
    }

    /// The lent slots (`ENTITY`, `PLAYER`) or menu (`MENU`, `OWN_MENU`) of a player.
    fn lent_holder(&self, holder: &Holder) -> Option<Lent<'_>> {
        let uuid = holder.entity.to_u128();
        match holder.kind {
            soulshale_abi::inventories::holder::ENTITY => {
                let lent = self.lends_slots(holder.entity);
                let player = lent.then(|| self.player_slots(holder.entity).ok())?;
                Some(Lent::Player(player?, player_slots::INVENTORY))
            }
            soulshale_abi::inventories::holder::MENU => match self.lent_ref(uuid) {
                Some(lent) => Some(Lent::Menu(lent)),
                None => self.own_menu(uuid).map(Lent::OwnMenu),
            },
            soulshale_abi::inventories::holder::OWN_MENU => {
                self.menu_inventory(uuid).map(Lent::OwnMenu)
            }
            soulshale_abi::inventories::holder::PLAYER => {
                let player = self.player_slots(holder.entity).ok()?;
                Some(Lent::Player(player, player_slots::SLOTS))
            }
            _ => None,
        }
    }

    /// The inventory of `player` with its cursor: lent (unless its open menu is out of it), or
    /// from the entities the view reads.
    pub(super) fn menu_inventory(&self, player: u128) -> Option<&PlayerInventory> {
        let entities = self.entities().ok();
        if !entities.is_some_and(Entities::menu_out)
            && let Some(inventory) = self.player_inventory(player)
        {
            return Some(inventory);
        }
        let entities = entities?;
        Some(&entities.player(entities.player_by_uuid(player)?)?.inventory)
    }

    /// The inventory of `player` when no container is open: the slots of its inventory menu,
    /// which need no level.
    fn own_menu(&self, player: u128) -> Option<&PlayerInventory> {
        self.menu_inventory(player)
            .filter(|inventory| inventory.container.is_none())
    }

    fn pick_menu(&mut self, player: u128) -> Result<&mut PlayerInventory> {
        if self.picker != Some(player) {
            return Err(Error::wrong_owner());
        }
        let inventory = self.event_inventory(player)?;
        if inventory.container.is_some() {
            return Err(Error::wrong_owner());
        }
        Ok(inventory)
    }

    /// The acting player whose inventory [`Self::event_inventory`] lends to change.
    pub(crate) fn writable_player(&self) -> Option<u128> {
        if let Some((player, _)) = &self.lent {
            return Some(*player);
        }
        if let Some(play) = &self.play {
            return play.world().player.map(|(player, _)| player);
        }
        let lent = matches!(
            self.writes,
            LentWrites::Slots { player: true, .. } | LentWrites::WorldAndPlayer
        );
        let level = self.level_mut.as_deref().filter(|_| lent)?;
        soulshale_game::hooks::HookWorld::of(level)
            .player
            .map(|(player, _)| player)
    }

    pub(super) fn event_inventory(&mut self, player: u128) -> Result<&mut PlayerInventory> {
        if self.lent.is_some() {
            return self
                .lent_menu(player)
                .map(LentMenu::inventory_mut)
                .ok_or_else(Error::wrong_owner);
        }
        if self.lent_play(player).is_some() {
            return Ok(self.acting_player(player)?.inventory_mut());
        }
        if matches!(
            self.writes,
            LentWrites::Slots { player: true, .. } | LentWrites::WorldAndPlayer
        ) {
            let level = self.level_mut.as_deref_mut();
            return level
                .and_then(|level| level.entities.acting_inventory_mut(player))
                .ok_or_else(Error::wrong_owner);
        }
        let entities = self.event_entities()?;
        let id = entities
            .player_by_uuid(player)
            .ok_or_else(Error::wrong_owner)?;
        entities
            .player_mut(id)
            .map(|p| &mut p.inventory)
            .ok_or_else(Error::wrong_owner)
    }

    /// `set_slot`, and `change_slot` where the stack is `kept`.
    fn write_slot(&mut self, holder: Uuid, slot: &str, stack: Handle, kept: bool) -> Result<()> {
        let stack = self.stacks.get(stack)?;
        let uuid = holder.to_u128();
        if self.shown_storage(uuid).is_some() {
            let slot = lent_slot(self.player_slots(holder)?.inventory(), slot)?;
            return self.write_player_slots(holder, vec![(slot, stack)], kept);
        }
        if let Some((entities, id)) = self.waiting_item(holder) {
            let there = entity_slot(entities, id, slot)?;
            let item = entities
                .item_mut(id)
                .filter(|_| there == EntitySlot::ItemEntity);
            *item.ok_or_else(Error::wrong_owner)?.stack = stack;
            return Ok(());
        }
        let Some(stack) = self.set_dying_slot(uuid, slot, stack)? else {
            return Ok(());
        };
        let slot = lent_slot(self.event_inventory(uuid)?, slot)?;
        self.write_player_slots(holder, vec![(slot, stack)], kept)
    }
}

/// Only a click lends a container. Picks can change the player's own cursor and crafting inputs.
impl InventoriesWrite for LevelView<'_> {
    fn set_slot(&mut self, holder: Uuid, slot: &str, stack: Handle) -> Result<()> {
        self.write_slot(holder, slot, stack, false)
    }

    fn change_slot(&mut self, holder: Uuid, slot: &str, stack: Handle) -> Result<()> {
        self.write_slot(holder, slot, stack, true)
    }

    fn open_menu(&mut self, player: Uuid, spec: &MenuSpec) -> Result<u32> {
        self.standing(|w| w.open_menu(player, spec))
    }

    fn close_menu(&mut self, player: Uuid) -> Result<()> {
        self.standing(|w| w.close_menu(player))
    }

    fn set_menu_title(
        &mut self,
        player: Uuid,
        title: soulshale_plugin_host::Text<'_>,
    ) -> Result<()> {
        self.standing(|w| w.set_menu_title(player, title))
    }

    fn set_menu_data(&mut self, player: Uuid, index: u32, value: i32) -> Result<()> {
        self.standing(|w| w.set_menu_data(player, index, value))
    }

    fn set_anvil(&mut self, player: Uuid, state: &AnvilState) -> Result<()> {
        self.standing(|w| w.set_anvil(player, state))
    }

    fn broadcast_changes(&mut self, player: Uuid) -> Result<()> {
        self.standing(|w| w.broadcast_changes(player))
    }

    fn set_menu_slot(&mut self, player: Uuid, slot: u32, handle: Handle) -> Result<()> {
        let game_data_arc = crate::game_data_of(self);
        let game_data = game_data_arc.as_deref();
        let stack = self.stacks.get(handle)?;
        let (stacks, world) = (self.stacks, self.id);
        let (slots, slot): (&mut dyn MenuSlots, usize) = if self.picker.is_some() {
            if !(1..=4).contains(&slot) {
                return Err(Error::wrong_owner());
            }
            (self.pick_menu(player.to_u128())?, slot as usize)
        } else {
            let Some(lent) = self.lent_menu(player.to_u128()) else {
                return self.standing(|w| w.set_menu_slot(player, slot, handle));
            };
            let slot = lent_menu_slot(lent, slot)?;
            (lent.slots_mut(), slot)
        };
        stacks.link_inventory(world);
        slots.container_set_item(game_data, slot, stack);
        Ok(())
    }

    fn set_menu_cursor(&mut self, player: Uuid, handle: Handle) -> Result<()> {
        let stack = self.stacks.get(handle)?;
        if let Some(lent) = self.lent_menu(player.to_u128()) {
            lent.slots_mut().state().carried = stack;
        } else if self.picker.is_none() {
            return self.standing(|w| w.set_menu_cursor(player, handle));
        } else {
            *self.pick_menu(player.to_u128())?.carried_mut() = stack;
        }
        self.stacks.link_inventory(self.id);
        Ok(())
    }

    fn set_slots(&mut self, holder: &Holder, first: u32, stacks: &[Handle]) -> Result<()> {
        let new = holders::handle_stacks(self.stacks, stacks)?;
        self.write_holder_stacks(holder, first, new)
    }

    fn set_slot_contents(
        &mut self,
        holder: &Holder,
        first: u32,
        contents: &[SlotContent],
    ) -> Result<()> {
        let new = holders::content_stacks(self.stacks, contents)?;
        self.write_holder_stacks(holder, first, new)
    }

    fn roll_loot(&mut self, holder: &Holder, first: u32, count: u32) -> Result<bool> {
        holders::roll_loot(self, holders::checked(holder)?, first, count)
    }

    fn set_holder_max_stack(&mut self, holder: &Holder, max: u32) -> Result<()> {
        holders::set_max_stack(self, holders::checked(holder)?, max)
    }

    fn move_slot(&mut self, _holder: Uuid, _from: &str, _to: &str, _count: u32) -> Result<u32> {
        Err(Error::code(status::WRONG_OWNER))
    }

    fn swap_slots(&mut self, _holder: Uuid, _a: &str, _b: &str) -> Result<()> {
        Err(Error::code(status::WRONG_OWNER))
    }

    fn take_into(
        &mut self,
        _holder: Uuid,
        _slot: &str,
        _container: u64,
        _container_slot: u32,
        _count: u32,
    ) -> Result<u32> {
        Err(Error::code(status::WRONG_OWNER))
    }
}

#[cfg(test)]
#[path = "container_tests.rs"]
mod container_tests;
