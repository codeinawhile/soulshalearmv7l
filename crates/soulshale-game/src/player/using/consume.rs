//! Eating and drinking: the end of the use of a consumable (`LivingEntity.completeUsingItem`,
//! `Consumable.onConsume`).

use soulshale_base::Vec3;
use soulshale_base::random::RandomSource;
use soulshale_config::GameMode;
use soulshale_data::names;
use soulshale_item::consumable::{Consumable, ConsumeEffect};
use soulshale_protocol::packets::play::clientbound::SoundSource;
use soulshale_protocol::packets::play::serverbound::Hand;
use soulshale_world::entity::EntityId;

use super::site::{UseSite, resend_inventory, used_stack};
use super::{
    UsingItem, emit, finished_event, hand_index, held, item_consumable, player_game_event, random,
    spyglass_stop, stop_quietly, use_vibrations, with_host,
};
use crate::hooks::{Event, EventKind};
use crate::item::{self, ItemStack};
use crate::output::play_sound;
use crate::state::Entities;
use crate::state::context::Env;
use crate::survival::food::FoodProperties;

/// `stack.consume(1, user)`, then `UseRemainder.convertIntoRemainder`: the remainder takes
/// the place of a used up stack, else it goes to the inventory.
fn use_up_consumed(
    ents: &mut Entities,
    env: &mut Env<'_>,
    player: EntityId,
    i: usize,
    stack: &ItemStack,
) {
    let remainder = soulshale_item::consumable::use_remainder(stack);
    let mut extra = None;
    if let Some(p) = ents.player_mut(player) {
        if let Some(s) = p.inventory.kept_mut(i) {
            s.shrink(1);
        }
        if let Some(rest) = remainder
            && let Some(s) = p.inventory.get_mut(i)
        {
            if s.is_empty() {
                *s = rest;
            } else {
                extra = Some(rest);
            }
        }
        // `handleExtraItemsCreatedOnUse`: `inventory.add`, else `drop(extra, false)`.
        if let Some(rest) = &mut extra
            && p.inventory.add(None, rest, false)
        {
            extra = None;
        }
    }
    if let Some(rest) = extra.filter(|r| !r.is_empty()) {
        crate::player::items::drop_from_player(ents, env, player, rest, false);
    }
}

/// Bukkit's `PlayerItemConsumeEvent` of the `stack` in `hand`, the slot `i`: what is left to
/// consume. Empty when a plugin cancelled it or used the stack up meanwhile (`/clear`).
fn ask(
    site: &mut impl UseSite,
    player: EntityId,
    (hand, i): (Hand, usize),
    stack: &ItemStack,
) -> ItemStack {
    let event = site.part(|ents, env| consume_event(ents, env, player, hand, stack));
    if let Some(mut event) = event {
        site.fire(&mut event);
        if event.cancelled {
            // The client sees its inventory again.
            site.part(|ents, _| resend_inventory(ents, player));
            return ItemStack::EMPTY;
        }
    }
    site.part(|ents, _| used_stack(ents, player, i, stack))
}

/// Consumes the `stack` in `hand` at once ([`ask`], [`consume_asked`]).
pub(super) fn consume(
    site: &mut impl UseSite,
    player: EntityId,
    hand: Hand,
    stack: &ItemStack,
    c: &Consumable,
) {
    let i = site.part(|ents, _| hand_index(ents, player, hand));
    let stack = ask(site, player, (hand, i), stack);
    if !stack.is_empty() {
        consume_asked(site, player, i, &stack, c);
    }
}

/// `Consumable.onConsume` of the `stack` a player uses from the slot `i`, then
/// `applyAfterUseComponentSideEffects` (`use_remainder`, `use_cooldown`): sounds, the use
/// statistic, the listeners (`food` feeds, potion contents, stew effects, ominous bottle),
/// the `on_consume_effects` in order, the game event; then the stack shrinks. Returns whether
/// some of the stack is left in the slot.
fn consume_asked(
    site: &mut impl UseSite,
    player: EntityId,
    i: usize,
    stack: &ItemStack,
    c: &Consumable,
) -> bool {
    let pos = site.part(|ents, env| {
        emit(ents, env, player, c, 16);
        if let Some(p) = ents.player_mut(player) {
            p.stats.award(
                crate::stats::Stat::of(crate::stats::StatType::Used, stack.item),
                1,
            );
        }
        ents.store.get(player).map_or(Vec3::ZERO, |e| e.pos())
    });
    // As Paper: the statistic's event before the food's.
    fire_stats(site, player);
    // What its handlers left of the stack is eaten: nothing of one they used up.
    let eaten = site.part(|ents, _| {
        let eaten = used_stack(ents, player, i, stack);
        if let Some(p) = ents.player_mut(player) {
            p.advancements.trigger_item(
                crate::state::advancements::trigger::TriggerKind::CONSUME_ITEM,
                &eaten,
            );
        }
        eaten
    });
    if let Some(food) = soulshale_item::consumable::food(&eaten).filter(|_| !eaten.is_empty()) {
        eat(site, player, &eaten, c, food, pos);
    }
    site.part(|ents, env| {
        let left = finish_consuming(ents, env, player, i, (stack, &eaten), c, pos);
        // The `use_cooldown` of the used stack.
        crate::gameplay_actions::apply_use_cooldown(env.hook_world.level, ents, player, stack);
        left
    })
}

fn consume_event(
    ents: &Entities,
    env: &Env<'_>,
    player: EntityId,
    hand: Hand,
    stack: &ItemStack,
) -> Option<Event> {
    if !env.hooks.wants(EventKind::PlayerItemConsume) {
        return None;
    }
    Some(Event {
        entity: ents.store.get(player)?.uuid(),
        entity_type: names::entity_type::PLAYER.to_owned(),
        item: crate::hooks::event_item(stack),
        cause: match hand {
            Hand::MainHand => crate::hooks::codes::hand::MAIN,
            Hand::OffHand => crate::hooks::codes::hand::OFF,
        },
        ..Event::new(EventKind::PlayerItemConsume)
    })
}

/// [`crate::gameplay_events::fire_player_stats`] of a use.
fn fire_stats(site: &mut impl UseSite, player: EntityId) {
    let events = site.part(|ents, env| {
        let listened = crate::hooks::stat_events::listened(env.hooks);
        let uuid = ents.store.get(player)?.uuid();
        let events = ents.player_mut(player)?.stats.prepare_new(listened)?;
        Some((events, uuid))
    });
    let Some((mut events, uuid)) = events else {
        return;
    };
    crate::hooks::stat_events::fire_events(&mut events, uuid, |event| site.fire(event));
    site.part(|ents, _| {
        if let Some(p) = ents.player_mut(player) {
            p.stats.apply_new(events);
        }
    });
}

/// `FoodProperties.onConsume`: the consume sound for everyone, the food, the burp.
fn eat(
    site: &mut impl UseSite,
    player: EntityId,
    stack: &ItemStack,
    c: &Consumable,
    food: FoodProperties,
    pos: Vec3,
) {
    let burp = site.part(|ents, env| {
        let (pitch, burp) = random(ents, player, |r| {
            let pitch =
                (!c.sound.is_empty()).then(|| 1.0 + 0.4 * (r.next_float() - r.next_float()));
            (pitch, r.next_float() * (1.0 - 0.9) + 0.9)
        })?;
        if let Some(pitch) = pitch {
            play_sound(
                env.out,
                None,
                pos,
                &c.sound,
                SoundSource::Neutral,
                1.0,
                pitch,
                crate::output::sound_seed(env.seeds),
            );
        }
        Some(burp)
    });
    let Some(burp) = burp else {
        return;
    };
    // Bukkit's `FoodLevelChangeEvent`: cancelled, nothing is eaten (the item is used up).
    let food = food_left(site, player, stack, food);
    site.part(|ents, env| {
        if let (Some(food), Some(p)) = (food, ents.player_mut(player)) {
            p.survival.food.eat(&food);
        }
        play_sound(
            env.out,
            None,
            pos,
            names::sound_event::ENTITY_PLAYER_BURP,
            SoundSource::Players,
            0.5,
            burp,
            crate::output::sound_seed(env.seeds),
        );
    });
}

/// Bukkit's `FoodLevelChangeEvent` of `player` eating `stack`: the food with the nutrition a
/// plugin left, `None` when cancelled.
fn food_left(
    site: &mut impl UseSite,
    player: EntityId,
    stack: &ItemStack,
    food: FoodProperties,
) -> Option<FoodProperties> {
    let asked = site.part(|ents, env| {
        if !crate::hook_events::wants_food(env.hooks) {
            return None;
        }
        let uuid = ents.store.get(player)?.uuid();
        let old = ents.player(player)?.survival.food.food_level;
        let new = old.saturating_add(food.nutrition);
        Some((old, crate::hook_events::food_event(uuid, new, Some(stack))))
    });
    let Some((old, mut event)) = asked else {
        return Some(food);
    };
    site.fire(&mut event);
    let level = crate::hook_events::food_left(&event)?;
    Some(FoodProperties {
        nutrition: level.saturating_sub(old),
        ..food
    })
}

/// The rest of [`consume`] after the food, of the used stack and what plugins left of it; whether
/// some of it is left.
fn finish_consuming(
    ents: &mut Entities,
    env: &mut Env<'_>,
    player: EntityId,
    i: usize,
    (stack, eaten): (&ItemStack, &ItemStack),
    c: &Consumable,
    pos: Vec3,
) -> bool {
    let data = env.data;
    let kind = soulshale_data::entity::ids::PLAYER;
    with_host(ents, env, player, |host| {
        crate::effect::consume::listeners(data, eaten, kind, host, Some(player));
    });
    for effect in &c.effects {
        match effect {
            ConsumeEffect::Teleport(diameter, particles) => {
                crate::player::chorus::teleport_randomly(
                    ents,
                    env,
                    player,
                    f64::from(*diameter),
                    *particles,
                );
            }
            ConsumeEffect::PlaySound(sound) => {
                // At the centre of the player's block (`playSound(null, blockPosition(), ..)`).
                let at = ents.store.get(player).map_or(pos, |e| e.pos());
                play_sound(
                    env.out,
                    None,
                    Vec3::new(at.x.floor() + 0.5, at.y.floor() + 0.5, at.z.floor() + 0.5),
                    sound,
                    SoundSource::Players,
                    1.0,
                    1.0,
                    crate::output::sound_seed(env.seeds),
                );
            }
            status => {
                // `apply_effects` rolls its probability with the player's random.
                let roll = if matches!(status, ConsumeEffect::Apply(..)) {
                    random(ents, player, soulshale_base::RandomSource::next_float).unwrap_or(0.0)
                } else {
                    0.0
                };
                with_host(ents, env, player, |host| {
                    crate::effect::consume::apply_status(data, status, kind, host, &mut || roll);
                });
            }
        }
    }
    let events = crate::game_events::events();
    let event = if c.drink { events.drink } else { events.eat };
    player_game_event(ents, env, player, event);
    let creative = ents
        .player(player)
        .is_some_and(|p| p.game_mode == GameMode::Creative);
    if !creative {
        use_up_consumed(ents, env, player, i, stack);
    }
    creative || eaten.count > 1
}

/// `completeUsingItem`: a consumable is consumed (`Item.finishUsingItem`), the client is told
/// (`entity_event` 9).
pub fn finish(site: &mut impl UseSite, player: EntityId, u: UsingItem) {
    site.part(|ents, env| super::super::item_use::begin_use(ents, env, player));
    finish_use(site, player, u);
    site.part(|ents, env| super::super::item_use::end_use(ents, env, player));
}

fn finish_use(site: &mut impl UseSite, player: EntityId, u: UsingItem) {
    // The slot of the use: handlers may select another one.
    let (i, stack, c) = site.part(|ents, env| {
        if let Some(p) = ents.player_mut(player) {
            p.inventory.start_use();
        }
        let i = hand_index(ents, player, u.hand);
        let stack = held(ents, player, u.hand);
        let c = item_consumable(env.data, &stack);
        (i, stack, c)
    });
    let asked = c.map(|c| (ask(site, player, (u.hand, i), &stack), c));
    // `stopUsingItem` comes after `finishUsingItem`: its game event is posted at the end. A
    // handler that stopped the use itself leaves nothing to consume (`useItem` is empty).
    let was_using = site.part(|ents, _| stop_quietly(ents, player));
    // The stack vibrates unless it was used up.
    let left = match asked {
        Some((asked, c)) => {
            was_using && !asked.is_empty() && consume_asked(site, player, i, &asked, &c)
        }
        None => true,
    };
    site.part(|ents, env| {
        // The stack stays; the spyglass stops zooming.
        if item::item_id(&stack).name() == names::item::SPYGLASS {
            let pos = ents.store.get(player).map_or(Vec3::ZERO, |e| e.pos());
            spyglass_stop(env, player, pos);
        }
        finished_event(ents, player);
        if was_using && left && use_vibrations(&stack) {
            let event = crate::game_events::events().item_interact_finish;
            player_game_event(ents, env, player, event);
        }
    });
}
