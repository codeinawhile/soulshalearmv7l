//! Steering a vehicle from the client (`handleMoveVehicle`, `handlePaddleBoat`).

use crate::actions::{Game, MinecartActions, PlayerActions};

use soulshale_base::Vec3;
use soulshale_base::math::wrap_degrees_f;
use soulshale_protocol::packets::play::clientbound::MoveVehicleBack;
use soulshale_world::entity::{EntityFlags, EntityId};

use super::controls;
use crate::hooks::codes::move_flag;
use crate::hooks::{Event, EventKind, GameHooks, LentLevel, Place};
use crate::mob::{MobContext, physics};

use crate::state::Entities;
use crate::state::Level;
use crate::state::context::Env;

/// `ClientboundMoveVehiclePacket.fromEntity` of a refused move: the vehicle's old position with
/// the rotation it has now.
fn send_back(ents: &Entities, player: EntityId, vehicle: EntityId, old: Vec3) {
    let (Some(v), Some(p)) = (ents.store.get(vehicle), ents.player(player)) else {
        return;
    };
    let rot = v.rot();
    p.connection.sink.send(&MoveVehicleBack {
        position: soulshale_protocol::types::Vec3 {
            x: old.x,
            y: old.y,
            z: old.z,
        },
        y_rot: rot.y_rot,
        x_rot: rot.x_rot,
    });
}

/// `absSnapTo(old, targetYRot, targetXRot)`: the move is refused, the turn is not.
fn refuse(
    ents: &mut Entities,
    player: EntityId,
    vehicle: EntityId,
    old: Vec3,
    (y_rot, x_rot): (f32, f32),
) {
    if let Some(mut e) = ents.store.get_mut(vehicle) {
        let y_head_rot = e.as_ref().rot().y_head_rot;
        e.set_rot(soulshale_world::entity::Rotation {
            y_rot,
            x_rot,
            y_head_rot,
        });
    }
    send_back(ents, player, vehicle, old);
}

/// A step of a steered vehicle that passed Vanilla's checks and still has to ask the plugins
/// (`VEHICLE_STEER`), whose handlers get the whole level.
#[derive(Debug)]
pub struct SteeredStep {
    player: EntityId,
    vehicle: EntityId,
    /// Where the vehicle is.
    old: Vec3,
    to: Place,
    on_ground: bool,
    /// The way down or up the client reports, and what the blocks leave of it.
    way: (f64, f64),
    event: Event,
}

impl SteeredStep {
    /// The step of `player`'s `vehicle` from `old` to `to`; `None` when it changes nothing.
    #[allow(
        clippy::float_cmp,
        reason = "any change of the client's exact angles is a turn"
    )]
    fn new(
        ents: &Entities,
        (player, vehicle): (EntityId, EntityId),
        old: Vec3,
        to: Place,
        on_ground: bool,
        way: (f64, f64),
    ) -> Option<SteeredStep> {
        let (p, v) = (ents.store.get(player)?, ents.store.get(vehicle)?);
        let rot = v.rot();
        // A mob takes its rider's yaw as it is, which counts on past 180 degrees.
        if to.vec() == old && to.yaw == wrap_degrees_f(rot.y_rot) && to.pitch == rot.x_rot {
            return None;
        }
        let (teleport, place) = ents.player(player)?.connection.movement.last_placed();
        let event = Event {
            entity: v.uuid(),
            entity_type: v.kind().name().to_owned(),
            player: p.uuid(),
            from: Place::looking(old, rot.y_rot, rot.x_rot),
            to,
            value: i64::from(teleport),
            place,
            flags: if on_ground { move_flag::ON_GROUND } else { 0 },
            ..Event::new(EventKind::VehicleSteer)
        };
        Some(SteeredStep {
            player,
            vehicle,
            old,
            to,
            on_ground,
            way,
            event,
        })
    }

    /// Who steers.
    pub fn player(&self) -> EntityId {
        self.player
    }

    /// Asks the plugins. What they do to the vehicle or its rider counts at once.
    pub fn ask(&mut self, level: &mut Level, hooks: &dyn GameHooks) {
        hooks.event_level(&mut LentLevel::released(level), &mut self.event);
    }

    /// Takes the step, unless a handler cancelled it. It is void when a handler moved or removed
    /// the vehicle or its rider: the client heard of that already.
    pub fn finish(self, level: &Level, ents: &mut Entities) {
        let there = (ents.store.get(self.vehicle)).is_some_and(|v| v.pos() == self.old);
        if !there || ents.vehicle_of(self.player) != Some(self.vehicle) {
            return;
        }
        let riders = (self.player, self.vehicle);
        if self.event.cancelled {
            let rot = (self.to.yaw, self.to.pitch);
            refuse(ents, self.player, self.vehicle, self.old, rot);
        } else {
            take(level, ents, riders, &self.to, self.on_ground, self.way);
        }
    }
}

/// The vehicle the player steers stays where it is; its client gets that position back
/// (`movement.unsent-chunk-check`).
pub fn hold_vehicle(ents: &Entities, player: EntityId) {
    if let Some(vehicle) = ents.vehicle_of(player)
        && ents.vehicle_of(vehicle).is_none()
        && controls(ents, player, vehicle)
        && let Some(at) = ents.store.get(vehicle).map(|v| v.pos())
    {
        send_back(ents, player, vehicle, at);
    }
}

/// `handleMoveVehicle`: the vehicle the player steers moves to where its client put it, unless
/// that is too far or into blocks; then the client gets the server's position back. The
/// target comes clamped ([`crate::player::movement::Movement::vehicle_target`]), which also
/// notes whether floating is allowed. `target`: position, yaw, pitch, on ground and whether
/// the "vehicle moved too quickly" check applies (not for `movement.too-fast-exempt`, Vanilla's
/// `isSingleplayerOwner`). A step plugins want to be asked about comes back instead
/// ([`SteeredStep::ask`], [`SteeredStep::finish`]).
pub fn move_vehicle(
    level: &Level,
    ents: &mut Entities,
    env: &mut Env<'_>,
    cx: &mut MobContext,
    player: EntityId,
    target: (Vec3, f32, f32, bool, bool),
) -> Option<SteeredStep> {
    let (target, y_rot, x_rot, on_ground, too_fast_check) = target;
    let vehicle = ents.vehicle_of(player)?;
    if ents.vehicle_of(vehicle).is_some() || !controls(ents, player, vehicle) {
        return None;
    }
    let v = ents.store.get(vehicle)?;
    let old = v.pos();
    let old_box = v.aabb();
    let velocity = v.velocity();
    let x_rot = x_rot.clamp(-90.0, 90.0);
    let delta = target - old;
    let was_on_ground = v.flags().contains(EntityFlags::ON_GROUND);
    let way = ents.player_mut(player).map_or(0.0, |p| {
        p.connection.movement.vehicle_way(vehicle, old, target)
    });
    if way - velocity.length_sqr() > 100.0 && too_fast_check {
        send_back(ents, player, vehicle, old);
        return None;
    }
    let step = if ents.mob(vehicle).is_some() {
        1.0
    } else {
        0.0
    };
    let on_lava = ents.mob(vehicle).is_some_and(|m| m.nav.stands_on_lava);
    let moved = physics::collide_for(
        &level.view(),
        old_box,
        delta,
        step,
        was_on_ground,
        &mut cx.colliders,
        on_lava,
    );
    // `vehicle.move`: Bukkit's `VehicleBlockCollisionEvent` of a boat or minecart run into
    // something sideways.
    let eps = f64::from(1.0e-5_f32);
    if ((moved.x - delta.x).abs() >= eps || (moved.z - delta.z).abs() >= eps)
        && (ents.boat(vehicle).is_some() || ents.minecart(vehicle).is_some())
        && let Some(hooks) = ents.hooks_for(EventKind::VehicleBlockCollision)
    {
        Game::block_collision(&*hooks, level, ents, vehicle, old + moved, delta, moved);
    }
    // `vehicle.move`: a steered mob's step and swim sounds and game events, also when the
    // move is sent back afterwards.
    if ents.mob(vehicle).is_some() {
        if let Some(mut e) = ents.store.get_mut(vehicle) {
            e.set_pos(old + moved);
        }
        let mut t = crate::mob::Tick {
            level,
            ents: &mut *ents,
            env: &mut *env,
            cx: &mut *cx,
            id: vehicle,
        };
        crate::mob::living::steered_move_emission(&mut t, moved);
        if let Some(mut e) = ents.store.get_mut(vehicle) {
            e.set_pos(old);
        }
    }
    if ents.boat(vehicle).is_some() {
        // `verticalCollisionBelow`; a move without a vertical part keeps the ground state.
        let on_ground = if delta.y == 0.0 {
            was_on_ground
        } else {
            delta.y < 0.0 && moved.y != delta.y
        };
        let at = (old + moved, moved, on_ground);
        crate::mob::steps::boat_steps(level, ents, env, vehicle, at);
    }
    let way = (delta.y, moved.y);
    let mut err = target - (old + moved);
    // Vanilla's `yDist > -0.5 || yDist < 0.5` always holds: the height never counts.
    err.y = 0.0;
    let wrong = err.length_sqr() > 0.0625;
    let target_box = old_box.offset(delta.x, delta.y, delta.z);
    let blocks = level.view();
    if (wrong && physics::no_collision(&blocks, &old_box, &mut cx.boxes))
        || physics::collides_with_anything_new(&blocks, &old_box, &target_box)
    {
        refuse(ents, player, vehicle, old, (y_rot, x_rot));
        return None;
    }
    let to = Place::looking(target, y_rot, x_rot);
    let steered = (player, vehicle);
    if ents.hooks_for(EventKind::VehicleSteer).is_some()
        && let Some(step) = SteeredStep::new(ents, steered, old, to, on_ground, way)
    {
        return Some(step);
    }
    take(level, ents, steered, &to, on_ground, way);
    None
}

/// The vehicle takes the checked step of its rider `player`.
fn take(
    level: &Level,
    ents: &mut Entities,
    (player, vehicle): (EntityId, EntityId),
    to: &Place,
    on_ground: bool,
    (delta_y, moved_y): (f64, f64),
) {
    let Some(v) = ents.store.get(vehicle) else {
        return;
    };
    let (target, delta) = (to.vec(), to.vec() - v.pos());
    let target_box = v.aabb().offset(delta.x, delta.y, delta.z);
    let no_gravity = v.flags().contains(EntityFlags::NO_GRAVITY);
    let (rests_on_something, flight_allowed) = ents.player(player).map_or((true, true), |p| {
        let f = &p.connection.movement.floating;
        (f.vehicle_below, f.flight_allowed)
    });
    // `clientVehicleIsFloating`: its `yDist` is the reported move, kept before the move
    // zeroes it, so a falling vehicle never floats (#621).
    let floating = delta_y >= -0.03125
        && !rests_on_something
        && !flight_allowed
        && !Game::is_flying_vehicle(ents, vehicle)
        && !no_gravity
        && Game::no_blocks_around(&level.view(), target_box);
    if let Some(p) = ents.player_mut(player) {
        let f = &mut p.connection.movement.floating;
        f.vehicle = floating;
        // `delta.y != movement.y && delta.y < 0`: the collision only shortens a move. Only a
        // move with a vertical part sets it (`movedVertically` of `Entity.move`).
        if delta_y.abs() > 0.0 {
            f.vehicle_below = delta_y < 0.0 && moved_y > delta_y;
        }
    }
    if let Some(mut e) = ents.store.get_mut(vehicle) {
        e.set_pos(target);
        e.set_rot(soulshale_world::entity::Rotation {
            y_rot: to.yaw,
            x_rot: to.pitch,
            y_head_rot: to.yaw,
        });
        e.set_flags(EntityFlags::ON_GROUND, on_ground);
    }
    if let Some(m) = ents.mob_mut(vehicle) {
        m.y_body_rot = to.yaw;
    }
    // `setOnGroundWithMovement(packet.onGround(), clientDeltaMovement)`.
    let body = ents.store.get(vehicle).map(|e| e.aabb());
    if let (Some(b), Some(body)) = (ents.boat_mut(vehicle), body) {
        let snow = physics::SnowCollision::None;
        b.supporting
            .check(&level.view(), on_ground, &body, target, Some(delta), snow);
    }
    if let Some(p) = ents.player_mut(player) {
        p.connection.movement.chunk_move = true;
    }
    // The riders stay where they are until the vehicle's tick positions them
    // (`handleMoveVehicle` only snaps the vehicle).
}

/// `handlePaddleBoat`.
pub fn paddle_boat(ents: &mut Entities, player: EntityId, left: bool, right: bool) {
    let Some(vehicle) = ents.vehicle_of(player) else {
        return;
    };
    let changed = ents.boat_mut(vehicle).is_some_and(|b| {
        let changed = b.paddles != (left, right);
        b.paddles = (left, right);
        changed
    });
    if changed && let Some(mut e) = ents.store.get_mut(vehicle) {
        e.mark_data_dirty();
    }
}

#[cfg(test)]
mod tests;
