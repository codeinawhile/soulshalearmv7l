//! What `BlockItem.place` does to a block it just placed, for players and dispensers.

use soulshale_base::{BlockPos, Direction};
use soulshale_data::block::property::{HAS_RECORD, WATERLOGGED};
use soulshale_data::block::{BlockState, ids};
use soulshale_protocol::components::ids as components;
use soulshale_world::entity::EntityId;

use super::place::{self, PlaceContext};
use crate::actions::{BlockNbt, Game};
use crate::item::ItemStack;
use crate::output::SOUND_BLOCKS;
use crate::state::level::Level;
use crate::update;

/// `BlockItem.updateCustomBlockEntityTag`, `updateBlockEntityComponents` and `Block.setPlacedBy`
/// of the block `placed` from `stack`. `game_master`: whether the block entity data of operator
/// blocks counts.
pub(crate) fn set_placed_by(
    level: &mut Level,
    target: BlockPos,
    stack: &ItemStack,
    placed: BlockState,
    entity: Option<EntityId>,
    game_master: bool,
) {
    Game::apply_block_entity_data(level, target, stack, game_master);
    Game::apply_components(level, target, stack);
    super::redstone::set_placed_by(level, placed, target);
    super::crafter::set_placed_by(level, placed, target);
    let has_data = stack.component(components::BLOCK_ENTITY_DATA).is_some();
    super::technical::command_block::set_placed_by(level, placed, target, has_data);
    if placed.block() == ids::STRUCTURE_BLOCK {
        super::technical::structure_block::set_placed_by(level, target, entity);
    }
    if placed.block() == ids::TRIPWIRE_HOOK {
        super::tripwire::hook_set_placed_by(level, target, placed);
    }
    // `JukeboxBlock.setPlacedBy`: a record in the item's block entity data.
    if placed.block() == ids::JUKEBOX
        && Game::block_entity_data_contains(stack, "RecordItem")
        && let Some(with) = placed.with(HAS_RECORD, true)
    {
        level.set_block(target, with, update::CLIENTS);
    }
    // `DriedGhastBlock.setPlacedBy`: its own sound to everyone.
    if placed.block() == ids::DRIED_GHAST {
        let sound = if placed.get(WATERLOGGED) == Some(true) {
            "block.dried_ghast.place_in_water"
        } else {
            "block.dried_ghast.place"
        };
        level.play_block_sound(None, target, super::sound_id(sound), SOUND_BLOCKS, 1.0, 1.0);
    }
}

/// The other blocks of the `state` a dispenser placed at `ctx.pos`: the upper half of a door, the
/// head of a bed, the topper of a pale moss carpet.
pub(crate) fn place_extra(level: &mut Level, ctx: &PlaceContext, state: BlockState) {
    use soulshale_base::random::RandomSource;
    let mut extra = Vec::new();
    place::placed_extra(state, ctx.pos, ctx, level, &mut extra);
    let mut random = level.random_ref().clone();
    let topper = place::mossy_carpet_topper(state, ctx.pos, level, &mut || random.next_boolean());
    *level.random() = random;
    extra.extend(topper.map(|topper| (ctx.pos.relative(Direction::Up), topper)));
    for (pos, state) in extra {
        level.set_block(pos, state, update::ALL);
    }
}
