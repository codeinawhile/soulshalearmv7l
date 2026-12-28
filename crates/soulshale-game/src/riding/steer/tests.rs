//! `VEHICLE_STEER`: which steps ask, and what becomes of a step a plugin refuses.

use std::sync::{Arc, Mutex};

use soulshale_base::Vec3;
use soulshale_protocol::Packet as _;
use soulshale_protocol::packets::play::clientbound::MoveVehicleBack;
use soulshale_world::entity::{EntityId, Rotation};

use crate::hooks::codes::move_flag::ON_GROUND;
use crate::hooks::{Event, EventKind, GameHooks, LentLevel};
use crate::level::Level;
use crate::level::tests::flat_level;
use crate::mob::brain::tests::with_tick;
use crate::player::PacketSink;

const START: Vec3 = Vec3::new(4.5, -60.0, 4.5);
const VEHICLE: u128 = 1;

/// What the handler does with a step.
#[derive(Clone, Copy, Default, PartialEq)]
enum Does {
    #[default]
    Allows,
    Cancels,
    /// Cancels it and puts the vehicle here.
    Teleports(Vec3),
    /// Takes the rider off and lets the step go.
    GetsRiderOff,
    /// Removes the vehicle and lets the step go.
    Removes,
}

#[derive(Default)]
struct Listener {
    does: Mutex<Does>,
    asked: Mutex<Vec<Event>>,
}

impl GameHooks for Listener {
    fn wants(&self, kind: EventKind) -> bool {
        kind == EventKind::VehicleSteer
    }

    fn event_level(&self, lent: &mut LentLevel<'_>, event: &mut Event) {
        let level = &mut *lent.level;
        self.asked.lock().unwrap().push(event.clone());
        let does = *self.does.lock().unwrap();
        event.cancelled = matches!(does, Does::Cancels | Does::Teleports(_));
        let entities = &mut level.entities;
        let vehicle = entities.store.by_uuid(event.entity).unwrap();
        match does {
            Does::Teleports(to) => entities.store.get_mut(vehicle).unwrap().set_pos(to),
            Does::GetsRiderOff => {
                let rider = entities.store.by_uuid(event.player).unwrap();
                crate::riding::remove_silently(entities, rider);
            }
            Does::Removes => assert!(level.remove_by_plugin(vehicle)),
            _ => {}
        }
    }
}

/// How often the client was told to put its vehicle back.
#[derive(Default)]
struct Client(Mutex<usize>);

impl PacketSink for Client {
    fn send_body(&self, body: Vec<u8>) -> bool {
        let id = soulshale_protocol::codec::Reader::new(&body).varint();
        *self.0.lock().unwrap() += usize::from(id.ok() == Some(MoveVehicleBack::ID));
        true
    }
    fn send_shared(&self, packet: &Arc<soulshale_protocol::SharedPacket>) -> bool {
        self.send_body(packet.body().to_vec())
    }
    fn close(&self) {}
    fn is_closed(&self) -> bool {
        false
    }
    fn latency_ms(&self) -> u32 {
        0
    }
}

struct Ride {
    level: Level,
    player: EntityId,
    vehicle: EntityId,
    hooks: Arc<Listener>,
    client: Arc<Client>,
}

impl Ride {
    fn new(vehicle: &str) -> Ride {
        let mut level = flat_level();
        let nbt = format!(
            "{{{vehicle},Pos:[{}d,{}d,{}d],UUID:[I;0,0,0,{VEHICLE}]}}",
            START.x, START.y, START.z
        );
        assert!(level.load_entity(soulshale_nbt::snbt::parse_compound(&nbt).unwrap()));
        let vehicle = level.entities.store.by_uuid(VEHICLE).unwrap();
        let mode = soulshale_config::GameMode::Survival;
        let player = crate::block::spawner_tests::add_player(&mut level, START, mode);
        let client = Arc::new(Client::default());
        let connection = &mut level.entities.player_mut(player).unwrap().connection;
        connection.sink = Arc::clone(&client) as _;
        level.entities.add_passenger(player, vehicle, true);
        let hooks = Arc::new(Listener::default());
        level.set_hooks(Arc::clone(&hooks) as _);
        Ride {
            level,
            player,
            vehicle,
            hooks,
            client,
        }
    }

    /// The client's step; the events it made and how often the client was put back.
    fn step(&mut self, does: Does, to: Vec3, yaw: f32) -> (Vec<Event>, usize) {
        *self.hooks.does.lock().unwrap() = does;
        let player = self.player;
        let step = with_tick(&mut self.level, self.vehicle, 0, |t| {
            super::move_vehicle(
                t.level,
                t.ents,
                t.env,
                t.cx,
                player,
                (to, yaw, 0.0, true, true),
            )
        });
        if let Some(mut step) = step {
            step.ask(&mut self.level, &*Arc::clone(&self.hooks));
            let mut entities = std::mem::take(&mut self.level.entities);
            step.finish(&self.level, &mut entities);
            self.level.entities = entities;
        }
        (
            std::mem::take(&mut *self.hooks.asked.lock().unwrap()),
            std::mem::take(&mut *self.client.0.lock().unwrap()),
        )
    }

    fn at(&self) -> (Vec3, f32) {
        let vehicle = self.level.entities.store.get(self.vehicle).unwrap();
        (vehicle.pos(), vehicle.rot().y_rot)
    }

    fn floating(&self) -> crate::player::floating::Floating {
        let player = self.level.entities.player(self.player).unwrap();
        player.connection.movement.floating
    }
}

fn along(x: f64) -> Vec3 {
    Vec3::new(START.x + x, START.y, START.z)
}

const BOAT: &str = r#"id:"minecraft:oak_boat""#;
const CHEST_BOAT: &str =
    r#"id:"minecraft:oak_chest_boat",Items:[{Slot:0b,id:"minecraft:diamond",count:3}]"#;
const HORSE: &str =
    r#"id:"minecraft:horse",Tame:1b,equipment:{saddle:{id:"minecraft:saddle",count:1}}"#;

#[test]
fn a_step_asks_once_with_its_way_and_a_rest_asks_nobody() {
    for kind in [BOAT, HORSE] {
        let mut ride = Ride::new(kind);
        let rider = ride.level.entities.store.get(ride.player).unwrap().uuid();
        let (asked, back) = ride.step(Does::Allows, along(0.5), 30.0);
        assert_eq!((asked.len(), back), (1, 0), "{kind}");
        let e = &asked[0];
        assert_eq!((e.entity, e.player, e.flags), (VEHICLE, rider, ON_GROUND));
        assert_eq!((e.from.vec(), e.from.yaw), (START, 0.0));
        assert_eq!((e.to.vec(), e.to.yaw), (along(0.5), 30.0));
        assert_eq!(ride.at(), (along(0.5), 30.0));

        // A mob keeps its rider's yaw, which counts on.
        let store = &mut ride.level.entities.store;
        let rot = store.get(ride.vehicle).unwrap().rot();
        store.get_mut(ride.vehicle).unwrap().set_rot(Rotation {
            y_rot: 390.0,
            ..rot
        });
        assert!(ride.step(Does::Cancels, along(0.5), 30.0).0.is_empty());
        // Only a turn asks too.
        let (asked, _) = ride.step(Does::Allows, along(0.5), 31.0);
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].from.vec(), asked[0].to.vec());
    }
}

#[test]
fn a_step_vanilla_refuses_asks_nobody() {
    let mut ride = Ride::new(BOAT);
    for to in [along(30.0), Vec3::new(START.x, START.y - 1.0, START.z)] {
        let (asked, back) = ride.step(Does::Allows, to, 0.0);
        assert_eq!((asked.len(), back), (0, 1), "{to:?}");
        assert_eq!(ride.at().0, START);
    }
}

/// The vehicle stays, its client gets the old place back, and the next step starts there again.
/// In the air, neither the vehicle nor the rider counts as moved.
#[test]
fn a_cancelled_step_leaves_the_vehicle_where_it_is() {
    for kind in [BOAT, HORSE] {
        let mut ride = Ride::new(kind);
        let floating = ride.floating();
        for (n, to) in [along(0.5), along(0.9), START + Vec3::new(0.0, 5.0, 0.0)]
            .into_iter()
            .enumerate()
        {
            let yaw = [10.0, 20.0, 30.0][n];
            let (asked, back) = ride.step(Does::Cancels, to, yaw);
            assert_eq!((asked.len(), back), (1, 1), "{kind}");
            assert_eq!(asked[0].from.vec(), START);
            // It may turn.
            assert_eq!(ride.at(), (START, yaw));
            assert_eq!(ride.floating(), floating);
            let rider = ride.level.entities.store.get(ride.player).unwrap();
            assert_eq!(rider.pos(), START);
        }
        ride.step(Does::Allows, along(0.5), 0.0);
        assert_eq!(ride.at().0, along(0.5));
    }
}

/// What a handler did with the vehicle or its rider stands: the step is void, and the client is
/// not put back to a place the vehicle has left.
#[test]
fn a_handler_sends_the_vehicle_elsewhere() {
    let mut ride = Ride::new(BOAT);
    let (_, back) = ride.step(Does::Teleports(along(5.0)), along(0.5), 0.0);
    assert_eq!((ride.at().0, back), (along(5.0), 0));

    let mut ride = Ride::new(BOAT);
    let (_, back) = ride.step(Does::GetsRiderOff, along(0.5), 0.0);
    assert_eq!((ride.at().0, back), (START, 0));

    // A removed chest boat spills its contents once; its rider stays, on foot.
    let mut ride = Ride::new(CHEST_BOAT);
    let (asked, back) = ride.step(Does::Removes, along(0.5), 0.0);
    assert_eq!((asked.len(), back), (1, 0));
    let entities = &ride.level.entities;
    assert!(entities.store.get(ride.vehicle).is_none());
    let items = (entities.store.ids()).filter_map(|id| entities.item(id));
    assert_eq!(items.map(|i| i.stack.count).collect::<Vec<_>>(), [3]);
    assert!(entities.left_behind.is_empty());
    assert_eq!(entities.vehicle_of(ride.player), None);
    assert_eq!(entities.store.get(ride.player).unwrap().pos(), START);
}
