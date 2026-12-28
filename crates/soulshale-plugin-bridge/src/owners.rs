//! Which world owns what, for the owner checks of the plugin ABI.

use std::hash::BuildHasher;

use soulshale_abi::WorldHandle;
use soulshale_abi::inventories::SlotContent;
use soulshale_game::hooks::HookWorld;
use soulshale_plugin_host::api::write_behind::{
    Carried, Copies, Remains, Take, Wearing, WriteBehind, WriteCall,
};
use soulshale_plugin_host::api::{BlocksRead, InventoriesRead, Owned, Subject, WorldRead};

use super::{LevelView, PluginWorld, ReadWorld, goals};
use crate::{PluginFrame, PluginPorts};
use soulshale_game::entities::Entities;
use soulshale_game::hooks::LentPlay;
use soulshale_game::level::Level;

/// Whether a world (its handle, its entities) owns `subject`: today a world owns its blocks
/// and entities; a handle of an earlier load of the world is not its own.
fn owns(world: &impl ReadWorld, handle: WorldHandle, subject: &Subject) -> bool {
    match *subject {
        Subject::World(h) | Subject::Block(h, _) => {
            h.index == handle.index && h.generation == handle.generation
        }
        Subject::Entity(uuid) => world
            .entities()
            .is_ok_and(|e| e.store.by_uuid(uuid.to_u128()).is_some()),
        Subject::Any => true,
    }
}

/// The stamp of what a taking write takes, as `w` has it now: the entity's id with its
/// generation, the contents of the slots, the block's state. `None` when `w` cannot read it.
fn stamp<W: ReadWorld + WorldRead + ?Sized>(
    w: &W,
    stacks: &crate::Stacks,
    take: &Take,
) -> Option<u64> {
    let hash = soulshale_base::hash::FxBuildHasher;
    match take {
        Take::Entity(uuid) => {
            let id = w.entities().ok()?.store.by_uuid(uuid.to_u128())?;
            Some(hash.hash_one(id))
        }
        Take::Block(world, pos) => BlocksRead::get(w, *world, *pos).ok().map(u64::from),
        Take::Slot(holder, name) => {
            let handle = InventoriesRead::slot(w, *holder, name).ok()?;
            stack_stamp(stacks, &[handle])
        }
        Take::Slots(holder, first, count) => {
            let mut handles = vec![soulshale_abi::item_stack::EMPTY; usize::try_from(*count).ok()?];
            InventoriesRead::slots(w, holder, *first, &mut handles).ok()?;
            stack_stamp(stacks, &handles)
        }
    }
}

/// The stamp of the stacks of `handles`, which it releases.
fn stack_stamp(stacks: &crate::Stacks, handles: &[soulshale_abi::ItemStack]) -> Option<u64> {
    let mut stamp = Some(0u64);
    for &handle in handles {
        let one = held_stack_stamp(stacks, handle);
        stamp = stamp.zip(one).map(|(a, b)| a.rotate_left(5) ^ b);
        let _ = stacks.release(handle);
    }
    stamp
}

/// The stamp of the stack of `handle`, which stays held: one slot's stamp ([`stack_stamp`]).
fn held_stack_stamp(stacks: &crate::Stacks, handle: soulshale_abi::ItemStack) -> Option<u64> {
    stacks.with(handle, |s| item_stamp(s)).ok()
}

/// A new handle of `count` of the item of id `item`.
fn content_stack(
    stacks: &crate::Stacks,
    item: u32,
    count: i32,
) -> soulshale_plugin_host::api::Result<soulshale_abi::ItemStack> {
    let content = SlotContent {
        item,
        count,
        stack: soulshale_abi::item_stack::EMPTY,
    };
    let stack = crate::holders::content_stacks(stacks, &[content])?.pop();
    stacks.insert(stack.unwrap_or_default())
}

/// The stamp of a slot that holds `stack`.
pub(super) fn item_stamp(stack: &soulshale_game::item::ItemStack) -> u64 {
    soulshale_plugin_host::stamp::keyed(stack)
}

/// The damage event of `stack`: the writes its handlers queue for the slot wait for the item to
/// wear in it ([`WriteBehind::begin_wear`]).
pub(super) fn wear(
    hooks: &crate::Hooks<'_>,
    world: HookWorld<'_>,
    event: &mut soulshale_game::hooks::Event,
    stack: &soulshale_game::item::ItemStack,
) {
    if !hooks.host.wants_game_event(
        crate::game_codes::abi_kind(event.kind),
        event.entity,
        event.flags,
    ) {
        return;
    }
    let mut view = hooks.view(world);
    let queue = view.behind;
    let outer = queue.and_then(|queue| {
        queue.begin_wear(Wearing {
            owner: soulshale_abi::Uuid::from_u128(event.entity),
            stamp: item_stamp(stack),
        })
    });
    hooks.event_in(Some(&mut view), event);
    if let Some(queue) = queue {
        let worn = soulshale_game::gameplay_events::worn(stack, event);
        let worn = worn.map(|stacks| stacks.map(|stack| item_stamp(&stack)));
        queue.end_wear(&view, worn, outer);
    }
}

/// The current handle of the world with index `index`; `None` for no such world.
pub(super) fn handle_of(global: &dyn PluginFrame, index: u32) -> Option<WorldHandle> {
    let id = soulshale_server_state::WorldId(u16::try_from(index).ok()?);
    Some(WorldHandle {
        index,
        generation: global.parts().world.dimensions.generation(id)?,
    })
}

/// The world of a handle when it is current (its world was not unloaded since).
pub(super) fn world_of(
    global: &dyn PluginFrame,
    handle: WorldHandle,
) -> Option<soulshale_server_state::WorldId> {
    let id = soulshale_server_state::WorldId(u16::try_from(handle.index).ok()?);
    (global.parts().world.dimensions.generation(id)? == handle.generation).then_some(id)
}

/// Whether the entity of the player `subject` is in `entities` without its data.
fn lacks_data(entities: Option<&Entities>, subject: &Subject) -> bool {
    let (Some(entities), Subject::Entity(uuid)) = (entities, subject) else {
        return false;
    };
    let id = entities.player_by_uuid(uuid.to_u128());
    id.is_some_and(|id| entities.player(id).is_none())
}

/// Whether the data of a player is out of `entities`, whose own action runs.
pub(super) fn player_out(entities: &Entities) -> bool {
    let mut ids = entities.store.ids();
    ids.any(|id| entities.player_row(id).is_some() && entities.player(id).is_none())
}

impl Owned for PluginWorld<'_> {
    fn handle(&self) -> WorldHandle {
        handle_of(self.1, self.world_id()).unwrap_or(WorldHandle {
            index: self.world_id(),
            generation: 0,
        })
    }

    fn owns(&self, subject: &Subject) -> bool {
        owns(self, self.handle(), subject)
    }

    fn level_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self.0.level_mut())
    }

    fn save_held(&mut self, last: bool) -> bool {
        self.0.ports_mut().is_ok_and(|world| world.save_held(last))
    }

    fn attribute_value(&self, attribute: soulshale_abi::Key, value: f64) -> f64 {
        soulshale_plugin_host::api::keys::name(attribute)
            .and_then(|name| crate::entity_props::attribute_named(name).ok())
            .map_or(value, |a| self.0.entities().limits.sanitize(a, value))
    }

    fn may_lack(&self, subject: &Subject) -> bool {
        matches!(subject, Subject::Entity(_)) && self.0.entities().stand_in()
    }

    fn lacks_data(&self, subject: &Subject) -> bool {
        lacks_data(Some(self.0.entities()), subject)
    }

    fn last_tick(
        &self,
        subject: &Subject,
        visitor: &mut dyn FnMut(&mut dyn soulshale_plugin_host::api::World),
    ) {
        crate::last_tick::visit(self.0.entities(), subject, visitor);
    }

    fn wrote(&mut self, entity: soulshale_abi::Uuid) {
        crate::last_tick::rewrite(self, entity);
        self.0.entities_mut().touch(entity.to_u128());
    }

    fn write_behind(&self) -> Option<&WriteBehind> {
        // Whole, it writes at once. In another thread's event handler (a join) its writes wait:
        // the events they fire could wait for a lock the handler holds.
        if !soulshale_handover::in_event_world() {
            return None;
        }
        self.0.level().hooks()?.plugin_writes()?.downcast_ref()
    }

    fn apply_waiting(&mut self) {
        // Two relaxed loads while no write waits.
        if !self.0.level().plugin_phase_due() || soulshale_handover::in_event_world() {
            return;
        }
        let handle = self.handle();
        let slot = soulshale_server_state::WorldId(u16::try_from(handle.index).unwrap_or(u16::MAX));
        if let Some(slot) = self.1.plugin().worlds.get(slot, handle.generation) {
            // The level of a command only: what needs more waits, in order, for the world's phase.
            let whole = self.0.ports().is_ok();
            // While a player acts its data is out of the level: its step's next apply point has it.
            if whole || !player_out(self.0.entities()) {
                slot.writes.apply(self, whole, None);
            }
        }
    }

    fn stamp(&self, take: &Take) -> Option<u64> {
        stamp(self, &self.1.plugin().item_stacks, take)
    }

    fn carried(&self, take: &Take) -> Option<Vec<Carried>> {
        crate::copies::taken(self, &self.1.plugin().item_stacks, take)
    }

    fn content_stack(
        &self,
        item: u32,
        count: i32,
    ) -> soulshale_plugin_host::api::Result<soulshale_abi::ItemStack> {
        content_stack(&self.1.plugin().item_stacks, item, count)
    }

    fn stack_content(&self, stack: soulshale_abi::ItemStack) -> Option<(u32, i32)> {
        self.1
            .plugin()
            .item_stacks
            .with(stack, |s| (u32::from(s.item), s.count))
            .ok()
    }

    fn menu_place(&self, player: soulshale_abi::Uuid, slot: u32) -> Option<(u128, u32)> {
        crate::player_slots::menu_place(self, player, slot)
    }

    fn carried_by(&self, content: &SlotContent) -> Vec<Carried> {
        crate::copies::content(&self.1.plugin().item_stacks, content)
    }

    fn remains(&self, entity: soulshale_abi::Uuid) -> Option<Remains> {
        crate::copies::remains(self, entity)
    }

    fn copies(&self, write: &mut WriteCall<'_>, carried: &mut [Carried]) -> Copies {
        crate::copies::copies(&self.1.plugin().item_stacks, write, carried)
    }

    fn stack_stamp(&self, stack: soulshale_abi::ItemStack) -> Option<u64> {
        held_stack_stamp(&self.1.plugin().item_stacks, stack)
    }

    fn strike_lightning_as(
        &mut self,
        pos: soulshale_abi::Vec3,
        flags: u32,
        uuid: soulshale_abi::Uuid,
    ) -> soulshale_plugin_host::api::Result<soulshale_abi::Uuid> {
        crate::worlds::strike_lightning(self.0.level_mut(), pos, flags, Some(uuid.to_u128()))
    }
}

impl ReadWorld for PluginWorld<'_> {
    fn world_id(&self) -> u32 {
        u32::from(self.0.id().0)
    }

    fn entities(&self) -> Result<&Entities, i32> {
        Ok(self.0.entities())
    }

    fn level(&self) -> Result<&Level, i32> {
        Ok(self.0.level())
    }

    fn lent_attributes(&self, player: u128) -> Option<soulshale_game::hooks::LentAttributes<'_>> {
        self.0.entities().acting_attributes(player)
    }

    fn lent_inventory(&self, player: u128) -> Option<&soulshale_game::inventory::PlayerInventory> {
        self.0.entities().acting_inventory(player)
    }

    fn server_world(&self) -> Result<&dyn PluginPorts, i32> {
        self.0.ports()
    }

    fn global(&self) -> Option<&dyn PluginFrame> {
        Some(self.1)
    }
}

impl ReadWorld for LevelView<'_> {
    fn open_menu(&self, player: u128) -> Option<&soulshale_game::menu::ContainerMenu> {
        match self.lent_ref(player) {
            Some(lent) => lent.open_menu(),
            None => self.menu_inventory(player)?.container.as_deref(),
        }
    }

    fn lent_play(&self, player: u128) -> Option<&dyn LentPlay> {
        self.play()
            .filter(|p| p.world().player.is_some_and(|(id, _)| id == player))
    }

    fn world_id(&self) -> u32 {
        self.id
    }

    fn lent_attributes(&self, player: u128) -> Option<soulshale_game::hooks::LentAttributes<'_>> {
        self.play
            .as_ref()
            .map_or(self.world, |p| p.world())
            .attributes
            .filter(|a| a.uuid == player)
            // The acting players', where their level has them.
            .or_else(|| ReadWorld::entities(self).ok()?.acting_attributes(player))
    }

    fn lent_inventory(&self, player: u128) -> Option<&soulshale_game::inventory::PlayerInventory> {
        self.player_inventory(player)
    }

    fn entities(&self) -> Result<&Entities, i32> {
        let world = self
            .tick
            .as_deref()
            .map_or(self.world, goals::MobTick::world);
        self.damage
            .as_ref()
            .and_then(|d| d.read().entities)
            .or(self.lent_entities.as_deref())
            .or(world.entities)
            .or(world.level.map(|l| &*l.entities))
            .or(self.lent_level().map(|l| &*l.entities))
            .ok_or(soulshale_abi::status::WRONG_OWNER)
    }

    fn level(&self) -> Result<&Level, i32> {
        let world = self
            .tick
            .as_deref()
            .map_or(self.world, goals::MobTick::world);
        world
            .level
            .or(self.lent_level())
            .ok_or(soulshale_abi::status::WRONG_OWNER)
    }
}

impl LevelView<'_> {
    /// The hooks of the own world of the player `subject` that uses a menu here
    /// ([`Entities::guest_hooks`]).
    fn guest_hooks(
        &self,
        subject: &Subject,
    ) -> Option<&(dyn soulshale_game::hooks::GameHooks + Send)> {
        let Subject::Entity(uuid) = subject else {
            return None;
        };
        ReadWorld::entities(self).ok()?.guest_hooks(uuid.to_u128())
    }
}

impl Owned for LevelView<'_> {
    fn handle(&self) -> WorldHandle {
        WorldHandle {
            index: self.world_id(),
            generation: self.generation,
        }
    }

    fn missing_write(&self) -> soulshale_plugin_host::api::Error {
        // A read-only view: writes it does not answer belong to the world's own turn.
        soulshale_plugin_host::api::Error::wrong_owner()
    }

    fn owns(&self, subject: &Subject) -> bool {
        // The acting player lent with its inventory (an event without its level) is its own.
        matches!(*subject, Subject::Entity(uuid) if self.player_inventory(uuid.to_u128()).is_some())
            || owns(self, self.handle(), subject)
            || self.lends_guest(subject)
    }

    fn lends_guest(&self, subject: &Subject) -> bool {
        self.guest_hooks(subject).is_some()
    }

    fn lacks_data(&self, subject: &Subject) -> bool {
        lacks_data(ReadWorld::entities(self).ok(), subject)
    }

    fn writes_to(&self, subject: &Subject) -> Option<&WriteBehind> {
        match self.guest_hooks(subject) {
            Some(home) => home.plugin_writes()?.downcast_ref(),
            None => self.write_behind(),
        }
    }

    fn unreadable(&self) -> Option<&'static str> {
        if self.level().is_err() {
            return Some("the blocks");
        }
        let Ok(entities) = self.entities() else {
            return Some("the entities");
        };
        let out = entities
            .store
            .ids()
            .filter(|&id| entities.player_row(id).is_some() && entities.player(id).is_none());
        for uuid in out.filter_map(|id| Some(entities.store.get(id)?.uuid())) {
            if self.lent_attributes(uuid).is_none() {
                return Some("the acting player");
            }
            if self.player_inventory(uuid).is_none() {
                return Some("the acting player's inventory");
            }
        }
        None
    }

    fn may_lack(&self, subject: &Subject) -> bool {
        matches!(subject, Subject::Entity(_)) && self.entities().map_or(true, Entities::stand_in)
    }

    fn owns_inventory_only(&self, subject: &Subject) -> bool {
        // A player between worlds whose landing lends its inventory: these entities do not
        // have it.
        (matches!(*subject, Subject::Entity(uuid) if self.player_inventory(uuid.to_u128()).is_some())
            || self.lends_guest(subject))
            && self.entities().is_ok()
            && !owns(self, self.handle(), subject)
    }

    fn lends_whole(&self) -> bool {
        self.command.is_some()
    }

    fn select(
        &mut self,
        players: bool,
        text: &str,
    ) -> soulshale_plugin_host::api::Result<Vec<u128>> {
        self.select_for_command(players, text)
    }

    fn lend_whole(
        &mut self,
        subject: &Subject,
        f: &mut dyn FnMut(&mut dyn soulshale_plugin_host::api::World),
    ) -> bool {
        self.on_whole(subject, f)
    }

    fn write_behind(&self) -> Option<&WriteBehind> {
        // Only a view of the world's own step: one that reads its entities.
        self.behind.filter(|_| self.entities().is_ok())
    }

    fn apply_waiting(&mut self) {
        // A command's view has the whole level.
        if self.on_level(&mut |level| level.apply_waiting()) {
            return;
        }
        // One relaxed load while no write waits.
        let Some(behind) = self.behind.filter(|b| b.is_pending()) else {
            return;
        };
        if let Some(player) = self.writable_player() {
            // As at an apply point: what the view cannot make stays in the queue.
            self.behind = None;
            behind.apply_to_player(self, soulshale_abi::Uuid::from_u128(player));
            self.behind = Some(behind);
        }
    }

    fn writes_now(&self, subject: &Subject) -> bool {
        use soulshale_game::hooks::{DamageWorld, LentWrites};
        let blocks = matches!(self.writes, LentWrites::World | LentWrites::WorldAndPlayer);
        let level = self.level_mut.is_some() && blocks
            || self.peers.is_some()
            || matches!(self.damage, Some(DamageWorld::Level(_)))
            || self.play().is_some_and(|p| p.world().level.is_some());
        level
            || matches!(subject, Subject::Entity(_))
                && (self.lent_entities.is_some()
                    || matches!(self.damage, Some(DamageWorld::Split(..))))
    }

    fn stamp(&self, take: &Take) -> Option<u64> {
        stamp(self, self.stacks, take)
    }

    fn carried(&self, take: &Take) -> Option<Vec<Carried>> {
        crate::copies::taken(self, self.stacks, take)
    }

    fn content_stack(
        &self,
        item: u32,
        count: i32,
    ) -> soulshale_plugin_host::api::Result<soulshale_abi::ItemStack> {
        content_stack(self.stacks, item, count)
    }

    fn stack_content(&self, stack: soulshale_abi::ItemStack) -> Option<(u32, i32)> {
        self.stacks
            .with(stack, |s| (u32::from(s.item), s.count))
            .ok()
    }

    fn menu_place(&self, player: soulshale_abi::Uuid, slot: u32) -> Option<(u128, u32)> {
        crate::player_slots::menu_place(self, player, slot)
    }

    fn carried_by(&self, content: &SlotContent) -> Vec<Carried> {
        crate::copies::content(self.stacks, content)
    }

    fn remains(&self, entity: soulshale_abi::Uuid) -> Option<Remains> {
        crate::copies::remains(self, entity)
    }

    fn copies(&self, write: &mut WriteCall<'_>, carried: &mut [Carried]) -> Copies {
        crate::copies::copies(self.stacks, write, carried)
    }

    fn command_ahead(
        &self,
        from: &soulshale_abi::commands::Sender,
        line: &str,
    ) -> Option<soulshale_abi::commands::CommandResult> {
        self.parses(from, line)
    }

    fn taking(&self) -> Option<soulshale_abi::Uuid> {
        self.taking.map(soulshale_abi::Uuid::from_u128)
    }

    fn lends_player(&self, player: soulshale_abi::Uuid) -> bool {
        self.player_inventory(player.to_u128()).is_some()
    }

    fn stack_stamp(&self, stack: soulshale_abi::ItemStack) -> Option<u64> {
        held_stack_stamp(self.stacks, stack)
    }

    fn dispenses(&self, state: soulshale_abi::BlockState) -> Option<bool> {
        use soulshale_data::block::ids;
        let block = crate::blocks::plugin_state(state)?.block();
        Some(block == ids::DISPENSER || block == ids::DROPPER)
    }

    fn destroyed(&self, state: soulshale_abi::BlockState) -> Option<soulshale_abi::BlockState> {
        let state = crate::blocks::plugin_state(state)?;
        Some(u32::from(state.fluid_state().block_state().0))
    }

    fn new_uuid(&self) -> Option<soulshale_abi::Uuid> {
        let seeds = crate::seeds_of(self);
        Some(soulshale_abi::Uuid::from_u128(
            soulshale_game::seeds::new_uuid(&seeds),
        ))
    }

    fn last_tick(
        &self,
        subject: &Subject,
        visitor: &mut dyn FnMut(&mut dyn soulshale_plugin_host::api::World),
    ) {
        if let Ok(entities) = self.entities() {
            crate::last_tick::visit(entities, subject, visitor);
        }
    }

    fn wrote(&mut self, entity: soulshale_abi::Uuid) {
        crate::last_tick::rewrite(self, entity);
        if let Ok(entities) = self.event_entities() {
            entities.touch(entity.to_u128());
        }
    }
}

impl soulshale_plugin_host::api::WorldHandles for super::Services {
    fn current_handle(&self, index: u32) -> Option<WorldHandle> {
        handle_of(&*self.frame.upgrade()?, index)
    }
}
