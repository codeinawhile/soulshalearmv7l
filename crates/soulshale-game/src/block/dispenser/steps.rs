//! The `minecraft:dispense_behavior` component of a stack: the steps a dispenser tries with it, one
//! after another, until one stops (`DispenseBehavior.dispense`). Items without the component go
//! the way of [`super::Behaviour`], which knows the lists of Vanilla's items.

use std::sync::Arc;

use soulshale_block::StateExt;
use soulshale_data::block::BlockState;
use soulshale_data::block::ids;
use soulshale_data::item::ids as items;
use soulshale_gamedata::GameData;
use soulshale_gamedata::dispense::{Step, Transformer};
use soulshale_protocol::components::ids::DISPENSE_BEHAVIOR;

use super::equipment::{Equip, dispense_equipment};
use super::hooked::{self, Asked, MAX_REPLACED};
use super::{Behaviour, Source, Way, arms, taken};
use crate::actions::{Game, MinecartActions, MobAnimal, MobUndead};
use crate::block::transform;
use crate::hooks::EventKind;
use crate::item::{self, ItemStack, Patched};
use crate::state::Level;

/// The steps of the component of `stack`, `None` without one. A removed component has none, and so
/// has one that names an entry no data pack has.
pub(super) fn of(data: Option<&GameData>, stack: &ItemStack) -> Option<Arc<[Step]>> {
    let value = match item::patched(stack, DISPENSE_BEHAVIOR) {
        Patched::Default => return None,
        Patched::Removed => return Some(Arc::default()),
        Patched::Value(value) => value,
    };
    let mut rest = value;
    let mut budget = soulshale_nbt::Budget::input(rest.len());
    let tag = soulshale_nbt::read::read_network(&mut rest, &mut budget);
    let steps = tag.ok().flatten().and_then(|tag| {
        let value = soulshale_nbt::json::from_nbt(&tag);
        match data {
            Some(data) => data.dispense_behaviors.resolve(&value),
            None => Step::parse_list(&value),
        }
    });
    Some(steps.unwrap_or_default())
}

/// The behaviour that carries out `step` with `stack`, where there is one.
fn behaviour(stack: &ItemStack, step: &Step) -> Option<Behaviour> {
    use Behaviour as B;
    Some(match step {
        Step::DropItem => B::Default,
        Step::PlaceArmorStand => B::Entity,
        Step::PlaceBoat => B::Boat,
        Step::PlaceMinecart => B::Minecart,
        Step::PlaceBlock => B::ShulkerBox,
        Step::GrowPlant => B::BoneMeal,
        Step::BrushArmadillo => B::Brush,
        Step::SpawnGolem => B::CarvedPumpkin,
        Step::SpawnWither => B::WitherSkull,
        Step::SpawnMob => B::SpawnEgg,
        Step::SpawnTnt => B::Tnt,
        Step::EquipSulfurCube => B::SulfurCube,
        Step::EquipChest => B::Chest,
        Step::FillBucket => B::EmptyBucket,
        // Water, lava, powder snow and mobs.
        Step::EmptyBucket => super::registered(item::item_id(stack))
            .filter(|b| matches!(b, B::FilledBucket | B::PowderSnowBucket))?,
        Step::FillBottle => B::GlassBottle,
        Step::ChargeRespawnAnchor => B::Glowstone,
        Step::ConvertToMud => B::Potion,
        Step::Ignite => B::FlintAndSteel,
        Step::Shear => B::Shears,
        Step::Shoot(_) => B::Projectile,
        Step::TransformBlock(_) => B::Honeycomb,
        Step::InsertIntoContainer | Step::Equip => return None,
    })
}

/// The transforms of a `transform_block` step.
fn transforms<'a>(
    data: Option<&'a GameData>,
    transformer: &'a Transformer,
) -> &'a [soulshale_gamedata::transformer::TransformData] {
    match transformer {
        Transformer::Inline(list) => list,
        Transformer::Id(id) => data
            .and_then(|d| d.block_transformers.get(id))
            .unwrap_or_default(),
    }
}

/// Whether `step` can do something with `stack` in front of the dispenser, so far as that shows
/// before (`DispenseResult.failure()` else).
fn acts(level: &Level, source: Source, stack: &ItemStack, step: &Step) -> bool {
    let target = source.target();
    let id = item::item_id(stack);
    match step {
        Step::PlaceBoat => super::boat_place(level, source, stack).is_some(),
        Step::PlaceMinecart => {
            crate::state::minecart::MinecartKind::of_item(id).is_some()
                && Game::dispense_place(level, source.pos, source.facing).is_some()
        }
        Step::PlaceBlock => id.block().is_some(),
        Step::SpawnGolem => arms::finishes_golem(level, target),
        Step::SpawnWither => {
            id == items::WITHER_SKELETON_SKULL && arms::finishes_wither(level, target)
        }
        Step::SpawnMob => Game::spawn_egg_type(stack).is_some(),
        Step::SpawnTnt => level.settings.tnt_explodes,
        Step::EquipSulfurCube if !Game::swallowable(level.game_data(), stack) => false,
        Step::EquipChest if id != items::CHEST => false,
        Step::Shoot(_) => super::projectile_item_config(stack).is_some(),
        Step::TransformBlock(transformer) => !transforms(level.game_data(), transformer).is_empty(),
        step => {
            behaviour(stack, step).is_none_or(|b| hooked::acts_in_front(level, target, stack, b))
        }
    }
}

/// `DispenseResult`, with what is left of the stack.
enum Done {
    Success(ItemStack),
    /// `StoppingFailure`.
    Stopped,
    Failure,
}

/// `execute(source, dispensed)` of a step other than `equip` and `insert_into_container`.
fn execute(level: &mut Level, source: Source, mut stack: ItemStack, step: &Step) -> Done {
    let target = source.target();
    match step {
        Step::Shoot(shot) => {
            super::shoot_shot(level, source, &stack, shot);
            stack.shrink(1);
            return Done::Success(stack);
        }
        Step::TransformBlock(transformer) => {
            let data = level.game_data_arc().cloned();
            let list = transforms(data.as_deref(), transformer);
            let at = (target, source.facing.opposite());
            let changed = transform::transform_unheld(level, &mut stack, at, list, |level, new| {
                hooked::may_change(level, target, new)
            });
            return if changed {
                Done::Success(stack)
            } else {
                Done::Failure
            };
        }
        _ => {}
    }
    let Some(behaviour) = behaviour(&stack, step) else {
        return Done::Failure;
    };
    let mut success = true;
    let rest = super::execute(level, source, stack, behaviour, &mut success);
    if success {
        Done::Success(rest)
    } else if *step == Step::ChargeRespawnAnchor && level.block(target).is(ids::RESPAWN_ANCHOR) {
        Done::Stopped
    } else {
        Done::Failure
    }
}

/// `playAnimation`, then `playSuccessSound` of the step.
fn play_success(level: &mut Level, source: Source, step: &Step) {
    match step {
        Step::Shoot(shot) => {
            super::play_animation(level, source);
            super::play_shot_sound(level, source, shot);
        }
        Step::Ignite => {
            super::play_animation(level, source);
            super::play_ignite_sound(level, source);
        }
        Step::FillBottle => {
            super::play_animation(level, source);
            super::play_bottle_sound(level, source);
        }
        _ => super::play_success(level, source),
    }
}

/// Dispenses `stack` by its own `steps`, with the events before each that acts; what it returns and
/// `depth` are those of [`hooked::dispense`].
pub(super) fn dispense(
    level: &mut Level,
    state: BlockState,
    mut source: Source,
    mut stack: ItemStack,
    depth: u32,
    steps: &Arc<[Step]>,
) -> Option<ItemStack> {
    let from_slot = depth == 0;
    let data = level.game_data_arc().cloned();
    let other_way =
        |item: &ItemStack| super::way_of(data.as_deref(), item) != Way::Steps(Arc::clone(steps));
    for step in steps.iter() {
        if !acts(level, source, &stack, step) {
            continue;
        }
        if *step == Step::InsertIntoContainer {
            let Some(into) = super::container_in_front(level, source) else {
                continue;
            };
            return super::move_into(level, source, stack, into);
        }
        if *step == Step::Equip {
            if from_slot {
                taken::take_out(level, source, &stack);
            }
            match level.while_moving_items(|level| dispense_equipment(level, source, &mut stack)) {
                Equip::Worn => {
                    super::play_success(level, source);
                    return Some(stack);
                }
                Equip::Other(item) => {
                    if from_slot {
                        taken::put_back(level, source, stack);
                    }
                    if depth < MAX_REPLACED {
                        hooked::dispense(level, state, source, item.with_count(1), depth + 1);
                    }
                    return None;
                }
                Equip::No => {
                    if from_slot && !taken::put_back(level, source, stack.clone()) {
                        return None;
                    }
                    continue;
                }
            }
        }
        source.drops = false;
        source.velocity = None;
        let mut replaced = None;
        if level.hooks_for(EventKind::BlockDispense).is_some() {
            let acting = behaviour(&stack, step).unwrap_or(Behaviour::Default);
            let (velocity, drops) = hooked::velocity(level, source, &stack, acting);
            let Asked { to, item } = hooked::ask(level, state, source, &stack, velocity, depth)?;
            if let Some(item) = &item
                && other_way(item)
            {
                if depth < MAX_REPLACED {
                    source.velocity = None;
                    hooked::dispense(level, state, source, item.with_count(1), depth + 1);
                }
                return None;
            }
            let to = if drops {
                crate::physics::plugin_motion(to)
            } else {
                to
            };
            source.velocity = (drops || aims(step) && to != velocity).then_some(to);
            replaced = item;
        }
        if let Some(item) = replaced {
            if *step == Step::DropItem {
                // The whole replacement drops for one item of the slot.
                if from_slot {
                    taken::take_out(level, source, &stack);
                }
                level.while_moving_items(|level| super::drop_dispensed(level, source, item));
                super::play_success(level, source);
                stack.shrink(1);
                return Some(stack);
            }
            // The other steps use up nothing for a replacement.
            let item = item.with_count(1);
            match level.while_moving_items(|level| execute(level, source, item, step)) {
                Done::Success(_) => {
                    play_success(level, source, step);
                    return None;
                }
                Done::Stopped => break,
                Done::Failure => continue,
            }
        }
        if from_slot {
            taken::take_out(level, source, &stack);
        }
        match level.while_moving_items(|level| execute(level, source, stack.clone(), step)) {
            Done::Success(rest) => {
                play_success(level, source, step);
                return Some(rest);
            }
            done => {
                if from_slot && !taken::put_back(level, source, stack.clone()) {
                    return None;
                }
                if matches!(done, Done::Stopped) {
                    break;
                }
            }
        }
    }
    super::play_failure(level, source);
    None
}

/// Whether the velocity of the event is the direction or the place of what `step` makes.
fn aims(step: &Step) -> bool {
    matches!(
        step,
        Step::Shoot(_) | Step::SpawnTnt | Step::PlaceBoat | Step::PlaceMinecart
    )
}

#[cfg(test)]
mod tests;
