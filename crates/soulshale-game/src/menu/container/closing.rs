//! Closing the open menu: its event, what goes back to the player and what it was opened on.

use soulshale_protocol::packets::play::clientbound::ContainerCloseClientbound;

use super::{
    ContainerMenu, ContainerView, MenuKind, Opener, Storage, detached, menu_event, plugin,
};
use crate::block::container as blocks;
use crate::hooks::codes::menu_flag;
use crate::inventory::{Drop, PlayerInventory};
use crate::item::ItemStack;
use crate::level::Level;
use crate::sink::PacketSink;

/// `closeContainer` (`sink` given: the server closes it and tells the client) and
/// `doCloseContainer` (the client closed it): `removed` runs, the inventory menu takes over
/// what the client knows of the inventory slots.
pub fn close(
    inv: &mut PlayerInventory,
    level: &mut Level,
    who: Opener,
    drops: &mut Vec<Drop>,
    sink: Option<&dyn PacketSink>,
) {
    let why = match sink {
        _ if who.disconnected => menu_flag::PLAYER_LEFT,
        None => menu_flag::CLIENT,
        Some(_) => 0,
    };
    close_as(inv, level, who, drops, sink, why);
}

/// [`close`] for the reason `why`, bits of [`crate::hooks::codes::menu_flag`] its event has.
pub fn close_as(
    inv: &mut PlayerInventory,
    level: &mut Level,
    mut who: Opener,
    drops: &mut Vec<Drop>,
    sink: Option<&dyn PacketSink>,
    why: u32,
) {
    let Some(mut menu) = inv.container.take() else {
        return;
    };
    if !matches!(
        menu.pending_action,
        Some(crate::state::menu::container::PendingAction::Closing)
    ) && let Some(hooks) = level.hooks_for(crate::hooks::EventKind::InventoryClose)
    {
        let mut ev = menu_event(&menu, crate::hooks::EventKind::InventoryClose);
        ev.pos = menu.pos;
        ev.flags |= why;
        if menu.remote.is_none() {
            detached::refresh(&mut menu, level);
        }
        plugin::pull(&mut menu);
        let player = menu.player;
        let was_dead = acting_dead(level);
        let mut view = ContainerView::of(&mut menu, inv, level);
        // One of another world's slots closes in both worlds.
        view.may_change = view.menu.remote.is_none();
        ev.flags |= u32::from(view.may_change) * menu_flag::CHANGES;
        hooks.event_lent(crate::hooks::HookWorld::NONE, &mut ev, player, &mut view);
        // `hasInfiniteMaterials` of what goes back is read live.
        if let Some(acting) = level.entities.acting.as_deref() {
            who.infinite = acting.game_mode() == soulshale_config::GameMode::Creative;
        }
        if !was_dead && acting_dead(level) {
            who.dead = true;
            who.drops_all = true;
        }
        // As Paper, what closes now is what is open now: nothing where a handler closed the menu
        // itself, the menu it opened instead without another event.
        if menu.is_none() {
            return;
        }
    }
    close_quietly(inv, level, *menu, who, drops, sink);
}

/// Whether the player whose menu closes is dead.
fn acting_dead(level: &Level) -> bool {
    (level.entities.acting.as_deref()).is_some_and(|a| a.survival.is_dead_or_dying())
}

/// Closes the menu a handler opened inside the event of the client closing another one, or its own
/// inventory: as on Paper, without another event.
pub(crate) fn close_opened(
    inv: &mut PlayerInventory,
    level: &mut Level,
    who: Opener,
    drops: &mut Vec<Drop>,
    sink: &dyn PacketSink,
) {
    if let Some(menu) = inv.container.take() {
        close_quietly(inv, level, *menu, who, drops, Some(sink));
    }
}

/// The rest of [`close_as`] after its event, for `menu` out of `inv`.
fn close_quietly(
    inv: &mut PlayerInventory,
    level: &mut Level,
    mut menu: ContainerMenu,
    who: Opener,
    drops: &mut Vec<Drop>,
    sink: Option<&dyn PacketSink>,
) {
    if let Some(sink) = sink {
        sink.send(&ContainerCloseClientbound {
            container_id: menu.state.container_id,
        });
    }
    // `AbstractContainerMenu.removed`: the carried stack goes back.
    let carried = std::mem::take(&mut menu.state.carried);
    give_back(inv, carried, who, drops);
    // `ChestMenu.removed` etc.: one viewer less.
    for pos in menu.viewed().into_iter().flatten() {
        if detached::can_stop(&menu, level, pos) {
            crate::hooks::acting::with_inventory(inv, level, Some(menu.out()), |level| {
                blocks::stop_open(level, pos, who.spectator, menu.opener);
            });
        }
    }
    // `stopOpen` of a chest minecart or chest boat (hopper minecarts have none); a vehicle
    // that is gone is heard where its menu was opened.
    if let Storage::Entity(id) = menu.storage
        && matches!(menu.kind, MenuKind::Generic { .. })
        && !who.spectator
    {
        let at = level.entities.store.get(id).map(|e| e.pos());
        crate::hooks::acting::with_inventory(inv, level, Some(menu.out()), |level| {
            level.game_event(
                crate::game_events::events().container_close,
                at.unwrap_or_else(|| crate::game_events::center(menu.pos)),
                crate::level::game_event::GameEventContext::of(menu.opener),
            );
        });
    }
    // `CraftingMenu.removed`: the grid goes back; workstations give their inputs back.
    if menu.kind == MenuKind::Crafting {
        for stack in menu.local.drain(..).skip(1) {
            give_back(inv, stack, who, drops);
        }
    }
    let inputs = crate::menu::workstation::result_slot(menu.kind)
        .or((menu.kind == MenuKind::Enchantment).then_some(2));
    if let Some(result) = inputs {
        let inputs: Vec<ItemStack> = menu.local.drain(..).take(result).collect();
        for stack in inputs {
            give_back(inv, stack, who, drops);
        }
    }
    // `MerchantMenu.removed`: the merchant stops trading, the payment goes back (drops when
    // the player left or, unlike in other menus, is dead).
    if menu.kind == MenuKind::Merchant {
        let who = Opener {
            drops_all: who.drops_all || who.dead,
            ..who
        };
        crate::menu::merchant::removed(level, menu.storage, menu.opener);
        for stack in menu.local.drain(..).take(2) {
            give_back(inv, stack, who, drops);
        }
    }
    // `BeaconMenu.removed`: the payment drops.
    if menu.kind == MenuKind::Beacon {
        for stack in menu.local.drain(..) {
            if !stack.is_empty() {
                drops.push(Drop {
                    stack,
                    thrown: false,
                });
            }
        }
    }
    // `inventoryMenu.transferState(containerMenu)`.
    let n = menu.kind.container_slots();
    inv.menu.transfer_from(&menu.state, |slot| {
        let index = match slot {
            9..=35 => slot,
            36..=44 => slot - 36,
            _ => return None,
        };
        match index {
            0..=8 => Some(n + 27 + index),
            _ => Some(n + index - 9),
        }
    });
}

/// `dropOrPlaceInInventory`.
pub(super) fn give_back(
    inv: &mut PlayerInventory,
    stack: ItemStack,
    who: Opener,
    drops: &mut Vec<Drop>,
) {
    if stack.is_empty() {
        return;
    }
    if who.disconnected || who.drops_all {
        drops.push(Drop {
            stack,
            thrown: false,
        });
    } else {
        inv.place_back(stack, who.infinite, drops);
    }
}
