//! `LivingEntity.die` of a mob with a player's kill credit: the killer's `awardKillScore`
//! (kill counts, `MOB_KILLS`, `PLAYER_KILLED_ENTITY`) and `killedEntity` (`ENTITY_KILLED`) run
//! inside the death, before its drops enter the world, as in Vanilla: the statistic events
//! and the advancement events of the kill fire before the drops' spawn events.

use std::sync::Arc;

use soulshale_game::hooks::StatEventsExt as _;
use soulshale_game::level::Level;
use soulshale_game::survival::Effect;
use soulshale_world::entity::EntityId;

use crate::global::Global;

/// Takes the deaths of mobs (not players: their death message and kill go out with the
/// delivery) out of `effects` and awards them at once: the kill counts and `MOB_KILLS`, the
/// statistic events, the killer's advancement triggers with their events and rewards, then
/// `ENTITY_KILLED` and its event. Each death is awarded once: it leaves `effects`.
pub(super) fn award_now(
    level: &mut Level,
    global: &Global,
    frame: &Arc<crate::frame::Frame>,
    dimension: &str,
    effects: &mut Vec<Effect>,
) {
    let mob_died = |e: &Effect| {
        matches!(e, Effect::Died { victim, removed_victim, .. }
            if removed_victim.is_some() || level.entities.player(*victim).is_none())
    };
    if !effects.iter().any(mob_died) {
        return;
    }
    let deaths: Vec<Effect> = effects.extract_if(.., |e| mob_died(e)).collect();
    let hooks = crate::plugins::hooks(global, dimension);
    for death in deaths {
        let Effect::Died {
            victim,
            removed_victim,
            killer,
            killer_kind,
            message,
        } = death
        else {
            continue;
        };
        let killed = crate::scoreboard::died(
            &global.parts(),
            &|m| log::info!("System chat: {}", global.edge.english(m)),
            &mut level.entities,
            victim,
            removed_victim,
            (killer, killer_kind),
            message.as_ref(),
        );
        let Some(killed) = killed else {
            continue;
        };
        let player = killed.0;
        fire_stats(level, &hooks, player);
        if let Some(world) = global.world.dimensions.world(dimension) {
            let mut env = crate::commands::Env {
                frame: &**frame,
                level,
                global: &global.parts(),
                world,
                others: Vec::new(),
            };
            crate::progress::settle_player(global, &mut env, dimension, player);
        }
        crate::scoreboard::award_killed(&mut level.entities, killed);
        fire_stats(level, &hooks, player);
    }
}

/// Bukkit's `PlayerStatisticIncrementEvent` of the player's statistic increases so far, at
/// once (Paper fires it inside `awardStat`).
fn fire_stats(level: &mut Level, hooks: &crate::plugins::Hooks<'_>, id: EntityId) {
    let Some(uuid) = level.entities.store.get(id).map(|e| e.uuid()) else {
        return;
    };
    let listened = soulshale_game::hooks::listened(hooks);
    let Some(mut events) = level
        .entities
        .player_mut(id)
        .and_then(|p| p.stats.prepare_new(listened))
    else {
        return;
    };
    events.fire(hooks, soulshale_game::hooks::HookWorld::of(level), uuid);
    if let Some(p) = level.entities.player_mut(id) {
        p.stats.apply_new(events);
    }
}
