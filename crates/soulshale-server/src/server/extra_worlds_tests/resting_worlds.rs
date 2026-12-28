//! Worlds with nobody and nothing in them take short ticks.

use super::travel::on;
use super::*;
use soulshale_base::random::LegacyRandom;
use soulshale_data::names::world_clock::OVERWORLD;
use soulshale_game::survival::Clock;

fn step(server: &mut Server, awake: WorldId, ticks: usize) {
    for _ in 0..ticks {
        on(server, awake, crate::world::ServerWorld::wake);
        server.step_once();
    }
}

pub(super) fn step_until(
    server: &mut Server,
    what: &str,
    mut done: impl FnMut(&mut Server) -> bool,
) {
    let deadline = Instant::now() + WAIT;
    while !done(server) {
        assert!(Instant::now() < deadline, "{what}");
        server.step_once();
        // Room for the compute workers: ticks go before them, and with next to no pause between
        // the ticks the saves a world waits for take minutes on a busy machine.
        soulshale_platform::thread::sleep(Duration::from_millis(20));
    }
}

/// The short ticks move everything the whole ticks of an empty world move, the weather with its
/// random numbers included, and a world whose chunks something needs takes whole ticks again.
#[test]
fn short_ticks_move_the_clocks_as_whole_ticks_do() {
    for parallel in [false, true] {
        let toml = format!(
            "[performance.tick]\nparallel-dimensions = {parallel}\n\n\
             [performance.chunks]\nunload-delay = 1\n\n\
             [worlds]\nseparate-values = true\n\n\
             [extra-worlds.rest]\ngenerator = \"void\"\nseed = 7\n\n\
             [extra-worlds.awake]\ngenerator = \"void\"\nseed = 7\n"
        );
        let (dir, mut server) = start(&format!("resting-{parallel}"), &toml);
        let world = |server: &Server, name| server.global.world.dimensions.world(name).unwrap();
        let rest = world(&server, "minecraft:rest");
        let awake = world(&server, "minecraft:awake");
        let resting = |server: &mut Server| on(server, rest, |w| w.is_resting());
        step_until(&mut server, "never at rest", |server| {
            resting(server) && on(server, awake, |w| w.is_resting())
        });
        for id in [rest, awake] {
            on(&mut server, id, |w| {
                *w.level_mut().entity_parts().2 = LegacyRandom::new(5);
                let values = Arc::clone(&w.level().values);
                values.clocks().clocks = vec![Clock::new(OVERWORLD.to_owned())];
                let mut weather = values.weather();
                weather.rain_time = 7;
                weather.thunder_time = 11;
            });
        }
        let clocks = |server: &mut Server| {
            [rest, awake].map(|id| on(server, id, crate::world::ServerWorld::clocks))
        };
        let before = clocks(&mut server);
        // More than one round of short ticks, past the changes of the weather.
        step(&mut server, awake, 45);
        let after = clocks(&mut server);
        let raining = on(&mut server, awake, |w| w.level().values.weather().clone());
        assert!(raining.raining && raining.thundering);
        let [short, whole] = &after;
        assert_eq!(short.1, whole.1, "parallel {parallel}");
        for (before, after) in before.iter().zip(&after) {
            assert_eq!(after.0, before.0.map(|count| count + 45));
        }

        let chunk = soulshale_base::ChunkPos::new(3, 3);
        let ticket = on(&mut server, rest, move |w| {
            assert!(w.is_resting());
            w.level_mut().chunks.add_ticket(chunk, 31)
        });
        step_until(&mut server, "the chunk never loaded", |server| {
            on(server, rest, move |w| {
                w.level().chunks.is_loaded_full(chunk)
            })
        });
        server.step_once();
        assert!(!resting(&mut server));
        on(&mut server, rest, move |w| {
            w.level_mut().chunks.remove_ticket(ticket);
        });
        step_until(&mut server, "at rest again", |server| resting(server));
        server.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}

// Here because the list of `extra_worlds_tests.rs` is full.
#[path = "broken_logins.rs"]
mod broken_logins;

// Here because the list of `extra_worlds_tests.rs` is full.
#[path = "chunk_holds.rs"]
mod chunk_holds;
