//! What `/tp` keeps of an entity on its way into another world, and the attacker of
//! `/loot ... kill` in another world than its victim.

use soulshale_base::Vec3;

use super::*;

/// Runs `line` in the overworld: with every world at hand, or with none.
fn run(server: &mut Server, line: &str, alone: bool) {
    if alone {
        let global = Arc::clone(&server.global);
        let mut worlds = lent::LentWorlds::new(server);
        worlds.lend();
        run_alone(&mut worlds, &global, line);
    } else {
        console(server, line);
    }
    settle(server);
    // What the last command moved arrives in the ticks after it.
    for _ in 0..5 {
        server.step_once();
    }
}

/// Sets the motion of the entities besides players of `world`.
fn push(server: &mut Server, world: WorldId, motion: Vec3) {
    on(server, world, |w| {
        let entities = w.entities_mut();
        let ids: Vec<_> = entities.store.ids().collect();
        for id in ids {
            if entities.player(id).is_none() {
                entities.store.get_mut(id).unwrap().set_velocity(motion);
            }
        }
    });
}

/// The motion of each entity besides players in `world`.
fn motions(server: &mut Server, world: WorldId) -> Vec<Vec3> {
    on(server, world, |w| {
        let entities = w.entities();
        let others = entities
            .store
            .ids()
            .filter(|&id| entities.player(id).is_none());
        others
            .map(|id| entities.store.get(id).unwrap().velocity())
            .collect()
    })
}

fn across(name: &str, parallel: bool) {
    let (dir, mut server, _inbound) = start_cases(name, parallel);
    let motion = Vec3::new(0.25, 0.5, -0.75);
    for alone in [false, true] {
        reset(&mut server);
        // A marker keeps its motion: nothing moves it.
        console(
            &mut server,
            "execute in minecraft:the_nether run summon minecraft:marker 4 102 0 {Tags:[\"m\"]}",
        );
        for (to, kept) in [
            ("~ ~ ~", motion),
            ("2 110 ~", Vec3::new(0.0, 0.0, -0.75)),
            ("2 110 0", Vec3::ZERO),
        ] {
            push(&mut server, FAR, motion);
            let there = "execute in minecraft:the_nether as @e[tag=m] in minecraft:overworld";
            run(&mut server, &format!("{there} run tp {to}"), alone);
            assert_eq!(motions(&mut server, HOME), [kept], "{name}: {to}, {alone}");
            assert_eq!(motions(&mut server, FAR), [], "{name}: {to}, {alone}");
            let back = "execute in minecraft:the_nether run tp @e[tag=m] 4 102 0";
            run(&mut server, back, false);
        }
        console(&mut server, "kill @e[tag=m]");

        // The player at home kills a pig in the Nether.
        console(
            &mut server,
            "execute in minecraft:the_nether run summon minecraft:pig 4 102 0 {Tags:[\"p\"],NoAI:1b,NoGravity:1b}",
        );
        for (by, more) in [("as Visitor ", &["far chest: 1 apple"][..]), ("", &[])] {
            reset(&mut server);
            let line = format!(
                "execute {by}in minecraft:the_nether run loot insert 0 101 0 kill @e[type=pig,limit=1]"
            );
            run(&mut server, &line, alone);
            assert_eq!(state(&mut server), expected(&[], more), "{line}, {alone}");
        }
        console(&mut server, "kill @e[tag=p]");
        for _ in 0..25 {
            server.step_once();
        }
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn motion_and_killers_with_worlds_in_turn_reach_the_other_world() {
    across("attackers-sequential", false);
}

#[test]
fn motion_and_killers_with_worlds_side_by_side_reach_the_other_world() {
    across("attackers-parallel", true);
}
