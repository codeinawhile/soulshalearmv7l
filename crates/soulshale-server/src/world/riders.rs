//! The players their vehicles carry and the entities that enter blocks, for the plugins'
//! `PLAYERS_CARRIED` and `ENTITIES_MOVED`.

use std::sync::Arc;

use soulshale_abi::events::{CarriedMove, EntityMoved, event};
use soulshale_abi::{Uuid, Vec3 as AbiVec3};
use soulshale_base::Vec3;
use soulshale_base::hash::FxHashMap;
use soulshale_world::entity::EntityId;

use super::ServerWorld;
use crate::global::Global;

/// Where a world's players were in a tick, noted while plugins listen.
#[derive(Debug, Default)]
pub(super) struct Noted {
    /// Before the tick's packets, for `PLAYERS_MOVED`.
    pub(super) before_packets: Option<Vec<(u128, [f64; 3])>>,
    /// The mark in the level's `carried` of then.
    pub(super) carried_before: usize,
    /// After them, for `PLAYERS_CARRIED`.
    pub(super) riders: Option<Vec<Rider>>,
    /// The room of the last `ENTITIES_MOVED`, for the next; `None` while no plugin listens.
    entities: Option<Vec<EntityMoved>>,
}

/// The players that teleports of their vehicles took along: from where to where.
pub(super) type Ways = FxHashMap<EntityId, (Vec3, Vec3)>;

/// A player after the tick's packets, or before a teleport of its vehicle that came earlier; also one that may only get on a vehicle in this tick.
#[derive(Debug)]
pub(super) struct Rider {
    id: EntityId,
    at: Vec3,
    rides: bool,
}

impl ServerWorld {
    /// After the tick's packets: where the players are, for [`Self::players_carried`], and
    /// where they were before the teleports `carried`. Without a listener it only asks for one.
    pub(super) fn note_riders(&mut self, global: &Global, carried: &Ways) {
        let entities = &self.level.entities;
        self.noted.riders = global
            .plugin
            .plugins
            .wants(event::PLAYERS_CARRIED)
            .then(|| {
                let rider = |(id, _)| {
                    let way = carried.get(&id);
                    let pos = entities.store.get(id)?.pos();
                    Some(Rider {
                        id,
                        at: way.map_or(pos, |&(from, _)| from),
                        rides: way.is_some() || entities.vehicle_of(id).is_some(),
                    })
                };
                entities.all_players().filter_map(rider).collect()
            });
    }

    /// Packets that waited for the players' actions moved players again since `before`
    /// (`PLAYERS_MOVED`): they start from there. What teleports of their vehicles since then
    /// did (`carried`) is no step of theirs.
    pub(super) fn riders_walked(&mut self, before: Option<&[(u128, [f64; 3])]>, carried: &Ways) {
        let (Some(riders), Some(before)) = (&mut self.noted.riders, before) else {
            return;
        };
        let before: FxHashMap<u128, [f64; 3]> = before.iter().copied().collect();
        for rider in riders {
            if let Some(e) = self.level.entities.store.get(rider.id)
                && let Some(&[x, y, z]) = before.get(&e.uuid())
            {
                let way = carried.get(&rider.id);
                rider.rides |= way.is_some();
                let walked_to = way.map_or(e.pos(), |&(from, _)| from);
                if walked_to != Vec3::new(x, y, z) {
                    rider.at = walked_to;
                }
            }
        }
    }

    /// Leaves only the players' own steps in `moves` (`PLAYERS_MOVED`): those before their
    /// vehicle's teleport took them along or, when they moved on after it, those.
    pub(super) fn own_steps(&self, moves: &mut Vec<(u128, [f64; 3], [f64; 3])>, carried: &Ways) {
        if carried.is_empty() {
            return;
        }
        let store = &self.level.entities.store;
        let ways: FxHashMap<u128, _> = carried
            .iter()
            .filter_map(|(&id, &(from, to))| {
                let v = |v: Vec3| [v.x, v.y, v.z];
                Some((store.get(id)?.uuid(), (v(from), v(to))))
            })
            .collect();
        moves.retain_mut(|(player, from, to)| {
            if let Some(&(taken_from, taken_to)) = ways.get(player) {
                if *to == taken_to {
                    *to = taken_from;
                } else {
                    *from = taken_to;
                }
            }
            from != to
        });
    }

    /// The plugins' `PLAYERS_CARRIED`, after the entities ticked.
    pub(super) fn players_carried(&mut self, global: &Global) {
        // Those since the notes show in the places.
        self.level.carried.clear();
        let Some(riders) = self.noted.riders.take() else {
            return;
        };
        let entities = &self.level.entities;
        let uuid = |id| {
            let entity = entities.store.get(id);
            entity.map_or(Uuid::NIL, |e| Uuid::from_u128(e.uuid()))
        };
        let v = |v: Vec3| AbiVec3 {
            x: v.x,
            y: v.y,
            z: v.z,
        };
        let moves: Vec<CarriedMove> = riders
            .iter()
            .filter_map(|rider| {
                let to = entities.store.get(rider.id)?.pos();
                let vehicle = entities.vehicle_of(rider.id);
                (to != rider.at && (rider.rides || vehicle.is_some())).then(|| CarriedMove {
                    player: uuid(rider.id),
                    vehicle: vehicle.map_or(Uuid::NIL, uuid),
                    root: vehicle.map_or(Uuid::NIL, |vehicle| {
                        uuid(soulshale_game::mob::root_vehicle(entities, vehicle))
                    }),
                    from: v(rider.at),
                    to: v(to),
                })
            })
            .collect();
        let plugins = global.plugin.plugins.clone();
        let frame = Arc::clone(&self.frame);
        plugins.players_carried(&mut crate::plugins::PluginWorld(self, &*frame), &moves);
        lap!(self, Plugins);
    }

    /// The plugins' `ENTITIES_MOVED`, after the entities and block entities ticked. Without a
    /// listener it only asks for one.
    pub(super) fn entities_moved(&mut self, global: &Global) {
        if !global.plugin.plugins.wants(event::ENTITIES_MOVED) {
            if self.noted.entities.take().is_some() {
                self.level.entities.store.forget_blocks();
            }
            return;
        }
        let mut moves = self.noted.entities.take().unwrap_or_default();
        moves.clear();
        let block = |b: soulshale_base::BlockPos| soulshale_abi::BlockPos {
            x: b.x,
            y: b.y,
            z: b.z,
        };
        self.level
            .entities
            .store
            .sweep_blocks(|entities, row, from, to| {
                let kind = entities.kind[row];
                if kind != soulshale_data::entity::ids::PLAYER {
                    moves.push(EntityMoved {
                        entity: Uuid::from_u128(entities.uuid[row]),
                        kind: soulshale_plugin_bridge::entity_type_key(u32::from(kind.0)),
                        from: block(from),
                        to: block(to),
                    });
                }
            });
        let plugins = global.plugin.plugins.clone();
        let frame = Arc::clone(&self.frame);
        plugins.entities_moved(&mut crate::plugins::PluginWorld(self, &*frame), &moves);
        self.noted.entities = Some(moves);
        lap!(self, Plugins);
    }
}
