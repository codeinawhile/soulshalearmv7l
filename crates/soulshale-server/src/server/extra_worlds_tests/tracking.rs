use super::*;
use soulshale_game::hooks::{Event, EventKind, GameHooks, HookWorld};
use soulshale_plugin_host::GlobalWorlds as _;

/// What the listener saw: the kind, the entity, whether the event's world has it, the flags,
/// the network id and the place.
type Seen = (EventKind, u128, bool, u32, i64, [f64; 3]);

/// Cancels every track event and records the track and untrack events.
#[derive(Default)]
struct Listener(Mutex<Vec<Seen>>);

impl GameHooks for Listener {
    fn wants(&self, kind: EventKind) -> bool {
        matches!(
            kind,
            EventKind::PlayerTrackEntity | EventKind::PlayerUntrackEntity
        )
    }

    fn event(&self, world: HookWorld<'_>, event: &mut Event) {
        let entities = world.level.map(|l| &*l.entities).or(world.entities);
        let readable = entities.is_some_and(|e| e.store.by_uuid(event.other).is_some());
        let seen = (
            event.kind,
            event.other,
            readable,
            event.flags,
            event.value,
            event.from.pos,
        );
        self.0.lock().unwrap().push(seen);
        if event.kind == EventKind::PlayerTrackEntity {
            event.cancelled = true;
        }
    }
}

/// Paper's track and untrack events come from the tracker (`PlayerTrackEntityEvent` in
/// `TrackedEntity.updatePlayer`, `PlayerUntrackEntityEvent` in `stopSeenByPlayer`): a summoned
/// zombie fires the track event once with the zombie in the event's world, also when a plugin
/// cancels it (the tracker keeps the player as its viewer); its removal fires the untrack
/// event marked as gone, with its last place.
#[test]
fn the_tracker_fires_track_and_untrack_of_a_removed_entity() {
    let (dir, mut server) = start("track-events", "");
    let listener = Arc::new(Listener::default());
    {
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        let level = worlds.world(0).unwrap().level_mut();
        level.set_hooks(listener.clone());
    }
    let uuid = 0x7721;
    let _inbound = server.join_unread("Watcher", uuid, None, 2);
    server.step_until_held(WorldId(0), uuid);
    server.run_console_command("summon minecraft:zombie 40.5 -60 0.5 {NoAI:1b}");
    server.step_once();
    // Into the watcher's chunk: the tracker checks an entity that moved to another chunk.
    server.run_console_command("tp @e[type=minecraft:zombie] 2.5 -60 0.5");
    for _ in 0..5 {
        server.step_once();
    }
    let (zombie, at) = {
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        let entities = worlds.world(0).unwrap().entities_mut();
        let id = entities
            .store
            .ids()
            .find(|&id| entities.mob(id).is_some())
            .unwrap();
        let e = entities.store.get(id).unwrap();
        let (zombie, pos, network_id) = (e.uuid(), e.pos(), i64::from(e.network_id().0));
        assert!(entities.remove_by_plugin(id));
        (zombie, (network_id, [pos.x, pos.y, pos.z]))
    };
    for _ in 0..2 {
        server.step_once();
    }
    let seen: Vec<Seen> = listener
        .0
        .lock()
        .unwrap()
        .iter()
        .filter(|s| s.1 == zombie)
        .copied()
        .collect();
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(
        (seen[0].0, seen[0].2, seen[0].4),
        (EventKind::PlayerTrackEntity, true, at.0)
    );
    assert_eq!(
        (seen[1].0, seen[1].2, seen[1].3, (seen[1].4, seen[1].5)),
        (EventKind::PlayerUntrackEntity, false, 1, at)
    );
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
