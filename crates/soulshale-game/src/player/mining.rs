//! How fast a player breaks a block (`Player.getDestroySpeed`, `BlockState.getDestroyProgress`),
//! for the player's own breaking and for plugins (Bukkit's `Block.getBreakSpeed`).

use soulshale_data::block::{BlockState, flags as block_flags};

use super::play::{Actor, GameData, MINING_ATTRIBUTES};
use crate::inventory::PlayerInventory;
use crate::item;

/// `getDestroyProgress` of `state` for a player: its main hand, equipment, mining attributes
/// and effects.
#[allow(
    clippy::float_cmp,
    reason = "Vanilla's exact check for a neutral factor (1)"
)]
pub fn destroy_progress(
    actor: &Actor,
    inventory: &PlayerInventory,
    data: &GameData,
    state: BlockState,
) -> f32 {
    let attribute = |i: usize, base: f64| {
        let name = MINING_ATTRIBUTES.get(i).copied().unwrap_or_default();
        // The own modifiers join the equipment's (`AttributeInstance.calculateValue`).
        let own = actor.own_mining.and_then(|o| o.get(i).copied());
        let mut modifiers = Vec::new();
        if let Some((_, add, multiplied_base, multiplied_total)) = own {
            modifiers.extend([(0, add), (1, multiplied_base)]);
            if multiplied_total != 1.0 {
                modifiers.push((2, multiplied_total - 1.0));
            }
        }
        for slot in super::encode::EQUIPMENT_SLOTS {
            item::attribute_modifiers(
                Some(data),
                inventory.equipment(slot),
                slot,
                name,
                &mut modifiers,
            );
        }
        let base = own.and_then(|(base, ..)| base).unwrap_or(base);
        let (min, max) = (actor.mining_limits.get(i).copied()).unwrap_or((f64::MIN, f64::MAX));
        let value = item::attribute_value(base, &modifiers, min, max);
        #[allow(
            clippy::cast_possible_truncation,
            clippy::as_conversions,
            reason = "Java's primitive cast"
        )]
        let value = value as f32;
        value
    };
    progress_with(
        actor,
        inventory.selected_item(),
        data,
        state,
        [attribute(0, 0.0), attribute(1, 1.0), attribute(2, 0.2)],
    )
}

/// `getDestroyProgress` of `state` for a player that holds `tool`, with the values of its
/// `mining_efficiency`, `block_break_speed` and `submerged_mining_speed`.
#[allow(
    clippy::float_cmp,
    reason = "Vanilla's exact check for an unbreakable block (-1)"
)]
pub fn progress_with(
    actor: &Actor,
    tool: &item::ItemStack,
    data: &GameData,
    state: BlockState,
    [efficiency, break_speed, submerged]: [f32; 3],
) -> f32 {
    let speed = state.misc().destroy_speed;
    if speed == -1.0 {
        return 0.0;
    }
    let correct = !state.has(block_flags::REQUIRES_CORRECT_TOOL)
        || data.tools.is_correct_for_drops(tool, state);
    let player_speed = crate::inventory::destroy_speed(
        &data.tools,
        tool,
        state,
        efficiency,
        actor.dig_speed,
        actor.mining_fatigue,
        break_speed,
        actor.eyes_in_water.then_some(submerged),
        actor.on_ground,
    );
    let modifier = if correct { 30.0 } else { 100.0 };
    player_speed / speed / modifier
}
