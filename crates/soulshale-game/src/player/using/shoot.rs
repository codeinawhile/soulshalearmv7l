//! Shooting: a drawn bow (`BowItem.releaseUsing`), a loaded crossbow
//! (`CrossbowItem.performShooting`), and what else a player's release of an item does.

use soulshale_base::Vec3;
use soulshale_base::random::RandomSource;
use soulshale_config::GameMode;
use soulshale_data::names;
use soulshale_gamedata::GameData;
use soulshale_protocol::packets::play::clientbound::SoundSource;
use soulshale_protocol::packets::play::serverbound::Hand;
use soulshale_world::entity::{EntityId, NetworkIds};

use super::site::{UseSite, shoot_made, used_stack};
use super::{
    UsingItem, bow_power, crossbow_use_tick, find_arrow, hand_index, hand_slot, held,
    player_game_event, random, spyglass_stop, stop, stop_quietly, use_vibrations,
};
use crate::crossbow::Volley;
use crate::hook_events::Shot;
use crate::item::{self, ItemStack};
use crate::output::play_sound;
use crate::state::Entities;
use crate::state::context::Env;

/// `CrossbowItem.performShooting` of a player (`use` with a loaded crossbow): critical arrows
/// along the view, durability with Unbreaking.
pub(super) fn crossbow_shoot(
    site: &mut impl UseSite,
    network_ids: &NetworkIds,
    player: EntityId,
    hand: Hand,
    mut weapon: ItemStack,
) {
    let projectiles = crate::crossbow::charged(&weapon);
    crate::crossbow::set_charged(&mut weapon, &[]);
    let started = site.part(|ents, env| {
        let i = hand_index(ents, player, hand);
        if let Some(p) = ents.player_mut(player) {
            p.inventory.start_use();
            p.inventory.set(i, weapon.clone());
        }
        if projectiles.is_empty() {
            return None;
        }
        let e = ents.store.get(player)?;
        let (pos, rot) = (e.pos(), e.rot());
        let shooter = crate::crossbow::Shooter {
            id: player,
            pos,
            eye_y: pos.y + crate::player::player_eye_height(ents, player),
            x_rot: rot.x_rot,
            y_rot: rot.y_rot,
            player: true,
            source: SoundSource::Players,
        };
        // The player's own random (`getRandom`).
        let volley = random(ents, player, |r| {
            Volley::new(env.data, &weapon, projectiles.len(), r)
        })?;
        Some((i, shooter, volley))
    });
    let Some((i, shooter, mut volley)) = started else {
        return;
    };
    let power = crate::crossbow::shooting_power(&projectiles);
    for (n, projectile) in projectiles.iter().enumerate() {
        if projectile.is_empty() {
            continue;
        }
        let made = site.part(|ents, env| {
            let mut own = ents.player(player)?.survival.random.clone();
            let id = volley.make(
                n,
                env.seeds,
                env.data,
                ents,
                network_ids,
                &mut own,
                shooter,
                &weapon,
                projectile,
                (power, 1.0),
                None,
            );
            random(ents, player, |r| *r = own);
            Some(id)
        });
        let Some(id) = made else {
            return;
        };
        let shot = shoot_made(site, id, player, (&weapon, power), projectile);
        site.part(|ents, env| {
            let Some(mut own) = ents.player(player).map(|p| p.survival.random.clone()) else {
                return;
            };
            crate::crossbow::after_shot(
                n, env.seeds, env.data, ents, env.out, &mut own, shooter, &weapon, projectile, shot,
            );
            random(ents, player, |r| *r = own);
        });
        if matches!(shot, Shot::Removed | Shot::Cancelled) {
            break;
        }
        // The volley ends when its crossbow broke, or is no longer there.
        let there = site.part(|ents, _| {
            ents.player(player)
                .is_some_and(|p| p.inventory.get(i).item == weapon.item)
        });
        if !there
            || wear(
                site,
                player,
                hand,
                (i, &weapon),
                crate::crossbow::shot_wear(projectile),
            )
        {
            break;
        }
    }
    site.part(|ents, _| {
        let left = used_stack(ents, player, i, &weapon);
        if let Some(p) = ents.player_mut(player) {
            p.advancements.trigger_item(
                crate::state::advancements::trigger::TriggerKind::SHOT_CROSSBOW,
                &left,
            );
            p.stats.award(
                crate::stats::Stat::of(crate::stats::StatType::Used, weapon.item),
                1,
            );
        }
    });
}

/// `hurtAndBreak(amount, player, slot)` of the stack `used` from inventory slot `i`: the
/// `item_damage` effects (Unbreaking) from the level random, with the plugins' item events of
/// the player read in `ents` (`hooks` and their world); whether it broke (the caller sends the
/// break entity event).
fn hurt_held(
    data: Option<&GameData>,
    ents: &mut Entities,
    random: &mut soulshale_base::random::LegacyRandom,
    (hooks, world): (&dyn crate::hooks::GameHooks, crate::hooks::HookWorld<'_>),
    player: EntityId,
    (i, used): (usize, &ItemStack),
    amount: i32,
) -> bool {
    // A stack a plugin put into the slot since does not wear: the used one lies in no slot.
    let replaced = ents
        .player(player)
        .is_none_or(|p| p.inventory.is_another(i));
    let mut stack = used_stack(ents, player, i, used);
    let owner = crate::gameplay_events::ItemOwner::of(ents, hooks, world, player);
    let points = crate::durability::change_by(data, &stack, amount, false, random, owner);
    if points == 0 {
        return false;
    }
    let Some(p) = ents.player_mut(player) else {
        return false;
    };
    let s = match p.inventory.get_mut(i) {
        Some(s) if !replaced => s,
        _ => &mut stack,
    };
    let d = item::damage(s).saturating_add(points);
    let before = crate::gameplay_events::before_break(hooks, s);
    let broke = crate::advancements::view::apply_damage(
        Some(&mut p.advancements),
        Some(&mut p.stats),
        s,
        d,
    );
    crate::gameplay_events::broke_in(ents, hooks, world, player, before, broke);
    broke
}

/// [`hurt_held`] of the weapon `used` from slot `i`, in `hand`, for a shot; whether it broke.
fn wear(
    site: &mut impl UseSite,
    player: EntityId,
    hand: Hand,
    weapon: (usize, &ItemStack),
    amount: i32,
) -> bool {
    site.part(|ents, env| {
        let creative = ents
            .player(player)
            .is_none_or(|p| p.game_mode == GameMode::Creative);
        let hooks = (env.hooks, env.hook_world);
        let broke =
            !creative && hurt_held(env.data, ents, env.random, hooks, player, weapon, amount);
        if broke {
            // `onEquippedItemBroken` of the weapon's hand.
            crate::durability::broken_in_env(ents, env, player, hand_slot(hand));
        }
        broke
    })
}

/// `ProjectileWeaponItem.draw` and `createProjectile` of a bow: takes the ammunition and makes the
/// arrow with its own stack. `None` without ammunition.
fn draw_bow(
    ents: &mut Entities,
    env: &mut Env<'_>,
    network_ids: &NetworkIds,
    player: EntityId,
    stack: &ItemStack,
    power: f32,
) -> Option<(EntityId, ItemStack)> {
    let creative = ents
        .player(player)
        .is_some_and(|p| p.game_mode == GameMode::Creative);
    let arrow_slot = find_arrow(env.data, ents, player);
    if arrow_slot.is_none() && !creative {
        return None;
    }
    // Creative players without arrows shoot a plain one.
    let ammo = arrow_slot
        .and_then(|i| ents.player(player).map(|p| p.inventory.get(i).clone()))
        .unwrap_or_else(|| {
            ItemStack::new(
                soulshale_data::registry::ITEM
                    .id(names::item::ARROW)
                    .unwrap_or(0),
                1,
            )
        });
    // `ProjectileWeaponItem.useAmmo`: the `ammo_use` effects (Infinity on plain arrows) of
    // the bow; creative players use none.
    let ammo_count = if creative {
        0
    } else {
        env.data.map_or(1, |d| {
            d.enchants.ammo_use(env.data, stack, &ammo, env.random, 1)
        })
    };
    if ammo_count > ammo.count {
        return None;
    }
    let e = ents.store.get(player)?;
    let rot = e.rot();
    let p = e.pos();
    // `new Arrow(level, shooter, ..)`: `getEyeY() - 0.1F`.
    let eye = Vec3::new(
        p.x,
        p.y + crate::player::player_eye_height(ents, player) - f64::from(0.1_f32),
        p.z,
    );
    // `shootFromRotation`: float angles through the sine table.
    let rad = std::f32::consts::PI / 180.0;
    let sin = |a: f32| soulshale_base::math::sin(f64::from(a));
    let cos = |a: f32| soulshale_base::math::cos(f64::from(a));
    let dir = Vec3::new(
        f64::from(-sin(rot.y_rot * rad) * cos(rot.x_rot * rad)),
        f64::from(-sin(rot.x_rot * rad)),
        f64::from(cos(rot.y_rot * rad) * cos(rot.x_rot * rad)),
    );
    // `shootFromRotation`: the shooter's known movement, without its fall on the ground.
    let on_ground = e
        .flags()
        .contains(soulshale_world::entity::EntityFlags::ON_GROUND);
    let known = crate::spear::known_movement(ents, player);
    let movement = Vec3::new(known.x, if on_ground { 0.0 } else { known.y }, known.z);
    // Arrows that cost nothing can only be picked up in creative mode.
    let free = ammo_count == 0;
    let pickup = if free { 2 } else { 1 };
    // `useAmmo`: the projectile's own stack, marked when it costs nothing.
    let mut drawn = ammo.with_count(ammo_count.max(1));
    if free {
        crate::crossbow::set_intangible(&mut drawn);
    }
    // `useAmmo` takes the ammunition before the shot: handlers of its events see what is left.
    if !free
        && let Some(i) = arrow_slot
        && let Some(p) = ents.player_mut(player)
        && let Some(s) = p.inventory.get_mut(i)
    {
        s.shrink(ammo_count);
    }
    let id = crate::mob::projectile::make_arrow(
        env.seeds,
        ents,
        network_ids,
        eye,
        dir,
        (power * 3.0, 1.0, movement),
        Some(player),
        Some(stack),
        &drawn,
        power >= 1.0,
        pickup,
        None,
    );
    Some((id, drawn))
}

/// `BowItem.releaseUsing` of `stack` from slot `i`.
fn shoot_bow(
    site: &mut impl UseSite,
    network_ids: &NetworkIds,
    player: EntityId,
    u: UsingItem,
    i: usize,
    stack: &ItemStack,
) {
    if stack.item != u.item || item::item_id(stack).name() != names::item::BOW {
        return;
    }
    let power = bow_power(u.ticks);
    if power < 0.1 {
        return;
    }
    let made = site.part(|ents, env| draw_bow(ents, env, network_ids, player, stack, power));
    let Some((arrow, ammo)) = made else {
        return;
    };
    let shot = shoot_made(site, arrow, player, (stack, power), &ammo);
    if shot == Shot::Flies(arrow) {
        site.part(|ents, env| {
            crate::mob::projectile::arrow_added(env.data, ents, arrow, &ammo, Some(stack));
        });
    }
    // `ProjectileWeaponItem.shoot`: the bow's `hurtAndBreak(1, player, hand)` comes before
    // the sound. Cancelled (Bukkit's `EntityShootBowEvent`), as on Paper: the ammunition is
    // used up and the shot heard and counted, only the bow does not wear.
    if !matches!(shot, Shot::Removed | Shot::Cancelled) {
        wear(site, player, u.hand, (i, stack), 1);
    }
    site.part(|ents, env| {
        let pos = ents.store.get(player).map_or(Vec3::ZERO, |e| e.pos());
        let pitch = 1.0 / (env.random.next_float() * 0.4 + 1.2) + power * 0.5;
        let seed = crate::output::sound_seed(env.seeds);
        play_sound(
            env.out,
            None,
            pos,
            names::sound_event::ENTITY_ARROW_SHOOT,
            SoundSource::Players,
            1.0,
            pitch,
            seed,
        );
        if let Some(p) = ents.player_mut(player) {
            p.stats.award(
                crate::stats::Stat::of(crate::stats::StatType::Used, stack.item),
                1,
            );
        }
    });
}
/// `releaseUsingItem` (`player_action` `RELEASE_USE_ITEM`): a drawn bow shoots.
pub fn release(site: &mut impl UseSite, network_ids: &NetworkIds, player: EntityId) {
    let using = |ents: &Entities| ents.player(player).and_then(|p| p.survival.using_item);
    let Some(u) = site.part(|ents, _| using(ents)) else {
        return;
    };
    if u.emptied {
        // `releaseUsingItem` of an empty stack only stops.
        site.part(|ents, _| stop_quietly(ents, player));
        return;
    }
    // Paper's `PlayerStopUsingItemEvent`. The release uses what its handlers left in the slots.
    let event = site.part(|ents, _| {
        let stack = held(ents, player, u.hand);
        crate::gameplay_actions::event_of(
            ents,
            crate::gameplay_actions::action::STOP_USING_ITEM,
            player,
            |a, _| a.item(&stack).value(i64::from(u.ticks)),
        )
    });
    if let Some(mut event) = event {
        site.fire(&mut event);
        // A handler that ended the use leaves nothing to release (`useItem` is empty).
        if site.part(|ents, _| using(ents)).is_none() {
            return;
        }
    }
    let (i, stack) = site.part(|ents, _| {
        if let Some(p) = ents.player_mut(player) {
            p.inventory.start_use();
        }
        (hand_index(ents, player, u.hand), held(ents, player, u.hand))
    });
    if stack.item == u.item && item::item_id(&stack).name() == names::item::SPYGLASS {
        site.part(|ents, env| {
            let pos = ents.store.get(player).map_or(Vec3::ZERO, |e| e.pos());
            // `releaseUsing` (the sound), then `stopUsingItem`.
            spyglass_stop(env, player, pos);
            stop(ents, env, player, &stack);
        });
        return;
    }
    if stack.item == u.item && crate::crossbow::is_crossbow(&stack) {
        site.part(|ents, env| {
            // `useOnRelease`: one more `updatingUsingItem` (a crossbow loads when released just
            // in time); `releaseUsing` itself changes nothing.
            crossbow_use_tick(ents, env, player, u.hand, u.ticks);
            let stack = held(ents, player, u.hand);
            stop(ents, env, player, &stack);
        });
        return;
    }
    let was_using = site.part(|ents, _| stop_quietly(ents, player));
    let mut stack = stack;
    if stack.item == u.item && crate::trident::is_trident(&stack) {
        super::throw::release(site, network_ids, player, i, u.ticks);
        stack = site.part(|ents, _| held(ents, player, u.hand));
    } else {
        shoot_bow(site, network_ids, player, u, i, &stack);
    }
    // `stopUsingItem` after `releaseUsing`.
    if was_using && !stack.is_empty() && use_vibrations(&stack) {
        let event = crate::game_events::events().item_interact_finish;
        site.part(|ents, env| player_game_event(ents, env, player, event));
    }
}
