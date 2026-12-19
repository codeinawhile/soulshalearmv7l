use super::*;
use soulshale_plugin_host::GlobalWorlds as _;

/// A player's kill of a mob outside the tick (a plugin's `damage(amount, source)`) awards
/// `MOB_KILLS` and `ENTITY_KILLED` once inside the call: neither again with the world's next
/// ticks, nor missing.
#[test]
fn a_kill_outside_the_tick_awards_the_killer_once_at_once() {
    use soulshale_game::stats::{Stat, StatType};

    let (dir, mut server) = start("kill-stats", "");
    let uuid = 0x7711;
    let _inbound = server.join_unread("Killer", uuid, None, 2);
    server.step_until_held(WorldId(0), uuid);
    let killed = Stat::of(StatType::Killed, soulshale_data::entity::ids::ZOMBIE.0);
    let mob_kills = Stat::by_criteria_name("minecraft.custom:minecraft.mob_kills").unwrap();
    let stats = |server: &mut Server| {
        let mut worlds = lent::LentWorlds::new(server);
        worlds.lend();
        let entities = worlds.world(0).unwrap().entities();
        let id = entities.player_by_uuid(uuid).unwrap();
        let s = &entities.player(id).unwrap().stats;
        (s.get(killed), s.get(mob_kills))
    };
    server.run_console_command("execute at Killer run summon minecraft:zombie ~ ~ ~ {NoAI:1b}");
    assert_eq!(stats(&mut server), (0, 0));
    {
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        let world = worlds.world(0).unwrap();
        let dimension = world.dimension().to_owned();
        let (level, frame) = world.level_and_frame();
        let player = level.entities.player_by_uuid(uuid).unwrap();
        let zombie = level
            .entities
            .store
            .ids()
            .find(|&id| level.entities.mob(id).is_some())
            .unwrap();
        let kind = frame.global.world.level.damage_types.generic;
        let source = soulshale_game::survival::DamageSource {
            cause: Some(player),
            direct: Some(player),
            ..soulshale_game::survival::DamageSource::of(kind)
        };
        assert!(soulshale_command_exec::hurt_any(
            level, &**frame, &dimension, zombie, source, 1.0e9
        ));
        assert!(level.entities.mob(zombie).is_some_and(|m| m.dead));
    }
    assert_eq!(stats(&mut server), (1, 1));
    for _ in 0..3 {
        server.step_once();
    }
    assert_eq!(stats(&mut server), (1, 1));
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
