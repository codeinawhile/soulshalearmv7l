//! Where a traveller lands ([`Landing`]) and the plugins' say on it (`ENTITY_PORTAL_EXIT`, the
//! teleport event of portals, `PLAYER_RESPAWN_LOCATION`).

use std::sync::Arc;

use soulshale_base::{BlockPos, Vec3};
use soulshale_game::hooks::{EventKind, Place};
use soulshale_game::survival::Rule;
use soulshale_nbt::Compound;
use soulshale_plugin_host::{Location, RespawnPlace};
use soulshale_world::entity::EntityId;

use super::OVERWORLD;
use super::placement::containing;
use crate::global::Global;
use crate::world::{ServerWorld, WorldId};

/// Where a player lands and what the teleport keeps (`TeleportTransition`).
#[derive(Clone, Copy)]
pub(super) struct Landing {
    pub(super) pos: Vec3,
    pub(super) y_rot: f32,
    pub(super) x_rot: f32,
    /// [`relative`](super::relative) bits of the teleport.
    pub(super) relatives: i32,
    /// `PLAY_PORTAL_SOUND`.
    pub(super) sound: bool,
    /// `placePortalTicket` at this position.
    pub(super) ticket: Option<BlockPos>,
    /// `missingRespawnBlock`: the bed or anchor is gone (the respawn point is cleared).
    pub(super) missing: bool,
}

/// What became of a teleport the plugins were asked about.
pub(super) enum Asked {
    /// Nobody listens: it goes.
    Nobody,
    /// It goes where it was to.
    Goes,
    /// A handler cancelled it.
    Stays,
    /// A handler sent it to another place, or world.
    Sent(WorldId, Landing),
}

impl Landing {
    /// Where a plugin's teleport puts an entity; `relatives`: the motion it keeps.
    pub(super) fn of_plugin(pos: Vec3, (y_rot, x_rot): (f32, f32), relatives: i32) -> Self {
        Landing {
            pos,
            y_rot: soulshale_base::math::wrap_degrees_f(y_rot),
            x_rot: soulshale_base::math::wrap_degrees_f(x_rot),
            relatives: relatives & super::KEEP_MOTION,
            sound: false,
            ticket: None,
            missing: false,
        }
    }
}

impl Landing {
    /// The way to this place, whose chunks it waits for.
    pub(super) fn route(&self) -> super::Route {
        super::Route::Command {
            pos: self.pos,
            y_rot: self.y_rot,
            x_rot: self.x_rot,
            relatives: 0,
        }
    }

    /// `withChangedLocation`, `withVelocity(ZERO)`, no relatives: where a handler of a teleport
    /// event sent an entity.
    pub(super) fn moved(self, to: &Place) -> Self {
        Landing {
            pos: to.vec(),
            y_rot: to.yaw,
            x_rot: to.pitch,
            relatives: 0,
            ticket: self.ticket.map(|_| containing(to.vec())),
            ..self
        }
    }
}

impl ServerWorld {
    /// `ENTITY_PORTAL_EXIT` (Bukkit's `EntityPortalExitEvent`) of the entity saved as `nbt`
    /// coming out of a portal: plugins may move the landing within this world.
    pub(super) fn portal_exit(&self, nbt: &Compound, landing: &mut Landing) {
        let slot = soulshale_game::hooks::EventKind::EntityPortalExit;
        let Some(hooks) = self.level.hooks_for(slot) else {
            return;
        };
        let mut ev = soulshale_game::hooks::Event {
            entity: soulshale_game::mob::uuid_of(nbt).unwrap_or(0),
            to: soulshale_game::hooks::Place::looking(landing.pos, landing.y_rot, landing.x_rot),
            ..soulshale_game::hooks::Event::new(slot)
        };
        hooks.event(soulshale_game::hooks::HookWorld::of(&self.level), &mut ev);
        if ev.to.world.is_none() && ev.to.vec() != landing.pos {
            landing.pos = ev.to.vec();
            landing.ticket = Some(containing(landing.pos));
        }
    }
}

impl ServerWorld {
    /// Paper's `PlayerTeleportEvent` (`NETHER_PORTAL`, `END_PORTAL`) of a player about to go
    /// through a portal once its exit in `target` is found or built (`ServerPlayer.teleport`),
    /// fired in this world, which the player has not left yet: `None` when a plugin cancelled
    /// it (the player stays where it is), else whether a handler moved the landing within
    /// `target`: the player then keeps neither its motion nor a relative rotation
    /// (`withChangedLocation`, `withVelocity(ZERO)`, no relatives). Without listeners one
    /// branch.
    pub(super) fn portal_teleport(
        &self,
        route: &super::Route,
        leaver: &super::step::Leaver,
        target: WorldId,
        landing: &mut Landing,
    ) -> Option<bool> {
        use soulshale_abi::events::teleport_cause;
        let cause = match route {
            super::Route::NetherPortal { .. } => teleport_cause::NETHER_PORTAL,
            super::Route::EndPlatform | super::Route::Spawn => teleport_cause::END_PORTAL,
            _ => return Some(false),
        };
        let Some((to, answer)) = self.ask_teleport(cause, leaver, target, landing) else {
            return Some(false);
        };
        let answer = answer?;
        if answer != to && self.answered_world(&answer) == target && usable(&answer) {
            landing.pos = answer.vec();
            landing.y_rot = answer.yaw;
            landing.x_rot = answer.pitch;
            landing.relatives = 0;
            return Some(true);
        }
        Some(false)
    }

    /// Fires the `PlayerTeleportEvent` with `cause` of a player of this world about to go to
    /// `landing` in `target`: where it goes and what the handlers answer (`None`: cancelled).
    /// Without listeners `None`, one branch.
    pub(super) fn ask_teleport(
        &self,
        cause: u32,
        leaver: &super::step::Leaver,
        target: WorldId,
        landing: &Landing,
    ) -> Option<(Place, Option<Place>)> {
        use soulshale_game::hooks::{Event, EventKind, HookWorld};
        let hooks = self.level.hooks_for(EventKind::PlayerTeleport)?;
        let to = self.destination(target, landing, (leaver.y_rot, leaver.x_rot));
        let mut ev = Event {
            entity: leaver.uuid,
            entity_type: soulshale_data::names::entity_type::PLAYER.to_owned(),
            cause,
            from: Place {
                world: Some(u32::from(leaver.from.0)),
                ..Place::looking(leaver.pos, leaver.y_rot, leaver.x_rot)
            },
            to,
            ..Event::new(EventKind::PlayerTeleport)
        };
        hooks.event(HookWorld::of(&self.level), &mut ev);
        Some((to, (!ev.cancelled).then_some(ev.to)))
    }

    /// `landing` in `target` of an entity of this world turned as `rot`
    /// (`PositionMoveRotation.calculateAbsolute`).
    fn destination(&self, target: WorldId, landing: &Landing, rot: (f32, f32)) -> Place {
        use soulshale_protocol::packets::play::clientbound::relative;
        let absolute = |bit: i32, old: f32, new: f32| {
            if landing.relatives & bit != 0 {
                old + new
            } else {
                new
            }
        };
        Place {
            world: (target != self.id).then_some(u32::from(target.0)),
            ..Place::looking(
                landing.pos,
                absolute(relative::Y_ROT, rot.0, landing.y_rot),
                absolute(relative::X_ROT, rot.1, landing.x_rot),
            )
        }
    }

    /// Fires Bukkit's `EntityTeleportEvent` of the entity `id` (not a player) of this world
    /// about to go to `landing` in `target`.
    pub(super) fn ask_entity(&self, id: EntityId, target: WorldId, landing: &Landing) -> Asked {
        if self.level.hooks_for(EventKind::GameplayAction).is_none() {
            return Asked::Nobody;
        }
        let Some(rot) = self.level.entities.store.get(id).map(|e| e.rot()) else {
            return Asked::Stays;
        };
        let to = self.destination(target, landing, (rot.y_rot, rot.x_rot));
        let answer = soulshale_game::gameplay_actions::teleport_to(&self.level, id, to);
        self.answered(target, landing, &to, answer)
    }

    /// Fires the teleport event of the player `id` like [`Self::ask_entity`].
    pub(super) fn ask_player(
        &self,
        id: EntityId,
        cause: u32,
        target: WorldId,
        landing: &Landing,
    ) -> Asked {
        let Some(leaver) = self.leaver(id) else {
            return Asked::Stays;
        };
        match self.ask_teleport(cause, &leaver, target, landing) {
            None => Asked::Nobody,
            Some((to, answer)) => self.answered(target, landing, &to, Some(answer)),
        }
    }

    /// What the handlers' `answer` to a teleport to `to` (`landing` in `target`) means; a place
    /// that cannot be used counts as none.
    #[allow(clippy::option_option, reason = "not asked, cancelled or answered")]
    fn answered(
        &self,
        target: WorldId,
        landing: &Landing,
        to: &Place,
        answer: Option<Option<Place>>,
    ) -> Asked {
        let Some(answer) = answer else {
            return Asked::Nobody;
        };
        let Some(answer) = answer else {
            return Asked::Stays;
        };
        let world = self.answered_world(&answer);
        let same = world == target
            && (answer.vec(), answer.yaw, answer.pitch) == (to.vec(), to.yaw, to.pitch);
        let loaded = || self.frame.global.world.dimensions.is_loaded(world);
        if same || !usable(&answer) || world != target && !loaded() {
            return Asked::Goes;
        }
        Asked::Sent(world, landing.moved(&answer))
    }

    /// The world a teleport event's destination names; none is this one.
    pub(super) fn answered_world(&self, to: &Place) -> WorldId {
        to.world
            .map_or(self.id, |w| WorldId(u16::try_from(w).unwrap_or(u16::MAX)))
    }
}

/// Whether a player can be where a handler sent it.
pub(super) fn usable(to: &Place) -> bool {
    super::placement::valid_destination(to.vec()) && to.yaw.is_finite() && to.pitch.is_finite()
}

impl super::Route {
    /// Why a player on this route respawns (`respawn_reason`), `None` when it does not
    /// (`findRespawnPositionAndUseSpawnBlock`'s `RespawnReason` on Paper).
    pub(super) fn respawn_reason(&self) -> Option<u32> {
        use soulshale_abi::events::respawn_reason;
        match self {
            super::Route::Spawn | super::Route::Respawn { keep_all: true, .. } => {
                Some(respawn_reason::END_PORTAL)
            }
            super::Route::Respawn {
                by_plugin: true, ..
            } => Some(respawn_reason::PLUGIN),
            super::Route::Respawn { .. } => Some(respawn_reason::DEATH),
            _ => None,
        }
    }
}

/// A place a plugin chose for a respawn: the world, the position, the yaw and pitch.
type ChosenPlace = (WorldId, Vec3, [f32; 2]);

impl ServerWorld {
    /// What the plugins are told of a respawn at `landing` in this world.
    pub(super) fn respawn_place(
        &self,
        route: &super::Route,
        leaver: &super::step::Leaver,
        landing: &Landing,
    ) -> RespawnPlace {
        let (bed, anchor) = leaver
            .respawn
            .as_ref()
            .filter(|r| r.dimension == self.dimension && !landing.missing)
            .map_or((false, false), |r| {
                soulshale_game::survival::respawn_block(&self.level, r)
            });
        RespawnPlace {
            reason: route.respawn_reason().unwrap_or_default(),
            bed,
            anchor,
            missing: landing.missing,
            location: Location {
                world: u32::from(self.id.0),
                pos: [landing.pos.x, landing.pos.y, landing.pos.z],
                yaw: landing.y_rot,
                pitch: landing.x_rot,
            },
        }
    }

    /// `PLAYER_RESPAWN_LOCATION` (Paper's `PlayerRespawnEvent`) of the player `id` of this
    /// world: `None` when it is not here any more, `Some(None)` when it respawns at `place`,
    /// else where a handler sends it. One that a handler kicked respawns before it leaves. An
    /// unusable choice (not finite, outside the limits, a world that is not loaded) counts as
    /// none. What a death does not leave the player goes before the handlers, so it keeps the
    /// items they give it; with Paper plugins nothing goes here, as on Paper: the death emptied
    /// the inventory, what reached it on the death screen stays.
    #[allow(clippy::option_option, reason = "gone, unchanged or moved")]
    pub(super) fn ask_respawn_place(
        &mut self,
        global: &Global,
        id: EntityId,
        route: &super::Route,
        place: &RespawnPlace,
    ) -> Option<Option<ChosenPlace>> {
        let uuid = self.level.entities.store.get(id)?.uuid();
        let player = self.level.entities.player_mut(id)?;
        if matches!(
            route,
            super::Route::Respawn {
                keep_all: false,
                ..
            }
        ) && !crate::plugins::java_plugins(global)
        {
            let keep = self.level.values.rules.bool(Rule::KEEP_INVENTORY);
            player.clear_unkept_inventory(keep);
        }
        let plugins = global.plugin.plugins.clone();
        let frame = Arc::clone(&self.frame);
        let chosen = plugins.respawn_location(
            Some(&mut crate::plugins::PluginWorld(self, &*frame)),
            uuid,
            place,
        );
        let player = self.level.entities.player(id)?;
        let Some(to) = chosen else {
            return Some(None);
        };
        let [x, y, z] = to.pos;
        let pos = Vec3::new(x, y, z);
        let world = crate::commands::exec::plugin_world(&global.parts(), to.world);
        match world {
            Some(world)
                if super::placement::valid_destination(pos)
                    && to.yaw.is_finite()
                    && to.pitch.is_finite() =>
            {
                let yaw = soulshale_base::math::wrap_degrees_f(to.yaw);
                Some(Some((world, pos, [yaw, to.pitch.clamp(-90.0, 90.0)])))
            }
            _ => {
                log::warn!(
                    "A plugin sent the respawn of {} to a place that does not exist ({pos:?} in \
                     world {}): it respawns at its usual place",
                    player.profile.name,
                    to.world
                );
                Some(None)
            }
        }
    }
}

/// `MinecraftServer.findRespawnDimension` and the pitch of the world's respawn data: the
/// dimension of `/setworldspawn` if it is loaded, else the overworld.
pub(super) fn respawn_dimension(global: &Global) -> (WorldId, f32) {
    global.world.level.spawn().map_or((OVERWORLD, 0.0), |s| {
        (
            global
                .world
                .dimensions
                .world(&s.dimension)
                .unwrap_or(OVERWORLD),
            s.pitch,
        )
    })
}
