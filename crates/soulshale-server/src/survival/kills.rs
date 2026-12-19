//! `LivingEntity.die` and `ServerPlayer.die` with a player's kill credit: the killer's
//! `awardKillScore` (kill counts, `MOB_KILLS` or `PLAYER_KILLS`, `PLAYER_KILLED_ENTITY`) and a
//! mob's `killedEntity` (`ENTITY_KILLED`) run inside the death, as in Vanilla: the statistic
//! events and the advancement events of the kill fire before the drops' spawn events.

use std::sync::Arc;

use soulshale_game::hooks::StatEventsExt as _;
use soulshale_game::level::Level;
use soulshale_game::survival::Effect;
use soulshale_world::entity::EntityId;

use crate::global::Global;

/// Awards the kills among `effects` at once, before their drops enter the world, in
/// `LivingEntity.die`'s order. A mob's death leaves `effects`: the kill counts and `MOB_KILLS`,
/// the statistic events, the killer's advancement triggers with their events and rewards,
/// then `ENTITY_KILLED`. A player killed by a player of this world keeps its death message and
/// death count for the delivery, which then runs without the killer: the victim's
/// `ENTITY_KILLED_BY`, its `ENTITY_KILLED_PLAYER`, the killer's `PLAYER_KILLS` and
/// `PLAYER_KILLED_ENTITY` come here. Each kill is awarded once.
pub(super) fn award_now(
    level: &mut Level,
    global: &Global,
    frame: &Arc<crate::frame::Frame>,
    dimension: &str,
    effects: &mut Vec<Effect>,
) {
    let mut i = 0;
    while i < effects.len() {
        let Effect::Died {
            victim,
            removed_victim,
            killer,
            killer_kind,
            ..
        } = &mut effects[i]
        else {
            i += 1;
            continue;
        };
        if removed_victim.is_none() && level.entities.player(*victim).is_some() {
            let victim = *victim;
            if let Some(k) = killer.take().filter(|&k| k != victim) {
                *killer_kind = None;
                award_player_kill(level, global, frame, dimension, victim, k);
            }
            i += 1;
            continue;
        }
        let death = effects.remove(i);
        award_mob_kill(level, global, frame, dimension, death);
    }
}

/// [`award_now`] of a mob's death.
fn award_mob_kill(
    level: &mut Level,
    global: &Global,
    frame: &Arc<crate::frame::Frame>,
    dimension: &str,
    death: Effect,
) {
    let Effect::Died {
        victim,
        removed_victim,
        killer,
        killer_kind,
        message,
    } = death
    else {
        return;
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
        return;
    };
    let hooks = crate::plugins::hooks(global, dimension);
    let player = killed.0;
    fire_stats(level, &hooks, player);
    settle(level, global, frame, dimension, player);
    crate::scoreboard::award_killed(&mut level.entities, killed);
    fire_stats(level, &hooks, player);
}

/// [`award_now`] of a player killed by the player `killer`.
fn award_player_kill(
    level: &mut Level,
    global: &Global,
    frame: &Arc<crate::frame::Frame>,
    dimension: &str,
    victim: EntityId,
    killer: EntityId,
) {
    // The victim's damage and death triggers (`ENTITY_KILLED_PLAYER`, the killer's
    // `PLAYER_KILLED_ENTITY`) with the entities as they are now.
    let data = level.game_data_arc().cloned();
    soulshale_game::advancements::resolve_combat(
        data.as_deref(),
        &mut level.entities,
        &global.world.level.damage_types,
        victim,
    );
    crate::scoreboard::player_killed(&global.parts(), &mut level.entities, victim, killer);
    let hooks = crate::plugins::hooks(global, dimension);
    for player in [victim, killer] {
        fire_stats(level, &hooks, player);
        settle(level, global, frame, dimension, player);
    }
}

/// The advancement triggers of `player` with their events and rewards, at once.
fn settle(
    level: &mut Level,
    global: &Global,
    frame: &Arc<crate::frame::Frame>,
    dimension: &str,
    player: EntityId,
) {
    let Some(world) = global.world.dimensions.world(dimension) else {
        return;
    };
    let mut env = crate::commands::Env {
        frame: &**frame,
        level,
        global: &global.parts(),
        world,
        others: Vec::new(),
    };
    crate::progress::settle_player(global, &mut env, dimension, player);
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
