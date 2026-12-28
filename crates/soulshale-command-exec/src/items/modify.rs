//! `/item` and `/enchant`.

use super::super::Env;
use super::super::loot_cmd;
use super::super::select;
use super::super::source::CommandSource;
use super::super::tracker::Tracker;
use super::{
    EntitySlot, Known, Provider, SlotsArg, block_container, count_int, entity_slot, error,
    hover_name, is_block, item_block, item_entities, item_with_source, missing, moved_on,
    on_player, player_slot, player_slot_set, settle_awards, slot_get, slot_range, slot_set,
    slots_arg, source_items, sync_inventory,
};
use crate::engine::handle_error;
use crate::handover::in_world;
use crate::syntax::ItemOp;
use select::Target;
use soulshale_command::error::CommandError;
use soulshale_command::{Arg as ErrArg, Args};
use soulshale_data::names;
use soulshale_data::registry::{DATA_COMPONENT_TYPE, ITEM};
use soulshale_game::inventory::PlayerInventory;
use soulshale_game::item::ItemStack;
use soulshale_game::level::Level;
use soulshale_protocol::codec::{Reader, write_varint};
use soulshale_protocol::components::ids as component_ids;
use soulshale_protocol::text::{Arg, Color, Component, NamedColor};
use soulshale_world::entity::EntityId;
use std::sync::Arc;

/// `/item (replace|fill|override|modify) ...`.
pub fn item(
    op: ItemOp,
    args: &Args,
    source: &CommandSource,
    env: &mut Env<'_>,
) -> Result<i32, CommandError> {
    let block_target = is_block(args, "target");
    if block_target {
        // The target must be a container before the source is read.
        block_container(args, "target", source, env, true)?;
    }
    let put = match op {
        ItemOp::Modify => None,
        _ => Some(source_items(args, source, env)?),
    };
    if !block_target {
        let targets = item_entities(args, "target", source, env)?;
        return item_entity(op, put, targets, args, source, env);
    }
    if let SlotsArg::Source(name, src) = slots_arg(args, "slots", env)? {
        return item_with_source(op, put, &[], (name.as_deref(), &src), args, source, env);
    }
    let (provider, known) = match put {
        Some((items, known)) => (
            Some(Provider {
                items,
                index: 0,
                op,
            }),
            known,
        ),
        None => (None, None),
    };
    item_block(op, provider, known, args, source, env)
}

/// The stacks `/item replace|fill|override` puts, with their name.
type Put = (Vec<ItemStack>, Option<Known>);

/// `/item ... entity`. The players of a world not at hand are changed there without waiting. What
/// `modify` and a slot source find in their slots is only known there: that part answers from
/// there, and counts one change per player here.
fn item_entity(
    op: ItemOp,
    put: Option<Put>,
    mut targets: Vec<Target>,
    args: &Args,
    source: &CommandSource,
    env: &mut Env<'_>,
) -> Result<i32, CommandError> {
    let slots = slots_arg(args, "slots", env)?;
    let mut sent = 0i32;
    if op == ItemOp::Modify || matches!(slots, SlotsArg::Source(..)) {
        let (here, mut away): (Vec<_>, Vec<_>) = targets
            .into_iter()
            .partition(|t| t.entity.is_some() || env.level_ref(t.world).is_some());
        targets = here;
        while let Some(world) = away.first().map(|t| t.world) {
            let (there, rest): (Vec<_>, Vec<_>) = away.into_iter().partition(|t| t.world == world);
            away = rest;
            sent = sent.saturating_add(count_int(there.len()));
            let (put, args, source) = (put.clone(), args.clone(), source.clone());
            in_world(env.frame, world, move |env| {
                let there = there
                    .into_iter()
                    .filter_map(|mut t| {
                        t.entity = select::find_uuid(&env.level.entities, t.uuid);
                        if t.entity.is_none() {
                            t.world = moved_on(env.global, env.world, t.uuid)?;
                        }
                        Some(t)
                    })
                    .collect();
                if let Err(e) = item_entity(op, put, there, &args, &source, env) {
                    handle_error(&source, env, &e, false);
                }
            });
        }
        if targets.is_empty() && sent > 0 {
            return Ok(sent);
        }
    }
    let changed = match (slots, put) {
        (SlotsArg::Source(name, src), put) => {
            let name = name.as_deref();
            item_with_source(op, put, &targets, (name, &src), args, source, env)
        }
        (SlotsArg::Range, Some(put)) => replace_items(op, put, &targets, args, source, env),
        (SlotsArg::Range, None) => {
            let (slots_name, slots) = slot_range(args, "slots")?;
            modify_items(&targets, &slots_name, &slots, args, source, env)
        }
    };
    changed.map(|n| n.saturating_add(sent))
}

/// `ItemCommands.setItems` on a slot range of entities.
fn replace_items(
    op: ItemOp,
    (items, known): Put,
    targets: &[Target],
    args: &Args,
    source: &CommandSource,
    env: &mut Env<'_>,
) -> Result<i32, CommandError> {
    let provider = Provider {
        items,
        index: 0,
        op,
    };
    let (slots_name, slots) = slot_range(args, "slots")?;
    let slots: Arc<[i32]> = slots.into();
    let mut selected = 0usize;
    let mut tracker = Tracker::<Component>::default();
    for target in targets {
        let now = env.in_target(target, |level, id| {
            put_stacks(level, id, &slots, provider.clone())
        });
        let (found, changed) = now.unwrap_or_else(|| {
            // A player of a world not at hand: its inventory takes the stacks there as an empty one
            // does here.
            let mut inventory = PlayerInventory::default();
            let mut stacks = provider.clone();
            let (mut found, mut changed) = (0usize, 0i32);
            for slot in slots
                .iter()
                .filter_map(|&i| player_slot(&inventory, i))
                .collect::<Vec<_>>()
            {
                if !stacks.has_next() {
                    break;
                }
                found = found.saturating_add(1);
                let took = player_slot_set(&mut inventory, slot, stacks.next(), true);
                changed = changed.saturating_add(i32::from(took));
            }
            let (slots, stacks) = (Arc::clone(&slots), provider.clone());
            on_player(env, target, move |level, id| {
                put_stacks(level, id, &slots, stacks);
            });
            (found, changed)
        });
        selected = selected.saturating_add(found);
        tracker.track_with(|| target.display(env.global), changed);
    }
    if selected == 0 {
        return Err(error(
            "commands.item.target.no_such_slot",
            vec![ErrArg::Str(slots_name)],
        ));
    }
    settle_awards(env, targets);
    replace_feedback(&tracker, known, source, env)
}

/// Puts the stacks into the slots an entity has: how many it was given and how many it took.
fn put_stacks(
    level: &mut Level,
    id: EntityId,
    slots: &[i32],
    mut stacks: Provider,
) -> (usize, i32) {
    let here: Vec<EntitySlot> = slots
        .iter()
        .filter_map(|&i| entity_slot(&level.entities, id, i))
        .collect();
    let (mut found, mut changed) = (0usize, 0i32);
    for slot in here {
        if !stacks.has_next() {
            break;
        }
        found = found.saturating_add(1);
        if slot_set(level, id, slot, stacks.next()) {
            changed = changed.saturating_add(1);
        }
    }
    if changed > 0 {
        sync_inventory(level, id);
    }
    (found, changed)
}

/// The feedback of `/item replace|fill|override` on entities.
pub fn replace_feedback(
    tracker: &Tracker<Component>,
    known: Option<Known>,
    source: &CommandSource,
    env: &Env<'_>,
) -> Result<i32, CommandError> {
    match known {
        Some(item) => tracker.feedback(
            source,
            env,
            true,
            false,
            Some(error(
                "commands.item.target.failed.known_item",
                vec![ErrArg::Str(item.text.clone())],
            )),
            |one, n, total| match one {
                Some(entity) => Component::translatable_args(
                    "commands.item.entity.replace.success.single.known_item",
                    vec![
                        Arg::Int(total),
                        Arg::from(entity.clone()),
                        Arg::from(item.display.clone()),
                    ],
                ),
                None => Component::translatable_args(
                    "commands.item.entity.replace.success.multiple.known_item",
                    vec![Arg::Int(n), Arg::from(item.display.clone())],
                ),
            },
        ),
        None => tracker.feedback(
            source,
            env,
            true,
            false,
            Some(error("commands.item.target.failed", vec![])),
            |one, n, total| match one {
                Some(entity) => Component::translatable_args(
                    "commands.item.entity.replace.success.single",
                    vec![Arg::Int(total), Arg::from(entity.clone())],
                ),
                None => Component::translatable_args(
                    "commands.item.entity.replace.success.multiple",
                    vec![Arg::Int(n)],
                ),
            },
        ),
    }
}

/// `ItemCommands.modifyItems` on entities: the modifier on every non-empty selected slot.
fn modify_items(
    targets: &[Target],
    slots_name: &str,
    slots: &[i32],
    args: &Args,
    source: &CommandSource,
    env: &mut Env<'_>,
) -> Result<i32, CommandError> {
    let modifier = loot_cmd::resource_or_inline(args, "modifier")?;
    let mut selected = 0usize;
    let mut tracker = Tracker::<Component>::default();
    for target in targets {
        let changed = env.at_target(target, |env, target| {
            let Some(id) = target.entity else {
                return Ok(None);
            };
            let here: Vec<EntitySlot> = slots
                .iter()
                .filter_map(|&i| entity_slot(&env.level.entities, id, i))
                .collect();
            let mut changed = 0i32;
            for slot in here {
                let stack = slot_get(&env.level.entities, id, slot);
                if stack.is_empty() {
                    continue;
                }
                selected = selected.saturating_add(1);
                let result = loot_cmd::apply_modifier(env, source, &modifier, &stack)?;
                if slot_set(env.level, id, slot, result) {
                    changed = changed.saturating_add(1);
                }
            }
            if changed > 0 {
                sync_inventory(env.level, id);
            }
            Ok(Some(changed))
        })?;
        if let Some(changed) = changed {
            tracker.track_with(|| target.display(env.global), changed);
        }
    }
    if selected == 0 {
        return Err(error(
            "commands.item.target.no_such_slot",
            vec![ErrArg::Str(slots_name.to_owned())],
        ));
    }
    modify_feedback(&tracker, source, env)
}

/// The feedback of `/item modify` on entities.
pub fn modify_feedback(
    tracker: &Tracker<Component>,
    source: &CommandSource,
    env: &Env<'_>,
) -> Result<i32, CommandError> {
    tracker.feedback(
        source,
        env,
        true,
        false,
        Some(error("commands.item.target.failed", vec![])),
        |one, n, total| match one {
            Some(entity) => Component::translatable_args(
                "commands.item.entity.modify.success.single",
                vec![Arg::Int(total), Arg::from(entity.clone())],
            ),
            None => Component::translatable_args(
                "commands.item.entity.modify.success.multiple",
                vec![Arg::Int(n)],
            ),
        },
    )
}

// --- enchant ------------------------------------------------------------------------------------

/// Enchantments of an `ItemEnchantments` wire value: `(id, level)`.
fn read_enchantments(data: &[u8]) -> Vec<(u32, i32)> {
    let mut r = Reader::new(data);
    let mut out = Vec::new();
    let Ok(n) = r.varint() else {
        return out;
    };
    for _ in 0..n.clamp(0, 256) {
        let (Ok(id), Ok(level)) = (r.varint(), r.varint()) else {
            break;
        };
        if let Ok(id) = u32::try_from(id) {
            out.push((id, level));
        }
    }
    out
}

/// `Enchantment.getFullname`: the description in red (curses) or gray, with the level.
fn full_name(
    env: &Env<'_>,
    name: &str,
    description: &Component,
    max_level: i32,
    level: i32,
) -> Component {
    let curse = env.global.systems.game.in_tag(
        names::registry::ENCHANTMENT,
        soulshale_data::tags::enchantment::CURSE.name(),
        name,
    );
    let mut out = description.clone();
    if out.style.color.is_none() {
        out.style.color = Some(Color::Named(if curse {
            NamedColor::Red
        } else {
            NamedColor::Gray
        }));
    }
    if level != 1 || max_level != 1 {
        out = out
            .append(Component::text(" "))
            .append(Component::translatable(
                format!("enchantment.level.{level}"),
                vec![],
            ));
    }
    out
}

/// `/enchant <targets> <enchantment> [<level>]`.
pub fn enchant(
    args: &Args,
    source: &CommandSource,
    env: &mut Env<'_>,
) -> Result<i32, CommandError> {
    let selector = args.selector("targets").ok_or_else(|| missing("targets"))?;
    let targets = select::many(env, source, selector)?;
    let name = args
        .identifier("enchantment")
        .ok_or_else(|| missing("enchantment"))?
        .clone();
    let game = env.global.world.game();
    let Some((id, info)) = game
        .enchantment_id(&name)
        .and_then(|id| Some((id, game.enchanting.get(id)?)))
    else {
        return Err(error(
            "argument.resource.not_found",
            vec![
                ErrArg::Str(name),
                ErrArg::Str(names::menu::ENCHANTMENT.to_owned()),
            ],
        ));
    };
    let level = args.int("level").copied().unwrap_or(1);
    if level > info.max_level {
        return Err(error(
            "commands.enchant.failed.level",
            vec![ErrArg::Int(level), ErrArg::Int(info.max_level)],
        ));
    }
    let single = targets.len() == 1;
    let book = ITEM.id(names::item::ENCHANTED_BOOK);
    let stored = DATA_COMPONENT_TYPE.id(names::data_component_type::STORED_ENCHANTMENTS);
    let mut tracker = Tracker::<Component>::default();
    for target in &targets {
        let display = target.display(env.global);
        if target.kind.info().attributes.is_empty() {
            if single {
                return Err(error(
                    "commands.enchant.failed.entity",
                    vec![ErrArg::Str(display.plain())],
                ));
            }
            continue;
        }
        // Only players of the worlds at hand hold items.
        let enchanted = env.in_target(target, |world, player_id| {
            let entities = &mut world.entities;
            let Some(player) = entities.player_mut(player_id) else {
                if single {
                    return Err(error(
                        "commands.enchant.failed.itemless",
                        vec![ErrArg::Str(display.plain())],
                    ));
                }
                return Ok(false);
            };
            let Some(stack) = player
                .inventory
                .selected_item_mut()
                .filter(|s| !s.is_empty())
            else {
                if single {
                    return Err(error(
                        "commands.enchant.failed.itemless",
                        vec![ErrArg::Str(display.plain())],
                    ));
                }
                return Ok(false);
            };
            let component = if Some(stack.item) == book {
                stored.unwrap_or(component_ids::ENCHANTMENTS)
            } else {
                component_ids::ENCHANTMENTS
            };
            let existing = stack
                .component(component)
                .map(read_enchantments)
                .unwrap_or_default();
            // `EnchantmentHelper.isEnchantmentCompatible` and `canEnchant`.
            let compatible = existing
                .iter()
                .all(|&(other, _)| game.enchanting.compatible(other, id));
            if !game.enchanting.can_enchant(id, stack) || !compatible {
                if single {
                    return Err(error(
                        "commands.enchant.failed.incompatible",
                        vec![ErrArg::Str(hover_name(stack).plain())],
                    ));
                }
                return Ok(false);
            }
            let removed = stack.patch().is_some_and(|p| p.is_removed(component));
            if level > 0 && !removed {
                let mut levels = existing;
                levels.push((id, level.min(255)));
                let mut bytes = Vec::new();
                write_varint(&mut bytes, count_int(levels.len()));
                for (e, l) in levels {
                    write_varint(&mut bytes, i32::try_from(e).unwrap_or(0));
                    write_varint(&mut bytes, l);
                }
                stack.set_component(component, bytes.into());
            }
            sync_inventory(world, player_id);
            Ok(true)
        });
        if enchanted.transpose()?.unwrap_or(false) {
            tracker.track(&display, 1);
        }
    }
    let description = info
        .description
        .clone()
        .unwrap_or_else(|| Component::text(""));
    let full = full_name(env, &name, &description, info.max_level, level);
    tracker.feedback(
        source,
        env,
        true,
        false,
        Some(error("commands.enchant.failed", vec![])),
        |one, n, _| match one {
            Some(entity) => Component::translatable_args(
                "commands.enchant.success.single",
                vec![Arg::from(full), Arg::from(entity.clone())],
            ),
            None => Component::translatable_args(
                "commands.enchant.success.multiple",
                vec![Arg::from(full), Arg::Int(n)],
            ),
        },
    )
}
