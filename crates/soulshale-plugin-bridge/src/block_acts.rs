//! The block actions of blocks 1.7 (`Blocks::act`): what Paper's block states do with the
//! block in the world, through the game's own code (jukeboxes, decorated pots, sculk
//! catalysts and shriekers, creaking hearts).

use soulshale_abi::blocks::{BlockActionSpec, block_action};
use soulshale_abi::{BlockPos, Value, WorldHandle, status};
use soulshale_game::level::BlockEntity;
use soulshale_plugin_host::api::{BlocksWrite, Error, Result};

use super::entity_gaps::{block, flag, uuid, value};
use super::{LevelView, LevelWrite, PluginWorld};

fn at(pos: BlockPos) -> soulshale_base::BlockPos {
    soulshale_base::BlockPos::new(pos.x, pos.y, pos.z)
}

fn wrong_block() -> Error {
    Error::invalid("the block cannot do this action")
}

fn not_loaded() -> Error {
    Error::new(status::NOT_LOADED, "the chunk is not loaded")
}

/// Runs an action of the block at `pos`; the value it wrote.
pub(super) fn act(w: &mut impl LevelWrite, pos: BlockPos, spec: &BlockActionSpec) -> Result<Value> {
    if (spec.size as usize) < std::mem::offset_of!(BlockActionSpec, data) {
        return Err(Error::invalid("the action spec is too small"));
    }
    if spec.action == block_action::BREAK_AS_PLAYER {
        return w.break_as_player(at(pos), spec).map(flag);
    }
    let level = w.level_mut()?;
    let pos = at(pos);
    if level.loaded_block(pos).is_none() {
        return Err(not_loaded());
    }
    match spec.action {
        block_action::JUKEBOX_START => soulshale_game::block::start_playing(level, pos)
            .map(flag)
            .ok_or_else(wrong_block),
        block_action::JUKEBOX_EJECT => soulshale_game::block::jukebox_eject(level, pos)
            .map(flag)
            .ok_or_else(wrong_block),
        block_action::POT_WOBBLE => {
            let negative = match spec.arg {
                0 => false,
                1 => true,
                _ => return Err(Error::invalid("unknown wobble style")),
            };
            soulshale_game::block::pot_wobble(level, pos, negative)
                .then(|| flag(true))
                .ok_or_else(wrong_block)
        }
        block_action::CATALYST_BLOOM => {
            let charge = i32::try_from(spec.arg)
                .ok()
                .filter(|c| *c >= 0)
                .ok_or_else(|| Error::invalid("the charge must be within 0 and i32::MAX"))?;
            soulshale_game::block::plugin_bloom(level, pos, at(spec.at), charge)
                .then(|| flag(true))
                .ok_or_else(wrong_block)
        }
        block_action::SHRIEKER_SHRIEK => {
            if !matches!(level.block_entity(pos), Some(BlockEntity::SculkShrieker(_))) {
                return Err(wrong_block());
            }
            let player = if spec.target.is_nil() {
                None
            } else {
                let id = level
                    .entities
                    .store
                    .by_uuid(spec.target.to_u128())
                    .filter(|&id| level.entities.player(id).is_some())
                    .ok_or_else(|| Error::invalid("the player is not in this world"))?;
                Some(id)
            };
            soulshale_game::block::try_shriek(level, pos, player);
            Ok(flag(true))
        }
        block_action::CREAKING_HEART_SPAWN => {
            let id = soulshale_game::block::spawn_creaking(level, pos).ok_or_else(wrong_block)?;
            Ok(match id.and_then(|id| level.entities.store.get(id)) {
                Some(e) => uuid(e.uuid()),
                None => value(soulshale_abi::value_tag::NONE),
            })
        }
        block_action::CREAKING_HEART_SPREAD => {
            let placed =
                soulshale_game::block::plugin_spread_resin(level, pos).ok_or_else(wrong_block)?;
            Ok(placed.map_or_else(|| value(soulshale_abi::value_tag::NONE), block))
        }
        _ => Err(Error::invalid("unknown block action")),
    }
}

/// Breaks the block at `pos` with the player `spec` names, on the whole level, in its place
/// behind the plugins' waiting writes.
pub(super) fn break_as_player(
    PluginWorld(level, frame): &mut PluginWorld<'_>,
    pos: soulshale_base::BlockPos,
    spec: &BlockActionSpec,
) -> Result<bool> {
    let dimension = level.dimension().to_owned();
    if level.level().loaded_block(pos).is_none() {
        return Err(not_loaded());
    }
    let player = spec.target.to_u128();
    level.in_order(Some(player))?;
    let level = level.level_mut();
    level.note_plugin_write();
    Ok(frame.break_as_player(level, &dimension, player, pos))
}

/// [`break_as_player`] inside an event: with the acting player's own hands where its site
/// breaks blocks, else on the whole level with the acting players standing in it.
pub(super) fn break_in_event(
    view: &mut LevelView<'_>,
    pos: soulshale_base::BlockPos,
    spec: &BlockActionSpec,
) -> Result<bool> {
    if let Ok(level) = view.level_mut() {
        if level.loaded_block(pos).is_none() {
            return Err(not_loaded());
        }
        let play = view.play_mut();
        if let Some(broke) = play.and_then(|p| p.break_block(spec.target.to_u128(), pos)) {
            return Ok(broke);
        }
    }
    let mut broke = None;
    let world = WorldHandle {
        index: view.id,
        generation: 0,
    };
    let (x, y, z) = (pos.x, pos.y, pos.z);
    let at = BlockPos { x, y, z };
    view.on_standing(&mut |w| broke = Some(BlocksWrite::act(w, world, at, spec)));
    let value = broke.unwrap_or_else(|| Err(Error::wrong_owner()))?;
    Ok(value.i != 0)
}
