//! The time plugins have left in the tick and how long the ticks of a world take, over real ticks in
//! both tick modes.

use super::resting_worlds::step_until;
use super::travel::on;
use super::*;
use soulshale_plugin_host::ServerHost;

fn asks_over_ticks(name: &str, toml: &str) {
    let (dir, mut server) = start(name, toml);
    let services = server.services();
    let world = services.current_handle(0).expect("the overworld");
    let clock = server.global.ticking.clock;
    // Plugins that are enabled at the start ask before the first tick.
    assert_eq!(services.tick_time_left(world, false), Ok(0));
    let length = 50_000_000;
    for _ in 0..3 {
        let now = clock.now();
        server.next_tick = now + length;
        let ticking = &server.global.ticking;
        ticking.tick_left.schedule(server.next_tick, length, now);
        server.tick_server();
    }
    // The world phase and the overworld's own tick were measured.
    let overworld = server.global.world.dimensions.tick_left(WorldId(0));
    assert!(overworld.expect("the overworld").whole() > 0);
    // Between ticks: until the next one is due.
    server.global.ticking.tick_left.schedule(u64::MAX, 0, 0);
    let left = services.tick_time_left(world, false).expect("an answer");
    assert!(left > u64::MAX / 2, "{left}");
    server.global.ticking.tick_left.schedule(clock.now(), 0, 0);
    assert_eq!(services.tick_time_left(world, false), Ok(0));
    // A callback without a world on another thread is not the global owner's.
    let elsewhere = std::sync::OnceLock::new();
    std::thread::scope(|s| {
        s.spawn(|| elsewhere.set(services.tick_time_left(world, false)));
    });
    assert_eq!(elsewhere.get(), Some(&Err(status::WRONG_OWNER)));
    let gone = WorldHandle {
        generation: world.generation + 1,
        ..world
    };
    assert_eq!(services.tick_time_left(gone, true), Err(status::NOT_FOUND));
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn plugins_ask_for_the_time_left_with_sequential_worlds() {
    asks_over_ticks("time-left", "");
}

#[test]
fn plugins_ask_for_the_time_left_with_parallel_worlds() {
    asks_over_ticks(
        "time-left-parallel",
        "[performance.tick]\nparallel-dimensions = true\n",
    );
}

/// Each world's own ticks count, a world at rest or not loaded has none, and nobody waits for a
/// world that ticks.
#[test]
fn plugins_ask_how_long_the_ticks_of_a_world_take() {
    for parallel in [false, true] {
        let toml = format!(
            "[performance.tick]\nparallel-dimensions = {parallel}\n\n\
             [extra-worlds.rest]\ngenerator = \"void\"\n"
        );
        let (dir, mut server) = start(&format!("tick-time-{parallel}"), &toml);
        let services = server.services();
        let id = server.global.world.dimensions.world("minecraft:rest");
        let id = id.expect("the extra world");
        let world = |id: WorldId| services.current_handle(id.0.into()).expect("a world");
        let time = |world| {
            let time = services.tick_time(&Caller::server(), world);
            time.map_err(|e| e.code)
        };
        step_until(&mut server, "never at rest", |server| {
            on(server, id, |w| w.is_resting())
        });
        let rest = world(id);
        assert!(time(world(WorldId(0))).is_ok_and(|millis| millis > 0.0));
        assert_eq!(time(rest), Ok(0.0));

        let chunk = soulshale_base::ChunkPos::new(3, 3);
        let ticket = on(&mut server, id, move |w| {
            w.level_mut().chunks.add_ticket(chunk, 31)
        });
        // The short ticks end with the next whole one at the latest.
        for _ in 0..25 {
            server.step_once();
        }
        let awake = time(rest).expect("a loaded world");
        assert!(awake > 0.0);
        // Another thread asks while the world is taken, as in its tick.
        let asked = std::sync::OnceLock::new();
        on(&mut server, id, |_| {
            std::thread::scope(|s| {
                s.spawn(|| asked.set(time(rest)));
            });
        });
        assert_eq!(asked.get(), Some(&Ok(awake)));

        on(&mut server, id, move |w| {
            w.level_mut().chunks.remove_ticket(ticket);
        });
        step_until(&mut server, "at rest again", |server| {
            on(server, id, |w| w.is_resting())
        });
        assert_eq!(time(rest), Ok(0.0));
        server.unload_later(id, false);
        server.step_until_unloaded(id);
        assert_eq!(time(rest), Err(status::NOT_FOUND));
        server.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}
