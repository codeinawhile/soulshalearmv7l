//! What rides a vehicle that goes to another world (`teleportCrossDimension`): it gets off, the
//! players are asked by their own teleport event, then all of it is taken at once.

use std::sync::Arc;

use soulshale_abi::events::teleport_cause;
use soulshale_base::Vec3;
use soulshale_game::entities::Entities;
use soulshale_world::entity::EntityId;

use super::departure::passenger_landing;
use super::landing::{Asked, Landing};
use super::placement::size;
use super::{EntityTraveller, Route};
use crate::global::Global;
use crate::player_list::Uuid;
use crate::world::{ServerWorld, WorldId};

/// One that travels with a vehicle.
pub(super) struct Rider {
    id: EntityId,
    pub(super) uuid: u128,
    /// What it rides (by UUID), again after the arrival.
    mount: u128,
    /// Where a handler sent it, or what it rides.
    landing: Option<Landing>,
}

/// How the riders of a vehicle are asked.
struct Ask<'a> {
    cause: u32,
    target: WorldId,
    /// The players that agreed already.
    asked: &'a [EntityId],
}

/// What travels with `vehicle`, each with what it rides, the innermost first. What rides a
/// player does not: it gets off (`removePlayerImmediately`).
pub(super) fn travelling_with(entities: &Entities, vehicle: EntityId) -> Vec<(EntityId, EntityId)> {
    fn add(entities: &Entities, vehicle: EntityId, all: &mut Vec<(EntityId, EntityId)>) {
        for &p in entities.passengers_of(vehicle) {
            if entities.player(p).is_none() {
                add(entities, p, all);
            }
            all.push((p, vehicle));
        }
    }
    let mut all = Vec::new();
    add(entities, vehicle, &mut all);
    all
}

impl ServerWorld {
    /// Whether an entity of this world has the UUID.
    pub(super) fn uuid_taken(&self, uuid: u128) -> bool {
        crate::commands::find_uuid(&self.level.entities, uuid).is_some()
    }

    /// Whether the entity `id` (not a player) can leave this world: alive (`canTeleport`) and
    /// not on its way out already.
    pub(super) fn may_move(&self, id: EntityId) -> bool {
        let entities = &self.level.entities;
        entities.player(id).is_none() && self.is_alive(id)
    }

    /// Whether `id` is in this world, alive and not on its way out already.
    fn is_alive(&self, id: EntityId) -> bool {
        let entities = &self.level.entities;
        entities.store.contains(id)
            && !entities.store.detached(id)
            && entities
                .player(id)
                .is_none_or(|p| !p.survival.is_dead_or_dying())
            && entities
                .mob(id)
                .is_none_or(soulshale_game::mob::MobData::is_alive)
    }

    /// Whether everything that travels with `vehicle` is alive.
    pub(super) fn riders_alive(&self, vehicle: EntityId) -> bool {
        travelling_with(&self.level.entities, vehicle)
            .into_iter()
            .all(|(rider, _)| self.is_alive(rider))
    }

    /// Whether `id` is still the entity `uuid` and can leave.
    pub(super) fn is_here(&self, id: EntityId, uuid: u128) -> bool {
        self.may_move(id)
            && self
                .level
                .entities
                .store
                .get(id)
                .is_some_and(|e| e.uuid() == uuid)
    }

    /// `stopRiding` of an entity a plugin teleports.
    pub(super) fn get_off(&mut self, id: EntityId) {
        if self.level.entities.vehicle_of(id).is_some() {
            soulshale_game::riding::stop_riding_in_level(&mut self.level, id);
        }
    }

    /// Where `rider` lands when `vehicle` lands at `landing` (`calculatePassengerTransition`).
    fn rider_landing(
        &self,
        vehicle: EntityId,
        rider: EntityId,
        landing: &Landing,
    ) -> Option<Landing> {
        let store = &self.level.entities.store;
        let (vehicle, rider) = (store.get(vehicle)?, store.get(rider)?);
        let rot = |e: soulshale_world::entity::Rotation| (e.y_rot, e.x_rot);
        Some(passenger_landing(
            landing,
            vehicle.pos(),
            rot(vehicle.rot()),
            rider.pos(),
            rot(rider.rot()),
        ))
    }

    /// Fires the teleport event of every player on `vehicle` while all still ride, also of who
    /// gets on meanwhile, and notes them in `asked`: whether all go where the vehicle takes them.
    pub(super) fn riders_agree(
        &self,
        vehicle: EntityId,
        target: WorldId,
        landing: &Landing,
        asked: &mut Vec<EntityId>,
    ) -> bool {
        loop {
            let entities = &self.level.entities;
            let next = travelling_with(entities, vehicle)
                .into_iter()
                .map(|(rider, _)| rider)
                .find(|r| entities.player(*r).is_some() && !asked.contains(r));
            let Some(rider) = next else {
                return true;
            };
            asked.push(rider);
            let (Some(at), Some(leaver)) = (
                self.rider_landing(vehicle, rider, landing),
                self.leaver(rider),
            ) else {
                return false;
            };
            if let Some((to, answer)) =
                self.ask_teleport(teleport_cause::PLUGIN, &leaver, target, &at)
                && answer != Some(to)
            {
                return false;
            }
        }
    }

    /// The first half of `teleportCrossDimension` of the entity `id` to `landing` in `target`:
    /// it ejects what rides it and drops its lead. In the portal they stay where they are
    /// (`dismountVehicle`), a player by a teleport its client still sees in this world; their
    /// offset to the vehicle from there carries over. Every player among them but those in
    /// `asked`, and through a portal every other rider too, gets its teleport event, as on
    /// Paper: who may not go stays with what rides it, who is sent to a third world goes there
    /// alone, who died in the events stays too. Returns who comes along.
    pub(super) fn unseat(
        &mut self,
        global: &Global,
        id: EntityId,
        target: WorldId,
        cause: u32,
        landing: &Landing,
        asked: &[EntityId],
    ) -> Vec<Rider> {
        let all: Vec<EntityId> = travelling_with(&self.level.entities, id)
            .into_iter()
            .map(|(rider, _)| rider)
            .collect();
        if self.level.entities.is_leashed(id) {
            self.with_ents(global, |ents, env| {
                // `Leashable.dropLeash`: the lead stays in this world.
                soulshale_game::mob::drop_leash(ents, env, id, true);
            });
        }
        let mut riders = Vec::new();
        let ask = Ask {
            cause,
            target,
            asked,
        };
        self.close_menus(&all);
        self.unseat_riders(global, id, (landing, false), &ask, &mut riders);
        // What plugins opened and changed in the events so far closes and applies before anything
        // of the stack is copied: nothing moves out of a copy later.
        self.close_menus(&all);
        self.apply_waiting_writes(global);
        riders.retain(|rider| self.is_alive(rider.id));
        riders
    }

    /// Gets the riders of `vehicle`, which goes to `landing` (`sent` there by a handler), off and
    /// adds those that come along to `riders`, each after what rides it.
    fn unseat_riders(
        &mut self,
        global: &Global,
        vehicle: EntityId,
        (landing, sent): (&Landing, bool),
        ask: &Ask<'_>,
        riders: &mut Vec<Rider>,
    ) {
        let entities = &self.level.entities;
        let uuid = |e| entities.store.get(e).map(|e| e.uuid());
        let Some(mount) = uuid(vehicle) else {
            return;
        };
        let on: Vec<(EntityId, u128)> = entities
            .passengers_of(vehicle)
            .iter()
            .filter_map(|&p| Some((p, uuid(p)?)))
            .collect();
        if on.is_empty() || entities.player(vehicle).is_some() {
            return;
        }
        self.with_ents(global, |ents, env| {
            soulshale_game::riding::eject_travellers(ents, env, vehicle);
        });
        for (id, uuid) in on {
            let Some(mut at) = self.rider_landing(vehicle, id, landing) else {
                continue;
            };
            let player = self.level.entities.player(id).is_some();
            let answer = if ask.asked.contains(&id) {
                Asked::Nobody
            } else if player {
                self.ask_player(id, ask.cause, ask.target, &at)
            } else if ask.cause == teleport_cause::PLUGIN {
                Asked::Nobody
            } else {
                self.ask_entity(id, ask.target, &at)
            };
            let mut sent = sent;
            match answer {
                Asked::Nobody | Asked::Goes => {}
                Asked::Stays => continue,
                Asked::Sent(world, to) if world == ask.target => {
                    at = to;
                    sent = true;
                }
                Asked::Sent(world, to) => {
                    self.send_alone(global, id, world, to, ask.cause);
                    continue;
                }
            }
            self.unseat_riders(global, id, (&at, sent), ask, riders);
            riders.push(Rider {
                id,
                uuid,
                mount,
                landing: sent.then_some(at),
            });
        }
    }

    /// The entity `id`, whose teleport event with `cause` sent it to `landing` in `world`, goes
    /// there by itself, with what rides it.
    pub(super) fn send_alone(
        &mut self,
        global: &Global,
        id: EntityId,
        world: WorldId,
        landing: Landing,
        cause: u32,
    ) {
        let departure = if self.level.entities.player(id).is_some() {
            self.departure(id, world, landing.route()).drop_motion()
        } else {
            self.vehicle_departure(id, world, landing.route())
                .answered(landing, cause)
        };
        self.depart(global, departure);
    }

    /// Runs `f` on the entities of this world, lent out next to it.
    fn with_ents(
        &mut self,
        global: &Global,
        f: impl FnOnce(&mut Entities, &mut soulshale_game::survival::Env<'_>),
    ) {
        let dimension = self.dimension.clone();
        let frame = Arc::clone(&self.frame);
        crate::survival::WorldSurvival::with_entities(
            &mut self.level,
            global,
            &frame,
            &dimension,
            |_, ents, env, _| f(ents, env),
        );
    }

    /// Asks for what rides `vehicle` within this world, which goes to `landing` through a
    /// gateway (`teleportSameDimension`): the riders keep their seats whatever the handlers say,
    /// but one sent to another world goes there.
    pub(super) fn ask_seated(&mut self, global: &Global, vehicle: EntityId, landing: &Landing) {
        let on = self.level.entities.passengers_of(vehicle).to_vec();
        let cause = teleport_cause::END_GATEWAY;
        for rider in on {
            let Some(at) = self.rider_landing(vehicle, rider, landing) else {
                continue;
            };
            let answer = if self.level.entities.player(rider).is_some() {
                self.ask_player(rider, cause, self.id, &at)
            } else {
                self.ask_entity(rider, self.id, &at)
            };
            match answer {
                Asked::Stays => {}
                Asked::Sent(world, to) if world != self.id => {
                    self.get_off(rider);
                    self.send_alone(global, rider, world, to, cause);
                }
                Asked::Sent(_, to) => self.ask_seated(global, rider, &to),
                Asked::Nobody | Asked::Goes => self.ask_seated(global, rider, &at),
            }
        }
    }

    /// Tells the plugins that the players among `riders` leave this world. What they change then
    /// applies here before anything of the stack is copied; who died of it stays.
    pub(super) fn riders_leave(&mut self, global: &Global, riders: &mut Vec<Rider>) {
        let on: Vec<EntityId> = riders.iter().map(|rider| rider.id).collect();
        for &rider in &on {
            if self.level.entities.player(rider).is_some() {
                soulshale_game::gameplay_actions::player_leaves_world(&mut self.level, rider);
            }
        }
        self.close_menus(&on);
        self.apply_waiting_writes(global);
        riders.retain(|rider| self.is_alive(rider.id));
    }

    /// Closes the menus of the players among `riders`.
    fn close_menus(&mut self, riders: &[EntityId]) {
        for &rider in riders {
            if self.level.entities.player(rider).is_some() {
                let why = soulshale_game::hooks::codes::menu_flag::WORLD_LEFT;
                soulshale_game::menu::close_for_as(&mut self.level, rider, why);
            }
        }
    }

    /// The second half: the entity `id` leaves this world with its stored data, and `riders`
    /// ([`Self::unseat`]) with it (players taken out like by their own teleport), to ride again
    /// in `target`.
    pub(super) fn copy_stack(
        &mut self,
        global: &Global,
        id: EntityId,
        target: WorldId,
        route: Route,
        riders: Vec<Rider>,
    ) -> Option<EntityTraveller> {
        let entity = self.level.entities.store.get(id)?;
        let (width, height) = size(&entity.aabb());
        let mut nbt = self.level.save_entity(id)?;
        nbt.remove("Passengers");
        let cooldown = self
            .level
            .entities
            .kinds_of(id)
            .and_then(|p| p.portals.get(&id))
            .map_or(0, |p| p.cooldown);
        let mut passengers = Vec::new();
        let mut players = Vec::new();
        for rider in riders {
            if self.level.entities.player(rider.id).is_some() {
                players.extend(self.take_rider(global, &rider, target));
            } else if let Some(mut tag) = self.level.save_entity(rider.id) {
                tag.remove("Passengers");
                self.level
                    .with_lent_entities(|level, ents| ents.despawn_moved(Some(level), rider.id));
                passengers.push((tag, Some(rider.mount), rider.landing));
            }
        }
        self.level
            .with_lent_entities(|level, ents| ents.despawn_moved(Some(level), id));
        Some(EntityTraveller {
            _transit: global
                .world
                .level
                .writer()
                .journal()
                .map(|j| j.travelling(self.id.0, target.0)),
            home: None,
            nbt,
            width,
            height,
            cooldown,
            route,
            passengers,
            riders: players,
        })
    }

    /// Takes a player riding along with a vehicle to `target`.
    fn take_rider(
        &mut self,
        global: &Global,
        rider: &Rider,
        target: WorldId,
    ) -> Option<super::Traveller> {
        // Its own landing is set once the vehicle's is known (`calculatePassengerTransition`).
        let route = Route::Command {
            pos: Vec3::ZERO,
            y_rot: 0.0,
            x_rot: 0.0,
            relatives: 0,
        };
        let mut player = self.take_player(None, rider.id, route)?;
        player.mount = Some(rider.mount);
        player.landing = rider.landing;
        if rider.landing.is_some() {
            // `withVelocity(ZERO)`.
            player.velocity = Vec3::ZERO;
        }
        global.roster.players.set_world(Uuid(player.uuid), target);
        Some(player)
    }
}
