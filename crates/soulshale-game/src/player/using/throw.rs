//! Throwing a trident (`TridentItem.releaseUsing`; the riptide is in [`crate::trident`]).

use soulshale_base::Vec3;
use soulshale_config::GameMode;
use soulshale_data::names;
use soulshale_protocol::packets::play::clientbound::SoundSource;
use soulshale_world::entity::{EntityId, NetworkIds};

use super::site::{UseSite, launch_made, resend_inventory};
use crate::item::ItemStack;
use crate::mob::missile::{MissileData, MissileKind};
use crate::state::Entities;
use crate::state::context::Env;
use crate::trident;

/// A trident about to fly, made but not added.
struct Throw {
    id: EntityId,
    /// Its `pickup` before the events of its launch.
    pickup: u8,
    sound: String,
}

/// `TridentItem.releaseUsing` after `held` ticks: throws the trident or launches the riptide.
/// Handlers of the launch still find the trident in its slot `i`, as on Paper; it leaves the slot
/// once it flies.
pub(super) fn release(
    site: &mut impl UseSite,
    network_ids: &NetworkIds,
    player: EntityId,
    i: usize,
    held: i32,
) {
    let throw = site.part(|ents, env| start_release(ents, env, network_ids, player, i, held));
    let Some(throw) = throw else {
        return;
    };
    if launch_made(site, throw.id, player) {
        site.part(|ents, env| thrown(ents, env, player, i, &throw));
    } else {
        // A plugin cancelled the launch: the trident stays.
        site.part(|ents, _| resend_inventory(ents, player));
    }
}

/// [`release`] up to the launch of the thrown trident; `None` when none is thrown.
fn start_release(
    ents: &mut Entities,
    env: &mut Env<'_>,
    network_ids: &NetworkIds,
    player: EntityId,
    i: usize,
    held: i32,
) -> Option<Throw> {
    if held < trident::THROW_THRESHOLD {
        return None;
    }
    let p = ents.player_mut(player)?;
    p.inventory.start_use();
    let stack = p.inventory.get(i).clone();
    let creative = p.game_mode == GameMode::Creative;
    let riptide = trident::riptide_strength(env.seeds, env.data, &stack);
    let riding = ents.vehicle_of(player).is_some();
    if riptide > 0.0 && !(trident::in_water_or_rain(ents, env, player) && !riding) {
        return None;
    }
    if trident::next_damage_breaks(&stack) {
        return None;
    }
    let combat = crate::mob::attack::combat_data(env.data);
    let sound = combat
        .enchants
        .trident_sound(&stack)
        .unwrap_or(names::sound_event::ITEM_TRIDENT_THROW)
        .to_owned();
    if riptide > 0.0 {
        trident::riptide_launch(ents, env, player, i, (&stack, riptide), &sound);
        return None;
    }
    trident::award_use(ents, player);
    let e = ents.store.get(player)?;
    let (uuid, pos) = (e.uuid(), e.pos());
    let world = crate::hooks::HookWorld::split(env.level, ents);
    if !env
        .hooks
        .projectile_launch(world, uuid, names::entity_type::TRIDENT)
    {
        return None;
    }
    let eye = crate::mob::missile::eye_height(ents, player);
    let start = Vec3::new(pos.x, pos.y + eye - f64::from(0.1_f32), pos.z);
    let mut data = MissileData::new(MissileKind::Trident);
    data.ints[3] = crate::mob::fam::undead::trident::loyalty(env.seeds, env.data, &stack);
    data.foil = crate::mob::fam::undead::trident::has_foil(&stack);
    let pickup = pickup_of(&stack, creative);
    data.pickup = pickup;
    *data.item = stack.with_count(1);
    let id = crate::mob::missile::make_from_rotation(
        env.seeds,
        ents,
        network_ids,
        player,
        start,
        (0.0, 2.5, 1.0),
        data,
    )?;
    Some(Throw { id, pickup, sound })
}

/// `AbstractArrow.pickup` of a thrown `stack`: an `intangible_projectile` stack makes it creative
/// only, like a creative player's throw.
fn pickup_of(stack: &ItemStack, creative: bool) -> u8 {
    if creative || crate::crossbow::is_intangible(stack) {
        2
    } else {
        1
    }
}

/// The trident flies: it wears and leaves the slot `i`. Where handlers of its launch took it out
/// of the slot, they have it, and nobody can pick up the one that flies.
fn thrown(ents: &mut Entities, env: &mut Env<'_>, player: EntityId, i: usize, throw: &Throw) {
    let creative = ents
        .player(player)
        .is_some_and(|p| p.game_mode == GameMode::Creative);
    // As on Paper, the one that flies is the one of before the launch and wears itself.
    let mut item = ents.missile(throw.id).map(|d| ItemStack::clone(&d.item));
    if !creative && let Some(item) = &mut item {
        let points = trident::wear_of(ents, env, player, item);
        if let Some(p) = ents.player_mut(player) {
            trident::add_wear(&mut p.advancements, &mut p.stats, item, points);
        }
    }
    let taken = creative || take_thrown(ents, env, player, i);
    if let (Some(d), Some(item)) = (ents.missile_mut(throw.id), item) {
        if !taken {
            d.pickup = 0;
        } else if d.pickup == throw.pickup {
            d.pickup = pickup_of(&item, creative);
        }
        *d.item = item;
        // A loyal one comes back whatever its pickup says.
        if !taken && d.ints[3] > 0 {
            d.ints[3] = 0;
            d.item
                .remove_component(soulshale_protocol::components::ids::ENCHANTMENTS);
        }
    }
    crate::survival::play_entity_sound(
        env.seeds,
        env.out,
        ents,
        None,
        throw.id,
        &throw.sound,
        SoundSource::Players,
        1.0,
        1.0,
    );
}

/// `consumeAndReturn(1, player)` of the thrown trident in the slot `i`; whether it was still there.
fn take_thrown(ents: &mut Entities, env: &mut Env<'_>, player: EntityId, i: usize) -> bool {
    // The trident exists on as the projectile, so no handler that takes it out of the slot now
    // has it as well.
    if let Some(uuid) = ents.store.get(player).map(|e| e.uuid()) {
        env.hooks.item_use(uuid, crate::hooks::ItemUse::Moves);
    }
    let slot = ents
        .player_mut(player)
        .and_then(|p| p.inventory.kept_mut(i))
        .filter(|held| trident::is_trident(held));
    if let Some(held) = slot {
        held.shrink(1);
        true
    } else {
        false
    }
}
