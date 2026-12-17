use std::sync::{Arc, Mutex};

use soulshale_base::{ChunkPos, Vec3};
use soulshale_config::{Profile, RuleSet, WorldRules};
use soulshale_data::item::ids::OAK_LOG;
use soulshale_game::block::Behaviours;
use soulshale_game::hooks::{Event, EventKind, HookWorld};
use soulshale_game::item_entity::ItemData;
use soulshale_game::level::LevelSettings;
use soulshale_game::player::PacketSink;
use soulshale_game::stats::{Stat, StatType};
use soulshale_protocol::frame::encode_body;
use soulshale_world::entity::{NetworkId, NetworkIds, Rotation};
use soulshale_world::tracking::{
    ChunkTracker, EntityTracker, EntityUpdate, TrackerInput, TrackerOutput, TrackerSettings,
    Viewer, inline_fork,
};

use super::*;

#[derive(Default)]
struct Recorder(Mutex<Vec<Vec<u8>>>);

impl PacketSink for Recorder {
    fn send_body(&self, body: Vec<u8>) -> bool {
        self.0.lock().unwrap().push(body);
        true
    }
    fn send_shared(&self, packet: &Arc<SharedPacket>) -> bool {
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

struct Cancel;

impl GameHooks for Cancel {
    fn wants(&self, kind: EventKind) -> bool {
        kind == EventKind::EntityPickupItem
    }
    fn event(&self, _: HookWorld<'_>, event: &mut Event) {
        assert_eq!(event.value, 5);
        event.cancelled = true;
    }
}

fn packet(item_id: i32, player_id: i32, amount: i32) -> Vec<u8> {
    encode_body(&TakeItemEntity {
        item_id,
        player_id,
        amount,
    })
}

#[test]
fn partial_pickup_reports_each_share_to_both_players() {
    let mut level = Level::new(
        crate::anti_xray::tests::flat_chunks(),
        LevelSettings::default(),
        Arc::new(Behaviours::vanilla()),
        Arc::new(NetworkIds::new()),
        0,
    );
    let sinks = [Arc::new(Recorder::default()), Arc::new(Recorder::default())];
    let pos = Vec3::new(0.5, -60.0, 0.5);
    let logs = |count| ItemStack::new(OAK_LOG.0, count);
    let [a, b] = [0_u8, 1].map(|i| {
        let mut player = PlayerData::placeholder();
        player.connection.sink = sinks[usize::from(i)].clone();
        player.inventory.items.fill(logs(64));
        level.entities.spawn_player_as(
            NetworkId(i32::from(i) + 1),
            u128::from(i) + 1,
            pos,
            Rotation::default(),
            player,
        )
    });
    let viewers = [a, b].map(|entity| Viewer {
        entity,
        view_center: ChunkPos::new(0, 0),
        view_distance: 4,
        sent_radius: 4,
    });
    let rules = WorldRules::for_profile(Profile::Balanced);
    let mut tracker = ChunkTracker::new(TrackerSettings::new(4, 100, &rules.tracking));
    let track = |tracker: &mut ChunkTracker, level: &Level| {
        let input = TrackerInput {
            entities: &level.entities.store,
            viewers: &viewers,
            chunk_pending: &|_, _| false,
            moved_viewers: &[],
            shown: &|_, _| None,
            update_scale: 1,
            threads: 1,
            fork: &inline_fork,
        };
        let mut out = TrackerOutput::default();
        tracker.update(&input, &mut out);
        tracker.send_changes(&input, &mut out);
        out
    };
    let spawn = |level: &mut Level, net| {
        level.entities.spawn_item(
            NetworkId(net),
            99,
            pos,
            Vec3::ZERO,
            0.0,
            ItemData::new(logs(6), 0, None, 0),
        )
    };
    let collect =
        |level: &mut Level, tracker: &ChunkTracker, hooks: Option<&(dyn GameHooks + Send)>| {
            let mut players = level.entities.lend_players();
            let mut lists = TickLists::default();
            for id in [a, b] {
                let player = players
                    .get_mut(level.entities.player_row(id).unwrap())
                    .unwrap();
                let entity = level.entities.store.get(id).unwrap();
                let (uuid, reach) = (entity.uuid(), entity.aabb());
                pick_up_items(hooks, level, player, (id, uuid), &reach, &mut lists);
            }
            level.entities.restore_players(players);
            for take in lists.taken {
                take.deliver(&mut level.entities, &WorldBlocks { tracker });
            }
        };
    let stat = Stat::of(StatType::PickedUp, OAK_LOG.0);
    let first = spawn(&mut level, 3);
    track(&mut tracker, &level);
    level.entities.store.clear_changes();
    level
        .entities
        .store
        .get_mut(first)
        .unwrap()
        .set_flags(EntityFlags::DATA_DIRTY, false);
    level.entities.player_mut(a).unwrap().inventory.items[0] = logs(59);
    collect(&mut level, &tracker, Some(&Cancel));
    assert_eq!(level.entities.item(first).unwrap().stack, logs(6));
    assert_eq!(level.entities.player(a).unwrap().stats.get(stat), 0);
    collect(&mut level, &tracker, None);
    assert_eq!(level.entities.item(first).unwrap().stack, logs(1));
    assert_eq!(
        level.entities.player(a).unwrap().inventory.items[0],
        logs(64)
    );
    assert_eq!(level.entities.player(a).unwrap().stats.get(stat), 5);
    assert_eq!(level.entities.player(b).unwrap().stats.get(stat), 0);
    assert!(
        level
            .entities
            .store
            .get(first)
            .unwrap()
            .flags()
            .contains(EntityFlags::DATA_DIRTY)
    );
    let out = track(&mut tracker, &level);
    let data = out
        .messages()
        .iter()
        .find(|m| m.entity == first && matches!(m.update, EntityUpdate::Data))
        .unwrap();
    let recipients = out.viewers_of(data);
    assert!(recipients.contains(&a) && recipients.contains(&b));
    level.entities.player_mut(b).unwrap().inventory.items[0] = logs(63);
    collect(&mut level, &tracker, None);
    assert!(level.entities.item(first).is_none());
    assert_eq!(
        level.entities.player(b).unwrap().inventory.items[0],
        logs(64)
    );

    let second = spawn(&mut level, 4);
    track(&mut tracker, &level);
    for id in [a, b] {
        level.entities.player_mut(id).unwrap().inventory.items[0] = logs(61);
    }
    collect(&mut level, &tracker, None);
    assert!(level.entities.item(second).is_none());
    assert_eq!(level.entities.player(a).unwrap().stats.get(stat), 8);
    assert_eq!(level.entities.player(b).unwrap().stats.get(stat), 4);
    for sink in sinks {
        assert_eq!(
            *sink.0.lock().unwrap(),
            [
                packet(3, 1, 5),
                packet(3, 2, 1),
                packet(4, 1, 3),
                packet(4, 2, 3)
            ]
        );
    }
}
