//! Where a traveller lands ([`Landing`]) and the plugins' say on it (`ENTITY_PORTAL_EXIT`).

use soulshale_base::{BlockPos, Vec3};
use soulshale_nbt::Compound;

use super::OVERWORLD;
use super::placement::containing;
use crate::global::Global;
use crate::world::{ServerWorld, WorldId};

/// Where a player lands and what the teleport keeps (`TeleportTransition`).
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
    /// Paper's `PlayerTeleportEvent` (`NETHER_PORTAL`, `END_PORTAL`) of a player arriving
    /// through a portal once its exit is found or built (`ServerPlayer.teleport`): `false` when
    /// a plugin cancelled it (the player stays where it was). A plugin may move the landing
    /// within this world: the player then keeps neither its motion nor a relative rotation
    /// (`withChangedLocation`, `withVelocity(ZERO)`, no relatives). Without listeners one branch.
    pub(super) fn portal_teleport(
        &self,
        traveller: &mut super::Traveller,
        landing: &mut Landing,
    ) -> bool {
        use soulshale_abi::events::teleport_cause;
        use soulshale_game::hooks::{Event, EventKind, HookWorld, Place};
        use soulshale_protocol::packets::play::clientbound::relative;
        let cause = match traveller.route {
            super::Route::NetherPortal { .. } => teleport_cause::NETHER_PORTAL,
            super::Route::EndPlatform | super::Route::Spawn => teleport_cause::END_PORTAL,
            _ => return true,
        };
        let Some(hooks) = self.level.hooks_for(EventKind::PlayerTeleport) else {
            return true;
        };
        // `PositionMoveRotation.calculateAbsolute`.
        let absolute = |bit: i32, old: f32, new: f32| {
            if landing.relatives & bit != 0 {
                old + new
            } else {
                new
            }
        };
        let to = Place::looking(
            landing.pos,
            absolute(relative::Y_ROT, traveller.y_rot, landing.y_rot),
            absolute(relative::X_ROT, traveller.x_rot, landing.x_rot),
        );
        let mut ev = Event {
            entity: traveller.uuid,
            entity_type: soulshale_data::names::entity_type::PLAYER.to_owned(),
            cause,
            from: Place {
                world: Some(u32::from(traveller.from.0)),
                ..Place::looking(traveller.pos, traveller.y_rot, traveller.x_rot)
            },
            to,
            ..Event::new(EventKind::PlayerTeleport)
        };
        // The player is in no world until it lands: plugins read its inventory from here and
        // the rest from what its world published last.
        let world =
            HookWorld::of(&self.level).with_player(traveller.uuid, &traveller.data.inventory);
        hooks.event(world, &mut ev);
        if ev.cancelled {
            return false;
        }
        let here = ev.to.world.is_none_or(|w| w == u32::from(self.id.0));
        if ev.to != to
            && here
            && super::placement::valid_destination(ev.to.vec())
            && ev.to.yaw.is_finite()
            && ev.to.pitch.is_finite()
        {
            landing.pos = ev.to.vec();
            landing.y_rot = ev.to.yaw;
            landing.x_rot = ev.to.pitch;
            landing.relatives = 0;
            traveller.velocity = Vec3::new(0.0, 0.0, 0.0);
        }
        true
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
