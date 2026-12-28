//! The item use of a mob: `ItemStack.finishUsingItem` where it eats or drinks what it holds (the
//! food in a fox's mouth, a wandering trader's drink), `Consumable.onConsume` with the stack's
//! `use_remainder`, and the uses plugins start.

use soulshale_base::random::RandomSource;
use soulshale_data::names;
use soulshale_gamedata::GameData;
use soulshale_item::consumable::{self, Consumable, ConsumeEffect};
use soulshale_world::entity::EntityId;

use super::{MobData, Tick};
use crate::actions::{Game, PlayerActions};
use crate::item::{EquipmentSlot, ItemStack};
use crate::state::Entities;
use crate::state::using::{Hand, UsingItem};
use crate::status::active::effect_cause;
use crate::status::consume;

/// `Consumable.emitParticlesAndSounds` with the mob's random and `sound`
/// (`getConsumingSound`); the particles are the client's, only their draws happen here.
pub fn emit_particles_and_sounds(t: &mut Tick<'_, '_>, c: &Consumable, sound: &str, count: i32) {
    if let Some((volume, pitch)) = consume::emit_draws(&mut t.mob().random, c, sound, count) {
        super::kinds::play_sound(t, sound, volume, pitch);
    }
}

/// `finishUsingItem` of the stack in `hand`, `sound` replacing its consume sound
/// (`getConsumeSoundOverride`): the effects, then one item used up. The stack shrinks in
/// place; a used up one leaves its remainder through `setItemSlot`. Further remainders are
/// lost (`handleExtraItemsCreatedOnUse` does nothing for mobs).
pub fn finish_using_item(t: &mut Tick<'_, '_>, hand: EquipmentSlot, sound: Option<&str>) {
    let used = t.mob_ref().equipment.get(hand).clone();
    let Some(c) = consumable::consumable(t.level.game_data(), &used) else {
        return;
    };
    on_consume(t, &used, &c, sound.unwrap_or(&c.sound));
    // A plugin removed the mob in one of the effects' events.
    if !t.exists() || t.mob_ref().removed {
        return;
    }
    let m = t.mob();
    let held = m.equipment.get(hand);
    let in_place = held.same_item_same_components(&used);
    // Dying of the effects dropped the stack (or emptied the hand): nothing is left to use.
    if !in_place && !m.is_alive() {
        return;
    }
    let mut rest = if in_place { held.clone() } else { used.clone() };
    rest.shrink(1);
    let used_up = rest.is_empty();
    if in_place {
        m.equipment.set(hand, rest);
        if used_up && let Some(remainder) = consumable::use_remainder(&used) {
            crate::equip::tick_set_item_slot(t, hand, remainder);
        }
    } else {
        // Replaced meanwhile by a plugin: what is left of the used stack takes the slot again.
        let result = if used_up {
            consumable::use_remainder(&used)
        } else {
            Some(rest)
        };
        if let Some(result) = result {
            crate::equip::tick_set_item_slot(t, hand, result);
        }
    }
    super::equipment::broadcast(t);
}

/// `LivingEntity.startUsingItem(hand)` of a mob as a plugin calls it: the stack in that hand is
/// used for its use duration, whatever it is (nothing while an item is in use or the hand is
/// empty).
pub fn start_hand(ents: &mut Entities, data: Option<&GameData>, id: EntityId, hand: Hand) {
    let Some(m) = ents.mob_mut(id) else {
        return;
    };
    let stack = m.equipment.get(slot_of(hand));
    if m.using_item >= 0 || stack.is_empty() {
        return;
    }
    let started = UsingItem {
        hand,
        item: stack.item,
        ticks: 0,
        duration: Game::use_duration(data, stack),
        crossbow: crate::state::crossbow::UseFlags::default(),
        emptied: false,
    };
    m.plugin_use = Some(Box::new(started));
    m.using_item = 0;
    m.stabbed.clear();
    if let Some(mut e) = ents.store.get_mut(id) {
        e.mark_data_dirty();
    }
}

fn slot_of(hand: Hand) -> EquipmentSlot {
    match hand {
        Hand::MainHand => EquipmentSlot::MainHand,
        Hand::OffHand => EquipmentSlot::OffHand,
    }
}

/// `LivingEntity.updatingUsingItem` of a use a plugin started: another item in the hand stops
/// it, and at its end what can be eaten or drunk is (`completeUsingItem`).
pub fn plugin_use_tick(t: &mut Tick<'_, '_>) {
    let m = t.mob();
    let Some(u) = m.plugin_use.as_mut().filter(|_| m.using_item >= 0) else {
        // One of the mob's goals ended it.
        m.plugin_use = None;
        return;
    };
    let hand = slot_of(u.hand);
    let stack = m.equipment.get(hand);
    if stack.is_empty() || stack.item != u.item {
        super::projectile::stop_using_item(t);
        return;
    }
    // `onUseTick` sees the remaining ticks before this tick's decrement.
    let before = u.duration.saturating_sub(u.ticks);
    u.ticks = u.ticks.saturating_add(1);
    let on_release = crate::item::item_id(stack).name() == names::item::CROSSBOW;
    if before == 1 && u.duration < 72000 && !on_release {
        finish_using_item(t, hand, None);
        if t.exists() {
            super::projectile::stop_using_item(t);
        }
        return;
    }
    let stack = stack.clone();
    if let Some(c) = consumable::consumable(t.level.game_data(), &stack)
        && c.should_emit(before)
    {
        emit_particles_and_sounds(t, &c, &c.sound, 5);
    }
}

/// `Consumable.onConsume` without using up the stack: particles and sound, the listeners
/// (`FoodProperties` only sounds for a mob), the `on_consume_effects` in order, then `eat` or
/// `drink` where the mob is now.
fn on_consume(t: &mut Tick<'_, '_>, stack: &ItemStack, c: &Consumable, sound: &str) {
    emit_particles_and_sounds(t, c, sound, 16);
    if consumable::food(stack).is_some() && !c.sound.is_empty() {
        let r = &mut t.mob().random;
        let pitch = 1.0 + 0.4 * (r.next_float() - r.next_float());
        super::kinds::play_sound(t, &c.sound, 1.0, pitch);
    }
    let (data, id, kind) = (t.level.game_data(), t.id, t.mob_ref().kind.type_id());
    crate::effect::living::with_host(t.level, t.ents, t.env, t.cx, id, |host| {
        consume::listeners(data, stack, kind, host, Some(id));
    });
    // As CraftBukkit: the item decides the cause of the effects' events.
    let cause = if stack.item == soulshale_data::item::ids::MILK_BUCKET.0 {
        effect_cause::MILK
    } else if stack.item == soulshale_data::item::ids::POTION.0 {
        effect_cause::POTION_DRINK
    } else {
        effect_cause::FOOD
    };
    for effect in &c.effects {
        match effect {
            &ConsumeEffect::Teleport(diameter, particles) => {
                super::teleport::consume_teleport(
                    t.level,
                    t.ents,
                    t.env,
                    t.cx,
                    id,
                    f64::from(diameter),
                    particles,
                );
            }
            ConsumeEffect::PlaySound(sound) => {
                let (at, source) = (t.pos(), MobData::sound_source(t.mob_ref()));
                crate::totem::play_consume_sound(&t.level.seeds, t.env.out, at, sound, source);
            }
            status => {
                // `apply_effects` rolls its probability with the mob's random.
                let roll = if matches!(status, ConsumeEffect::Apply(..)) {
                    t.mob().random.next_float()
                } else {
                    0.0
                };
                crate::effect::living::with_host(t.level, t.ents, t.env, t.cx, id, |host| {
                    consume::apply_status_by(data, status, kind, host, &mut || roll, Some(cause));
                });
            }
        }
    }
    let events = crate::game_events::events();
    let event = if c.drink { events.drink } else { events.eat };
    let at = t.pos();
    crate::output::game_event(t.env.out, event, at, Some(id));
}
