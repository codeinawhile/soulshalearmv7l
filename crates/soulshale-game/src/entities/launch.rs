//! The events of a projectile that enters the world.

use soulshale_world::entity::EntityId;

use crate::state::Entities;

impl Entities {
    /// A projectile just added by `shooter` (`Projectile.spawnProjectile`): the spawn event
    /// (`crate::hooks::codes::spawn_reason::DEFAULT`), then the launch event
    /// (`crate::hooks::EventKind::ProjectileLaunch`); `level` as in [`Self::spawned`]. Either
    /// cancelled removes the projectile again. Returns whether it stays. Without listeners two
    /// branches.
    pub fn launched(
        &mut self,
        level: Option<&crate::state::Level>,
        id: EntityId,
        shooter: Option<EntityId>,
    ) -> bool {
        let shooter = shooter
            .and_then(|s| self.store.get(s))
            .map_or(0, |e| e.uuid());
        if !self.spawned(
            level,
            id,
            crate::hooks::codes::spawn_reason::DEFAULT,
            shooter,
        ) {
            return false;
        }
        self.launch_event(level, id, shooter)
    }

    /// Whether `id` is a projectile ([`crate::mob::projectile::is_projectile_kind`]).
    pub fn is_projectile(&self, id: EntityId) -> bool {
        self.store
            .loc(id)
            .is_some_and(|l| crate::mob::projectile::is_projectile_kind(l.kind))
    }

    /// The launch event (`crate::hooks::EventKind::ProjectileLaunch`) of the projectile `id`
    /// just added, shot by the entity with UUID `shooter` (0: none); `level` as in
    /// [`Self::spawned`]. Cancelled removes the projectile again. Returns whether it stays.
    pub fn launch_event(
        &mut self,
        level: Option<&crate::state::Level>,
        id: EntityId,
        shooter: u128,
    ) -> bool {
        let Some(hooks) = self.hooks_for(crate::hooks::EventKind::ProjectileLaunch) else {
            return true;
        };
        let Some(mut ev) = self.launch_notification(id, shooter) else {
            return false;
        };
        let mut data = self.take_spawn_data(id);
        self.unadded.push(id);
        let world = crate::hooks::HookWorld::split(level, self);
        hooks.event_spawn(world, &mut ev, &mut data);
        self.unadded.pop();
        self.finish_spawn_event(id, data, !ev.cancelled)
    }

    /// The event of [`Self::launch_event`] for its handlers; `None` when `id` is gone.
    fn launch_notification(&self, id: EntityId, shooter: u128) -> Option<crate::hooks::Event> {
        let e = self.store.get(id)?;
        Some(crate::hooks::Event {
            entity: e.uuid(),
            entity_type: e.kind().name().to_owned(),
            other: shooter,
            to: crate::hooks::Place::at(e.pos()),
            ..crate::hooks::Event::new(crate::hooks::EventKind::ProjectileLaunch)
        })
    }

    /// The first event of [`Self::launched`], for a caller that fires it itself: the spawn of
    /// `id`, where a plugin listens.
    pub(crate) fn launch_spawn_event(
        &mut self,
        id: EntityId,
        shooter: EntityId,
    ) -> Option<crate::hooks::Event> {
        let reason = crate::hooks::codes::spawn_reason::DEFAULT;
        self.record_spawn(id, reason);
        self.hooks_for(crate::hooks::EventKind::EntitySpawn)?;
        let shooter = self.store.get(shooter).map_or(0, |e| e.uuid());
        Some(Self::spawn_notification(
            &self.store.get(id)?,
            reason,
            shooter,
        ))
    }

    /// The second one, once the handlers of the spawn let `id` into the world: its launch.
    pub(crate) fn launched_event(
        &mut self,
        level: Option<&crate::state::Level>,
        id: EntityId,
        shooter: EntityId,
    ) -> Option<crate::hooks::Event> {
        if self.added_fresh(id, crate::hooks::codes::spawn_reason::DEFAULT) {
            self.pair_now(level, id);
        }
        self.hooks_for(crate::hooks::EventKind::ProjectileLaunch)?;
        let shooter = self.store.get(shooter).map_or(0, |e| e.uuid());
        self.launch_notification(id, shooter)
    }
}
