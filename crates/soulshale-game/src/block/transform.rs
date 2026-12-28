//! `BlockTransformer.transformBlock`: what the players' and the dispensers' transforms share, and
//! the transform of an item without a player.

use soulshale_base::{BlockPos, Direction, Vec3};
use soulshale_data::block::property::{CHEST_TYPE, FACING};
use soulshale_data::block::values::ChestType;
use soulshale_data::block::{BlockKind, BlockState};

use super::sound_id;
use super::transformer::TransformData;
use crate::actions::{Game, LevelActions};
use crate::game_events::events;
use crate::item::{self, ItemStack};
use crate::output::{GameEventContext, SOUND_BLOCKS};
use crate::state::level::Level;
use crate::update;

/// The first of a transformer's transforms whose faces allow `face` and whose provider gives a
/// state at `pos` (`getOptionalState` with the level random).
pub(crate) fn find_transform(
    level: &mut Level,
    list: &[TransformData],
    pos: BlockPos,
    face: Direction,
) -> Option<(TransformData, BlockState)> {
    for t in list {
        if t.disallowed_faces.contains(&face) {
            continue;
        }
        if let Some(state) = Game::provided_state(level, &t.provider, pos) {
            return Some((t.clone(), state));
        }
    }
    None
}

/// `instanceof CopperChestBlock` (the waxable and scrapable chests).
pub(crate) fn is_copper_chest(state: BlockState) -> bool {
    matches!(
        state.block().info().kind,
        BlockKind::CopperChestBlock | BlockKind::WeatheringCopperChestBlock
    )
}

/// `ChestBlock.getConnectedBlockPos`.
pub(crate) fn connected_chest_pos(pos: BlockPos, state: BlockState) -> BlockPos {
    use soulshale_block::clockwise;
    let facing = state.get(FACING).unwrap_or(Direction::North);
    let side = if state.get(CHEST_TYPE) == Some(ChestType::Left) {
        clockwise(facing)
    } else {
        clockwise(facing).opposite()
    };
    pos.relative(side)
}

/// `Block.updateFromNeighbourShapes`.
pub(crate) fn update_from_neighbour_shapes(
    level: &mut Level,
    state: BlockState,
    pos: BlockPos,
) -> BlockState {
    let mut out = state;
    for direction in crate::block::place::util::UPDATE_SHAPE_ORDER {
        let neighbour = pos.relative(direction);
        let neighbour_state = level.block(neighbour);
        out = level.update_shape(out, pos, direction, neighbour, neighbour_state);
    }
    out
}

/// `Block.popResourceFromFace`.
pub(crate) fn pop_resource_from_face(
    level: &mut Level,
    pos: BlockPos,
    face: Direction,
    stack: ItemStack,
) {
    use crate::block::place::util::DirExt;
    use soulshale_base::random::RandomSource;
    let (sx, sy, sz) = (face.step_x(), face.step_y(), face.step_z());
    let half = 0.125;
    let mut between = |a: f64, b: f64| a + level.random().next_double() * (b - a);
    let x = f64::from(pos.x)
        + 0.5
        + if sx == 0 {
            between(-0.25, 0.25)
        } else {
            f64::from(sx) * (0.5 + half)
        };
    let y = f64::from(pos.y)
        + 0.5
        + if sy == 0 {
            between(-0.25, 0.25)
        } else {
            f64::from(sy) * (0.5 + half)
        }
        - half;
    let z = f64::from(pos.z)
        + 0.5
        + if sz == 0 {
            between(-0.25, 0.25)
        } else {
            f64::from(sz) * (0.5 + half)
        };
    let dx = if sx == 0 {
        between(-0.1, 0.1)
    } else {
        f64::from(sx) * 0.1
    };
    let dy = if sy == 0 {
        between(0.0, 0.1)
    } else {
        f64::from(sy) * 0.1 + 0.1
    };
    let dz = if sz == 0 {
        between(-0.1, 0.1)
    } else {
        f64::from(sz) * 0.1
    };
    // `popResource`: the position and motion are drawn before the stack and the rule are seen.
    if stack.is_empty() || !level.settings.block_drops {
        return;
    }
    crate::block::drops::spawn_item_with_motion(
        level,
        Vec3::new(x, y, z),
        stack,
        Vec3::new(dx, dy, dz),
        10,
    );
}

/// `transformBlock` of an item nobody holds (`UseOnContext.nonPlayer`), used on the `face` of the
/// block at `pos`: whether it changed the block. `may_change` asks the plugins.
pub(crate) fn transform_unheld(
    level: &mut Level,
    stack: &mut ItemStack,
    (pos, face): (BlockPos, Direction),
    list: &[TransformData],
    may_change: impl FnOnce(&Level, BlockState) -> bool,
) -> bool {
    let Some((t, target)) = find_transform(level, list, pos, face) else {
        return false;
    };
    let updated = if t.update_from_neighbors {
        update_from_neighbour_shapes(level, target, pos)
    } else {
        target
    };
    if !may_change(level, updated) {
        return false;
    }
    let old = level.block(pos);
    if let Some(table) = &t.loot {
        for drop in super::interact::interact_loot(level, table, old) {
            if t.drop_from_face {
                pop_resource_from_face(level, pos, face, drop);
            } else {
                super::drops::pop_resource(level, pos, drop);
            }
        }
    }
    if !item::is_stackable(stack) {
        let data = level.game_data_arc().cloned();
        let damage = t.item_damage_per_use;
        crate::durability::hurt_and_break(data.as_deref(), stack, damage, level.random());
    } else if t.consume_on_use {
        stack.shrink(1);
    }
    level.set_block(pos, updated, update::ALL_IMMEDIATE);
    let changed = |level: &mut Level, at, state| {
        let context = GameEventContext::with_state(None, state);
        level.game_event_block(events().block_change, at, context);
        if t.particle != 0 {
            level.level_event(None, t.particle, at, 0);
        }
    };
    level.play_block_sound(None, pos, sound_id(&t.sound), SOUND_BLOCKS, 1.0, 1.0);
    changed(level, pos, updated);
    if t.copper_chest
        && is_copper_chest(old)
        && old.get(CHEST_TYPE).is_some_and(|v| v != ChestType::Single)
    {
        let other = connected_chest_pos(pos, old);
        let state = level.block(other);
        changed(level, other, state);
    }
    true
}
