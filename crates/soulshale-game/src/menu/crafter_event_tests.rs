//! The events of a plugin's crafter menu while its handlers read and write it.

use soulshale_base::Vec3;
use soulshale_protocol::packets::play::serverbound::ContainerInput;

use super::ClickContext;
use super::container::MenuKind;
use super::plugin_write_tests::open_chest;
use super::tests::{install_data, stack};
use crate::hooks::{Event, EventKind, GameHooks, HookWorld, LentMenu};
use crate::level::Level;

/// A plugin's crafter menu asks for its result as a crafter block's (Bukkit's
/// `PrepareItemCraftEvent`): as it is built and for every slot that changed. The handlers read
/// and write its shared container meanwhile, and nobody takes the shown result.
#[test]
fn plugin_crafter_prepares_its_result_and_keeps_it() {
    use crate::hooks::codes::craft_prepare::{CRAFTER, OPENING};
    use std::sync::{Arc, Mutex};
    struct OnPrepare(
        Arc<super::SharedContainer>,
        Mutex<Vec<(u32, i32)>>,
        Mutex<bool>,
    );
    impl OnPrepare {
        fn take(&self) -> Vec<(u32, i32)> {
            std::mem::take(&mut *self.1.lock().expect("events"))
        }
    }
    impl GameHooks for OnPrepare {
        fn wants(&self, kind: EventKind) -> bool {
            kind == EventKind::CraftPrepare
        }
        fn event_lent(&self, _: HookWorld<'_>, ev: &mut Event, _: u128, lent: &mut dyn LentMenu) {
            assert_eq!(ev.text, "minecraft:crafter_3x3");
            let logs = self.0.get(0).expect("slot").count;
            self.1.lock().expect("events").push((ev.flags, logs));
            let living = lent.play().is_some_and(|p| p.world().attributes.is_some());
            *self.2.lock().expect("living") &= living;
            if logs == 2 && self.0.get(8).is_some_and(|s| s.is_empty()) {
                // One write through the container, one through the menu.
                assert!(self.0.set(8, stack("dirt", 1)));
                lent.slots_mut()
                    .container_set_item(None, 7, stack("stone", 1));
            }
        }
    }
    let data = install_data();
    let (mut level, _) = open_chest(&[]);
    let viewer = crate::block::spawner_tests::add_player(
        &mut level,
        Vec3::default(),
        soulshale_config::GameMode::Survival,
    );
    let player = level.entities.player_mut(viewer).expect("viewer");
    player.inventory.items[0] = stack("oak_log", 3);
    let store = super::SharedContainer::new(9);
    let hooks = Arc::new(OnPrepare(store.clone(), Mutex::default(), Mutex::default()));
    level.set_hooks(hooks.clone());
    let title = soulshale_protocol::text::Component::text("crafter");
    super::open_shared(&mut level, viewer, MenuKind::Crafter, title, &store).expect("open");
    // The menu itself, then the player's one filled slot.
    assert_eq!(hooks.take(), [(CRAFTER | OPENING, 0); 2]);
    let click = |level: &mut Level, slot: i16, button: i8, input: ContainerInput| {
        let mut players = level.entities.lend_players();
        let p = players
            .get_mut(level.entities.player_row(viewer).expect("row"))
            .expect("viewer");
        let sink = Arc::clone(&p.connection.sink);
        super::with_view(
            &mut p.inventory,
            level,
            Vec3::default(),
            None,
            None,
            |view| {
                let ctx = ClickContext { infinite: false };
                let mut drops = Vec::new();
                super::container::click(Some(&data), view, slot, button, input, ctx, &mut drops);
                assert_eq!(drops.len(), 0);
                super::broadcast_changes(view, sink.as_ref());
            },
        );
        level.entities.restore_players(players);
    };
    let shown = |level: &Level| {
        super::open_menu_item(level, &level.entities, viewer, 45).expect("the result")
    };
    click(&mut level, 36, 0, ContainerInput::Pickup);
    assert_eq!(hooks.take(), [(CRAFTER, 0)]);
    click(&mut level, 0, 1, ContainerInput::Pickup);
    // The grid's slot, then the result it makes.
    assert_eq!(hooks.take(), [(CRAFTER, 1); 2]);
    assert_eq!(shown(&level), stack("oak_planks", 4));
    for (button, input) in [
        (0, ContainerInput::Pickup),
        (0, ContainerInput::QuickMove),
        (3, ContainerInput::Swap),
        (1, ContainerInput::Throw),
    ] {
        click(&mut level, 45, button, input);
    }
    assert_eq!(hooks.take(), []);
    // A double click there collects the cursor's item from the grid, never the result.
    click(&mut level, 45, 0, ContainerInput::PickupAll);
    assert_eq!(hooks.take(), [(CRAFTER, 0); 2]);
    assert_eq!(
        super::cursor(&level.entities, viewer),
        Some(stack("oak_log", 3))
    );
    click(&mut level, 0, 1, ContainerInput::Pickup);
    assert_eq!(hooks.take(), [(CRAFTER, 1); 2]);
    assert_eq!(
        super::cursor(&level.entities, viewer),
        Some(stack("oak_log", 2))
    );
    click(&mut level, 0, 1, ContainerInput::Pickup);
    // The handlers' own writes into the grid ask again and leave no recipe.
    assert!(hooks.take().len() >= 3);
    assert_eq!(store.get(7), Some(stack("stone", 1)));
    assert_eq!(store.get(8), Some(stack("dirt", 1)));
    assert!(shown(&level).is_empty());
    // A cursor a plugin writes goes out with a broadcast, whose handlers read the container.
    store.set(8, crate::item::ItemStack::EMPTY);
    super::set_cursor(&mut level, viewer, stack("oak_log", 1)).expect("open");
    assert_ne!(hooks.take(), []);
    // The tick's broadcast has the player out of the level, its handlers read it all the same.
    *hooks.2.lock().expect("living") = true;
    store.set(6, stack("dirt", 1));
    super::broadcast_container_slots(&mut level, viewer);
    // The slot, and the one the handlers wrote in the last round; each once.
    assert_eq!(hooks.take(), [(CRAFTER, 2); 2]);
    super::broadcast_container_slots(&mut level, viewer);
    assert_eq!(hooks.take(), []);
    // A result a plugin writes, then the one computed anew.
    super::with_open_menu(&mut level, viewer, |slots, _| {
        slots.container_set_item(None, 45, stack("dirt", 1));
    });
    super::broadcast_container_slots(&mut level, viewer);
    assert_eq!(hooks.take(), [(CRAFTER, 2); 2]);
    assert!(*hooks.2.lock().expect("living"));
    store.set(6, crate::item::ItemStack::EMPTY);
    assert!(super::close_for(&mut level, viewer));
    assert_eq!(store.get(0), Some(stack("oak_log", 2)));
    let inventory = &level.entities.player(viewer).expect("viewer").inventory;
    let logs = |s: &&crate::item::ItemStack| s.item == stack("oak_log", 1).item;
    assert_eq!(
        inventory
            .items
            .iter()
            .filter(logs)
            .map(|s| s.count)
            .sum::<i32>(),
        1
    );
    assert!(
        !inventory
            .items
            .iter()
            .any(|s| s.item == stack("oak_planks", 1).item)
    );
}
