use super::*;
use soulshale_plugin_host::{FakePlayer, GlobalWorlds};

/// `soulshale.fakeplayers`: a placed player is online and in its world when the call returns
/// (Paper's `placeNewPlayer`), a second one with its UUID is refused, a client that logs in with
/// its UUID kicks it (the duplicate path) and joins after it left and was saved, so the UUID
/// never has two players or two live copies of its data, and `remove` lets one quit at once.
#[test]
fn placed_players_are_online_at_once_and_never_doubled() {
    let (dir, mut server) = start("fake-players", "");
    let services = server.services();
    let mut at = to(&services, WorldId(0));
    at.pos.y = 95.0;
    let uuid = 0xfa_4e;
    let fake = |name| FakePlayer {
        id: uuid,
        name,
        properties: "",
        at: &at,
        view_distance: 2,
    };
    {
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        worlds.place_fake(&fake("Bot")).unwrap();
        assert_eq!(worlds.entity_world(uuid), Some(0));
        assert_eq!(worlds.place_fake(&fake("Bot")), Err(status::DENIED));
    }
    assert!(
        server
            .global
            .roster
            .players
            .contains(crate::player_list::Uuid(uuid))
    );
    assert!(server.holds_player(WorldId(0), uuid));
    server.step_once();
    assert!(
        server.holds_player(WorldId(0), uuid),
        "it stays without a client"
    );

    // `accept_joins` of a client with the same UUID: the older session is kicked first.
    let (sink, _) = server
        .global
        .roster
        .players
        .connection(crate::player_list::Uuid(uuid))
        .unwrap();
    sink.kick(soulshale_protocol::text::Component::text("duplicate"));
    for _ in 0..3 {
        server.step_once();
    }
    assert!(
        !server
            .global
            .roster
            .players
            .contains(crate::player_list::Uuid(uuid))
    );
    assert!(!server.holds_player(WorldId(0), uuid));
    assert!(
        server.player_store.load(uuid).unwrap().is_some(),
        "saved on leaving"
    );
    let _inbound = server.join_unread("Bot", uuid, None, 2);
    server.step_until_held(WorldId(0), uuid);
    let count = server
        .global
        .roster
        .players
        .snapshot()
        .iter()
        .filter(|p| p.uuid.0 == uuid)
        .count();
    assert_eq!(count, 1);
    {
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        // The client's player is no placed one.
        assert_eq!(worlds.remove_fake(uuid), Err(status::NOT_FOUND));
        let other = 0xfa_4f;
        worlds
            .place_fake(&FakePlayer {
                id: other,
                ..fake("Bot2")
            })
            .unwrap();
        worlds.remove_fake(other).unwrap();
        assert_eq!(worlds.entity_world(other), None);
    }
    assert!(
        !server
            .global
            .roster
            .players
            .contains(crate::player_list::Uuid(0xfa_4f))
    );
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// A placed player's knockback reaches the plugin that holds it (`take_packet`), as on Paper
/// its connection gets the `set_entity_motion` of its own entity; other packets stay dropped.
#[test]
fn placed_players_keep_the_motion_of_their_hits() {
    use soulshale_world::entity::EntityFlags;
    let (dir, mut server) = start("fake-player-motion", "");
    let services = server.services();
    let mut at = to(&services, WorldId(0));
    at.pos.y = 95.0;
    let uuid = 0xfa_50;
    let push = soulshale_base::Vec3::new(-0.4, 0.4, 0.0);
    {
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        worlds
            .place_fake(&FakePlayer {
                id: uuid,
                name: "Bot",
                properties: "",
                at: &at,
                view_distance: 2,
            })
            .unwrap();
        while worlds.take_fake_packet(uuid).unwrap().is_some() {}
        // A hit's knockback (`hurtMarked`), sent by the tracker.
        let entities = worlds.world(0).unwrap().entities_mut();
        let id = entities
            .store
            .ids()
            .find(|&id| entities.store.get(id).is_some_and(|e| e.uuid() == uuid))
            .unwrap();
        let mut e = entities.store.get_mut(id).unwrap();
        e.set_velocity(push);
        e.set_flags(EntityFlags::HURT_MARKED, true);
    }
    server.step_once();
    let mut worlds = lent::LentWorlds::new(&mut server);
    worlds.lend();
    let mut pushed = false;
    while let Some(body) = worlds.take_fake_packet(uuid).unwrap() {
        let packet = soulshale_protocol::sets::ClientboundPlay::decode(&body).unwrap();
        let soulshale_protocol::sets::ClientboundPlay::SetEntityMotion(motion) = packet else {
            panic!("only the player's motion is kept: {packet:?}");
        };
        pushed |= (motion.movement.0.x - push.x).abs() < 1.0e-3;
    }
    assert!(pushed, "the hit's motion is kept");
    assert_eq!(worlds.take_fake_packet(0xfa_51), Err(status::NOT_FOUND));
    drop(worlds);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
