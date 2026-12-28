//! `soulshale.players`' compass targets: the client learns a plugin's target at once and keeps
//! it until it is told the spawn again.

use super::travel::on;
use super::*;
use soulshale_abi::{Location, Uuid as AbiUuid, Vec3 as AbiVec3};
use soulshale_plugin_host::GlobalWorlds as _;
use soulshale_protocol::Packet;
use soulshale_protocol::packets::play::clientbound::SetDefaultSpawnPosition;

const UUID: u128 = 0x2530;
const NETHER: WorldId = WorldId(1);

/// The spawn positions a client was told.
#[derive(Default)]
struct Client(Mutex<Vec<Vec<u8>>>);

impl soulshale_game::player::PacketSink for Client {
    fn send_body(&self, body: Vec<u8>) -> bool {
        let id = soulshale_protocol::codec::Reader::new(&body).varint();
        if id.is_ok_and(|id| id == SetDefaultSpawnPosition::ID) {
            self.0.lock().unwrap().push(body);
        }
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

impl Client {
    /// How often it was told a position since the last call, and the last one as sent.
    fn told(&self) -> (usize, Option<Vec<u8>>) {
        let mut told = std::mem::take(&mut *self.0.lock().unwrap());
        (told.len(), told.pop())
    }
}

/// The packet of a target.
fn packet(dimension: &str, [x, y, z]: [i32; 3], yaw: f32, pitch: f32) -> Vec<u8> {
    use soulshale_protocol::types::{BlockPos, GlobalPos, Identifier};
    let pos = GlobalPos {
        dimension: Identifier::new(dimension).unwrap(),
        pos: BlockPos { x, y, z },
    };
    let packet = SetDefaultSpawnPosition { pos, yaw, pitch };
    soulshale_protocol::SharedPacket::of(&packet)
        .body()
        .to_vec()
}

struct Scene {
    server: Server,
    client: Arc<Client>,
    services: crate::plugins::Services,
}

impl Scene {
    fn set(&self, world: WorldId, pos: [f64; 3], [yaw, pitch]: [f32; 2]) -> Result<(), i32> {
        let [x, y, z] = pos;
        let to = Location {
            world: handle(&self.services, world),
            pos: AbiVec3 { x, y, z },
            yaw,
            pitch,
        };
        let id = AbiUuid::from_u128(UUID);
        PlayersGlobal::set_compass_target(&self.services, &Caller::server(), id, &to)
            .map_err(|e| e.code)
    }

    /// The target's world index and block.
    fn target(&self) -> (u32, [f64; 3]) {
        let id = AbiUuid::from_u128(UUID);
        let at = PlayersGlobal::compass_target(&self.services, &Caller::server(), id).unwrap();
        (at.world.index, [at.pos.x, at.pos.y, at.pos.z])
    }

    fn step_until(&mut self, what: &str, done: impl Fn(&mut Server) -> bool) {
        let deadline = Instant::now() + WAIT;
        while !done(&mut self.server) {
            assert!(Instant::now() < deadline, "{what}");
            self.server.step_once();
        }
    }
}

fn scene(name: &str, toml: &str) -> (PathBuf, Scene, soulshale_protocol::InboundSender) {
    let dir = new_dir(name);
    let mut server = start_in(&dir, toml);
    let client = Arc::new(Client::default());
    let inbound = server.join_unread("Lost", UUID, Some(Arc::clone(&client) as _), 2);
    server.step_until_held(WorldId(0), UUID);
    server.run_console_command("setworldspawn 3 70 4");
    server.step_once();
    client.told();
    let services = server.services();
    let scene = Scene {
        server,
        client,
        services,
    };
    (dir, scene, inbound)
}

const SPAWN: (u32, [f64; 3]) = (0, [3.0, 70.0, 4.0]);
const TARGET: (u32, [f64; 3]) = (0, [-9.0, 64.0, 100.0]);

#[test]
fn a_target_lasts_until_the_client_is_told_the_spawn_again() {
    let (dir, mut s, _inbound) = scene("compass-target", "");
    assert_eq!(s.target(), SPAWN);
    let point = |s: &Scene| {
        s.set(WorldId(0), [-8.5, 64.2, 100.9], [190.0, 95.0])
            .unwrap();
        let sent = packet("minecraft:overworld", [-9, 64, 100], -170.0, 90.0);
        assert_eq!(s.client.told(), (1, Some(sent)));
        assert_eq!(s.target(), TARGET);
    };

    // Set, reset, and what is no target.
    point(&s);
    assert!(s.set(WorldId(0), [f64::NAN, 0.0, 0.0], [0.0; 2]).is_err());
    assert_eq!(s.target(), TARGET);
    let id = AbiUuid::from_u128(UUID);
    PlayersGlobal::reset_compass_target(&s.services, &Caller::server(), id).unwrap();
    let spawn = packet("minecraft:overworld", [3, 70, 4], 0.0, 0.0);
    assert_eq!(s.client.told(), (1, Some(spawn.clone())));
    assert_eq!(s.target(), SPAWN);

    // Another world and back.
    point(&s);
    for (dimension, world) in [("the_nether", NETHER), ("overworld", WorldId(0))] {
        let command = format!("execute in minecraft:{dimension} run tp Lost 0 100 0");
        s.server.run_console_command(&command);
        s.step_until("travels", |server| server.holds_player(world, UUID));
        assert_eq!(s.client.told().1.as_ref(), Some(&spawn));
        assert_eq!(s.target(), SPAWN);
        point(&s);
    }

    // A respawn.
    on(&mut s.server, WorldId(0), |w| {
        let entities = w.entities_mut();
        let id = entities.player_by_uuid(UUID).unwrap();
        entities.player_mut(id).unwrap().survival.health = 0.0;
        w.players.request_respawn(id, true);
    });
    s.step_until("respawns", |server| {
        on(server, WorldId(0), |w| {
            let entities = w.entities();
            let player = entities
                .player_by_uuid(UUID)
                .and_then(|id| entities.player(id));
            player.is_some_and(|p| !p.survival.is_dead_or_dying())
        })
    });
    assert_eq!(s.client.told().1.as_ref(), Some(&spawn));
    assert_eq!(s.target(), SPAWN);

    // A plugin's new world spawn leaves the target, the command replaces it.
    point(&s);
    let frame = Arc::clone(&s.server.frame);
    let mut worlds = lent::LentWorlds::new(&mut s.server);
    worlds.lend();
    let overworld = worlds.world(0).unwrap();
    let mut world = crate::plugins::PluginWorld(overworld, &*frame);
    soulshale_plugin_bridge::block_spawn::set_spawn(&mut world, [5.0, 70.0, 5.0], 0.0, 0.0)
        .unwrap();
    drop(worlds);
    s.server.step_once();
    assert_eq!(s.client.told(), (0, None));
    assert_eq!(s.target(), TARGET);
    s.server.run_console_command("setworldspawn 6 70 6");
    s.server.step_once();
    let spawn = packet("minecraft:overworld", [6, 70, 6], 0.0, 0.0);
    assert_eq!(s.client.told(), (1, Some(spawn)));
    assert_eq!(s.target(), (0, [6.0, 70.0, 6.0]));
    s.server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// With own values per world, as with Java plugins, `/setworldspawn` tells only the players of
/// its world.
#[test]
fn the_command_in_another_world_leaves_the_target() {
    let (dir, mut s, _inbound) = scene("compass-worlds", "[worlds]\nseparate-values = true\n");
    s.set(WorldId(0), [-8.5, 64.2, 100.9], [0.0; 2]).unwrap();
    s.client.told();
    let command = "execute in minecraft:the_nether run setworldspawn 1 70 1";
    s.server.run_console_command(command);
    s.server.step_once();
    assert_eq!(s.client.told(), (0, None));
    assert_eq!(s.target(), TARGET);
    s.server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
