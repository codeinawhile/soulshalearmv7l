//! Where a player uses up an item or shoots.
//!
//! Handlers of the events of a use may run commands, attack or break blocks, which need the whole
//! level. The use holds none of it then: it runs in parts ([`UseSite::part`]), keeps between them
//! only the slot of the item, and looks at the slot again after each event ([`used_stack`]).

use soulshale_world::entity::EntityId;

use crate::hook_events::Shot;
use crate::hooks::{Event, EventKind, GameHooks};
use crate::item::ItemStack;
use crate::state::Entities;
use crate::state::context::Env;

/// The world of a use, lent to one part of it after the other.
pub trait UseSite {
    /// Runs a part of the use without events.
    fn part<R>(&mut self, f: impl FnOnce(&mut Entities, &mut Env<'_>) -> R) -> R;
    /// Fires an event of the use; its handlers may change all that the site can let go of.
    fn fire(&mut self, event: &mut Event);
}

/// A site in the middle of a step, which can lend the handlers only the entities.
#[derive(Debug)]
pub struct Lent<'a, 'e> {
    /// The entities.
    pub ents: &'a mut Entities,
    /// The rest.
    pub env: &'a mut Env<'e>,
}

impl UseSite for Lent<'_, '_> {
    fn part<R>(&mut self, f: impl FnOnce(&mut Entities, &mut Env<'_>) -> R) -> R {
        f(self.ents, self.env)
    }

    fn fire(&mut self, event: &mut Event) {
        let level = self.env.hook_world.level;
        // The hooks of the entities, which fire about them outside of a use too.
        match self.ents.hooks_for(event.kind) {
            Some(hooks) => hooks.event_entities(level, self.ents, event),
            None => self.env.hooks.event_entities(level, self.ents, event),
        }
    }
}

/// Shows the client its inventory again: a plugin stopped the use it saw.
pub(super) fn resend_inventory(ents: &mut Entities, player: EntityId) {
    if let Some(p) = ents.player_mut(player) {
        let sink = std::sync::Arc::clone(&p.connection.sink);
        p.inventory.broadcast_full_state(sink.as_ref());
    }
}

/// Whether `hooks` listen to an event of a use whose handlers get the whole level.
pub fn wants_level(hooks: &dyn GameHooks) -> bool {
    use crate::gameplay_actions::{action, kind_of};
    [
        EventKind::PlayerItemConsume,
        EventKind::PlayerStatistic,
        EventKind::PlayerFoodLevelChange,
        EventKind::EntityShootBow,
        EventKind::EntitySpawn,
        EventKind::ProjectileLaunch,
        kind_of(action::STOP_USING_ITEM),
    ]
    .into_iter()
    .any(|kind| hooks.wants(kind))
}

/// The used stack as it is now: `before` where a plugin put another stack into its slot `i` (it
/// lies in no slot then), else what the slot holds, also with what a plugin changed of it. Empty once it was used up otherwise (`/clear`,
/// a death): nothing is left to use.
pub(super) fn used_stack(
    ents: &Entities,
    player: EntityId,
    i: usize,
    before: &ItemStack,
) -> ItemStack {
    let Some(p) = ents.player(player) else {
        return ItemStack::EMPTY;
    };
    if p.inventory.is_used_up(i) {
        ItemStack::EMPTY
    } else if p.inventory.is_another(i) {
        before.clone()
    } else {
        p.inventory.get(i).clone()
    }
}

/// Fires `event` about the entity `id`, which is made but not added: plugins' queries and
/// commands do not find it.
fn fire_unadded(site: &mut impl UseSite, id: EntityId, event: &mut Event) {
    site.part(|ents, _| ents.unadded.push(id));
    site.fire(event);
    site.part(|ents, _| ents.unadded.retain(|&other| other != id));
}

/// [`crate::mob::projectile::shoot_made`] of a player.
pub(super) fn shoot_made(
    site: &mut impl UseSite,
    id: EntityId,
    owner: EntityId,
    (weapon, force): (&ItemStack, f32),
    ammo: &ItemStack,
) -> Shot {
    let shot = site.part(|ents, _| {
        ents.hooks_for(EventKind::EntityShootBow)?;
        crate::hook_events::bow_event(ents, owner, weapon, ammo, id, force)
    });
    if let Some(mut event) = shot {
        fire_unadded(site, id, &mut event);
        let shot = site.part(|ents, _| crate::hook_events::bow_shot(ents, &event, id));
        if shot != Shot::Flies(id) {
            return shot;
        }
    }
    if launch_made(site, id, owner) {
        Shot::Flies(id)
    } else {
        Shot::Removed
    }
}

/// `Projectile.spawnProjectile` of the made projectile `id` of `owner`: its spawn and launch
/// events. Whether it flies; else it is gone.
pub(super) fn launch_made(site: &mut impl UseSite, id: EntityId, owner: EntityId) -> bool {
    let spawn = site.part(|ents, env| {
        crate::gameplay_actions::added_to_world(env.hook_world.level, ents, id);
        ents.launch_spawn_event(id, owner)
    });
    if !stays(site, id, spawn) {
        return false;
    }
    let launch = site.part(|ents, env| ents.launched_event(env.hook_world.level, id, owner));
    stays(site, id, launch)
}

/// Fires `event` of the made entity `id`, where a plugin listens; whether it stays.
fn stays(site: &mut impl UseSite, id: EntityId, event: Option<Event>) -> bool {
    let Some(mut event) = event else {
        return true;
    };
    fire_unadded(site, id, &mut event);
    site.part(|ents, _| {
        if event.cancelled {
            ents.despawn_unspawned(id);
        }
        ents.store.contains(id)
    })
}
