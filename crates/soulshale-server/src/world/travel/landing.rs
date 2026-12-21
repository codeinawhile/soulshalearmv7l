//! Where a traveller lands ([`Landing`]) and the plugins' say on it (`ENTITY_PORTAL_EXIT`).

use soulshale_base::{BlockPos, Vec3};
use soulshale_nbt::Compound;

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
        use soulshale_game::hooks::{Event, EventKind, HookWorld, Place};
        use soulshale_protocol::packets::play::clientbound::relative;
        let cause = match route {
            super::Route::NetherPortal { .. } => teleport_cause::NETHER_PORTAL,
            super::Route::EndPlatform | super::Route::Spawn => teleport_cause::END_PORTAL,
            _ => return Some(false),
        };
        let Some(hooks) = self.level.hooks_for(EventKind::PlayerTeleport) else {
            return Some(false);
        };
        // `PositionMoveRotation.calculateAbsolute`.
        let absolute = |bit: i32, old: f32, new: f32| {
            if landing.relatives & bit != 0 {
                old + new
            } else {
                new
            }
        };
        let to = Place {
            world: (target != self.id).then_some(u32::from(target.0)),
            ..Place::looking(
                landing.pos,
                absolute(relative::Y_ROT, leaver.y_rot, landing.y_rot),
                absolute(relative::X_ROT, leaver.x_rot, landing.x_rot),
            )
        };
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
        if ev.cancelled {
            return None;
        }
        let to_world = ev
            .to
            .world
            .map_or(self.id, |w| WorldId(u16::try_from(w).unwrap_or(u16::MAX)));
        if ev.to != to
            && to_world == target
            && super::placement::valid_destination(ev.to.vec())
            && ev.to.yaw.is_finite()
            && ev.to.pitch.is_finite()
        {
            landing.pos = ev.to.vec();
            landing.y_rot = ev.to.yaw;
            landing.x_rot = ev.to.pitch;
            landing.relatives = 0;
            return Some(true);
        }
        Some(false)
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
