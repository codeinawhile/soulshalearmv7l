use super::*;

/// Vanilla runs console input after the levels ticked (`tickConnection`): the tick ends with the
/// rain time `weather rain` gave, the weather cycle counts it down only from the next tick on.
#[test]
fn console_commands_run_after_the_worlds_ticked() {
    let (dir, mut server) = start("console-after-worlds", "");
    server.step_once();
    server.handle().console("weather rain 100".to_owned());
    server.step_once();
    let rain_time = |server: &Server| server.global.world.level.weather().rain_time;
    assert_eq!(
        rain_time(&server),
        100,
        "the weather cycle counted down in the command's tick"
    );
    server.step_once();
    assert_eq!(rain_time(&server), 99);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// #517: a console command that came in while the server started runs in the first tick, like
/// Vanilla's console input in its first tick: `tick freeze` typed at once stops the game from the
/// second tick on (the first already runs; it decided so when it began).
#[test]
fn console_input_from_the_start_runs_in_the_first_tick() {
    let (dir, mut server) = start("startup-console", "");
    let time = server.global.world.level.game_time();
    server.handle().console("tick freeze".to_owned());
    server.take_startup_messages();
    server.tick_server();
    assert!(server.global.ticking.tick_rate().is_frozen());
    server.tick_server();
    assert_eq!(
        server.global.world.level.game_time(),
        time + 1,
        "only the first tick runs"
    );
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
