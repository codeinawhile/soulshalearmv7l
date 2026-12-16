//! The scenario world's preparation, against the recorder's.

#![allow(
    clippy::unwrap_used,
    reason = "tests may unwrap, index and do unchecked arithmetic on the values they build"
)]

use soulshale_world::entity::NetworkId;

use super::ServerWorld;
use crate::scenario::Scenario;

#[test]
fn recorded_nether_generates_on_first_visit() {
    use crate::world::ScenarioWorld;
    use soulshale_base::BlockPos;

    let dir = std::env::temp_dir().join(format!("recorded-nether-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("region")).unwrap();
    std::fs::create_dir_all(dir.join("nether/region")).unwrap();
    let json = serde_json::json!({
        "world": {"seed": 1, "snapshot": dir, "dimensions": { "minecraft:the_nether": dir.join("nether") }},
        "region": [[0, 60, 0], [1, 61, 1]], "ticks": 1, "dimensions": true,
        "views": [{"dimension": super::NETHER, "region": [[0, 70, 0], [1, 71, 1]]}],
        "entities": [{"name": "p", "type": "minecraft:player", "dimension": super::NETHER, "pos": [0.5, 70.0, 0.5]}]
    });
    let scenario = Scenario::parse("recorded_nether", &json.to_string()).unwrap();
    let mut world = ServerWorld::new(&scenario.world).unwrap();
    let roof = BlockPos::new(0, 127, 0);
    world.select_dimension(super::NETHER).unwrap();
    assert!(!world.level().forced.contains(roof.chunk()));
    assert!(!world.pending_nether.as_ref().unwrap().tickets.is_empty());
    world.select_dimension(super::OVERWORLD).unwrap();
    world
        .add_entities(&scenario.entities, scenario.entity_seed)
        .unwrap();
    world.step();
    world.select_dimension(super::NETHER).unwrap();
    assert!(world.pending_nether.is_none());
    assert!(world.level().forced.contains(roof.chunk()));
    assert!(world.is_loaded(roof));
    assert_eq!(
        world.block(roof).block(),
        super::BlockId::by_name("minecraft:bedrock").unwrap()
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// A snapshot's world without its entities starts empty and with the entity ids from 1, like
/// the recorder's: what chunk generation spawned (a mineshaft's chest minecart) goes without
/// dropping its loot and gives its id back. An id taken there shifted the four-tick rhythm of
/// every resting item (`(tickCount + id) % 4`).
#[test]
fn generated_entities_give_their_ids_back() {
    let snapshot = std::env::temp_dir().join(format!(
        "soulshale-generated-entity-ids-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(snapshot.join("region")).unwrap();
    let json = format!(
        r#"{{"world": {{"seed": 1, "snapshot": {}}}, "region": [[0, 60, 0], [15, 70, 15]],
            "ticks": 1, "dimensions": true}}"#,
        serde_json::to_string(&snapshot.display().to_string()).unwrap()
    );
    let scenario = Scenario::parse("generated_entity_ids", &json).unwrap();
    let mut world = ServerWorld::new(&scenario.world).unwrap();
    // As generated: a chest minecart with its loot table.
    world.server.command(
        "summon minecraft:chest_minecart 8 100 8 \
         {LootTable: \"minecraft:chests/abandoned_mineshaft\", NoGravity: 1b}",
    );
    let selected = world.selected;
    assert_eq!(
        world
            .server
            .world(selected)
            .level_mut()
            .entities
            .store
            .len(),
        1
    );
    world.restart_entity_ids(&scenario.world);
    world.server.step();
    let level = world.server.world(selected).level_mut();
    assert_eq!(
        level.entities.store.len(),
        0,
        "nothing left, no loot dropped"
    );
    assert_eq!(level.network_ids().next(), NetworkId(1));
    std::fs::remove_dir_all(&snapshot).unwrap();
}

#[test]
fn respawn_settles_snapshot_chunks_before_scheduled_ticks() {
    use crate::world::ScenarioWorld;
    use soulshale_base::BlockPos;
    use soulshale_data::block::{BlockState, ids};
    use soulshale_protocol::packets::play::serverbound::{ClientCommand, ClientCommandAction};
    use soulshale_protocol::sets::ServerboundPlay;

    let snapshot = std::env::temp_dir().join(format!("soulshale-respawn-{}", std::process::id()));
    std::fs::create_dir_all(snapshot.join("region")).unwrap();
    let json = serde_json::json!({
        "world": {"seed": 1, "snapshot": snapshot},
        "region": [[0, 60, 0], [15, 70, 15]], "dimensions": true, "ticks": 3,
        "rules": {"respawn_radius": "0"},
        "entities": [{"name": "player", "type": "minecraft:player", "client": true,
                      "pos": [8.5, 120.0, 8.5], "rot": [0, 0]}]
    });
    let scenario = Scenario::parse("respawn_ticks", &json.to_string()).unwrap();
    let mut world = ServerWorld::new(&scenario.world).unwrap();
    world.add_entities(&scenario.entities, 1).unwrap();
    world.client_begin().unwrap();
    world.client_end().unwrap();
    world.step();

    // Chunk (4, 0) is loaded but starts ticking only when the player respawns in (1, 0).
    let pos = BlockPos::new(64, 200, 8);
    world.server.command("setworldspawn 24 120 8");
    world.server.command("setblock 64 200 8 sand");
    world.server.command("kill player");
    world.step();
    assert!(!world.level().is_block_ticking(pos.chunk()));
    assert!(world.level().chunks.has_block_tick(pos, ids::SAND.0));

    world
        .send_packet(
            "player",
            ServerboundPlay::ClientCommand(ClientCommand {
                action: ClientCommandAction::PerformRespawn,
            }),
        )
        .unwrap();
    world.client_end().unwrap();
    world.step();
    assert_eq!(world.level().block(pos), BlockState::AIR);
    std::fs::remove_dir_all(&snapshot).unwrap();
}
