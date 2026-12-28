//! Generated from the ABI's definition of the events by `tests/generated.rs`: do not edit.

#![allow(clippy::doc_markdown, reason = "the documentation is the definition's")]
#![allow(clippy::elidable_lifetime_names, reason = "generated uniformly for records with and without borrowed fields")]

use soulshale_abi as abi;

use crate::event::Event;

///  `VEHICLE_ENTER` and `VEHICLE_EXIT`.
///
/// The record of [`VehicleEnter`](super::super::VehicleEnter), [`VehicleExit`](super::super::VehicleExit), [`VehicleCreate`](super::super::VehicleCreate), [`VehicleUpdate`](super::super::VehicleUpdate).
#[derive(Debug)]
pub struct VehicleEvent<'a> {
    raw: &'a mut abi::events::VehicleEvent,
}

impl<'a> Event<'a> for VehicleEvent<'a> {
    type Raw = abi::events::VehicleEvent;

    fn wrap(raw: &'a mut abi::events::VehicleEvent, _lent: crate::event::Lent) -> Self {
        Self { raw }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> VehicleEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::VehicleEvent {
        self.raw
    }

    ///  The passenger.
    pub fn passenger(&self) -> abi::Uuid {
        self.raw.passenger
    }

    ///  The vehicle.
    pub fn vehicle(&self) -> abi::Uuid {
        self.raw.vehicle
    }
}

///  Since 1.5. `VEHICLE_DAMAGE` and `VEHICLE_DESTROY`.
///
/// The record of [`VehicleDamage`](super::super::VehicleDamage), [`VehicleDestroy`](super::super::VehicleDestroy).
#[derive(Debug)]
pub struct VehicleDamageEvent<'a> {
    raw: &'a mut abi::events::VehicleDamageEvent,
}

impl<'a> Event<'a> for VehicleDamageEvent<'a> {
    type Raw = abi::events::VehicleDamageEvent;

    fn wrap(raw: &'a mut abi::events::VehicleDamageEvent, _lent: crate::event::Lent) -> Self {
        Self { raw }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> VehicleDamageEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::VehicleDamageEvent {
        self.raw
    }

    ///  The vehicle.
    pub fn vehicle(&self) -> abi::Uuid {
        self.raw.vehicle
    }

    ///  The entity responsible (`Uuid::NIL` for none).
    pub fn attacker(&self) -> abi::Uuid {
        self.raw.attacker
    }

    ///  The damage type, e.g. `minecraft:player_attack`.
    pub fn damage_type(&self) -> abi::Key {
        self.raw.damage_type
    }

    ///  The damage; changeable for `VEHICLE_DAMAGE`. Before 1.48 always 0 for
    ///  `VEHICLE_DESTROY`.
    pub fn damage(&self) -> f64 {
        self.raw.damage
    }

    /// Changes `damage`.
    pub fn set_damage(&mut self, value: f64) {
        self.raw.damage = value;
    }

    ///  Since 1.49. The entity that hit it: the arrow of a shot, the attacker itself of a
    ///  blow (`Uuid::NIL` for none).
    pub fn direct(&self) -> abi::Uuid {
        self.raw.direct
    }
}

///  Since 1.5. `VEHICLE_MOVE`.
///
/// The record of [`VehicleMove`](super::super::VehicleMove).
#[derive(Debug)]
pub struct VehicleMoveEvent<'a> {
    raw: &'a mut abi::events::VehicleMoveEvent,
}

impl<'a> Event<'a> for VehicleMoveEvent<'a> {
    type Raw = abi::events::VehicleMoveEvent;

    fn wrap(raw: &'a mut abi::events::VehicleMoveEvent, _lent: crate::event::Lent) -> Self {
        Self { raw }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> VehicleMoveEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::VehicleMoveEvent {
        self.raw
    }

    ///  The vehicle.
    pub fn vehicle(&self) -> abi::Uuid {
        self.raw.vehicle
    }

    ///  Where it was at the start of the tick.
    pub fn from(&self) -> abi::Location {
        self.raw.from
    }

    ///  Where it is now.
    pub fn to(&self) -> abi::Location {
        self.raw.to
    }
}

///  Since 1.5. `VEHICLE_BLOCK_COLLISION`.
///
/// The record of [`VehicleBlockCollision`](super::super::VehicleBlockCollision).
#[derive(Debug)]
pub struct VehicleBlockEvent<'a> {
    raw: &'a mut abi::events::VehicleBlockEvent,
}

impl<'a> Event<'a> for VehicleBlockEvent<'a> {
    type Raw = abi::events::VehicleBlockEvent;

    fn wrap(raw: &'a mut abi::events::VehicleBlockEvent, _lent: crate::event::Lent) -> Self {
        Self { raw }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> VehicleBlockEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::VehicleBlockEvent {
        self.raw
    }

    ///  The vehicle.
    pub fn vehicle(&self) -> abi::Uuid {
        self.raw.vehicle
    }

    ///  The block it ran into.
    pub fn pos(&self) -> abi::BlockPos {
        self.raw.pos
    }

    ///  Its velocity before the collision, in blocks per tick.
    pub fn velocity(&self) -> abi::Vec3 {
        self.raw.velocity
    }
}

///  Since 1.5. `VEHICLE_ENTITY_COLLISION`.
///
/// The record of [`VehicleEntityCollision`](super::super::VehicleEntityCollision).
#[derive(Debug)]
pub struct VehicleCollisionEvent<'a> {
    raw: &'a mut abi::events::VehicleCollisionEvent,
}

impl<'a> Event<'a> for VehicleCollisionEvent<'a> {
    type Raw = abi::events::VehicleCollisionEvent;

    fn wrap(raw: &'a mut abi::events::VehicleCollisionEvent, _lent: crate::event::Lent) -> Self {
        Self { raw }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> VehicleCollisionEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::VehicleCollisionEvent {
        self.raw
    }

    ///  The vehicle.
    pub fn vehicle(&self) -> abi::Uuid {
        self.raw.vehicle
    }

    ///  The entity.
    pub fn entity(&self) -> abi::Uuid {
        self.raw.entity
    }

    ///  Bits of `vehicle_collision`.
    pub fn flags(&self) -> u32 {
        self.raw.flags
    }
}

///  Since 1.78. `VEHICLE_STEER`.
///
/// The record of [`VehicleSteer`](super::super::VehicleSteer).
#[derive(Debug)]
pub struct VehicleSteerEvent<'a> {
    raw: &'a mut abi::events::VehicleSteerEvent,
}

impl<'a> Event<'a> for VehicleSteerEvent<'a> {
    type Raw = abi::events::VehicleSteerEvent;

    fn wrap(raw: &'a mut abi::events::VehicleSteerEvent, _lent: crate::event::Lent) -> Self {
        Self { raw }
    }

    fn header(&self) -> &abi::EventHeader {
        &self.raw.header
    }

    fn header_mut(&mut self) -> &mut abi::EventHeader {
        &mut self.raw.header
    }
}

impl<'a> VehicleSteerEvent<'a> {
    /// The record as the ABI passes it.
    pub fn raw(&self) -> &abi::events::VehicleSteerEvent {
        self.raw
    }

    ///  The player who steers.
    pub fn player(&self) -> abi::Uuid {
        self.raw.player
    }

    ///  The vehicle.
    pub fn vehicle(&self) -> abi::Uuid {
        self.raw.vehicle
    }

    ///  Where it is.
    pub fn from(&self) -> abi::Location {
        self.raw.from
    }

    ///  Where the client puts it. Changes are ignored: to send it elsewhere, cancel and
    ///  teleport it.
    pub fn to(&self) -> abi::Location {
        self.raw.to
    }

    ///  What the client's packet claims (`worlds::move_flag`: `ON_GROUND`).
    pub fn flags(&self) -> u32 {
        self.raw.flags
    }

    ///  Since 1.87. The number of the last teleport the server sent the player, as in its
    ///  packet: another one than at the last step tells that the player got on or was
    ///  teleported since.
    pub fn teleport(&self) -> i32 {
        self.raw.teleport
    }

    ///  Since 1.87. Where that teleport put the player and how it looked then: its seat
    ///  after getting on.
    pub fn placed(&self) -> abi::Location {
        self.raw.placed
    }
}
