/// The readings start with the first call and need no tick, so they go on in a paused server.
#[test]
#[cfg(target_os = "linux")]
fn plugins_read_the_memory_and_cpu_use() {
    use soulshale_plugin_host::api::{Caller, ServerGlobal as _};
    let dir = std::env::temp_dir().join("soulshale-no-server-folder");
    let config = soulshale_config::Config::peek(&dir).expect("the defaults");
    let constants = super::Constants::new(
        &config,
        soulshale_platform::time::now(),
        soulshale_game::effect::limits::AttributeLimits::default(),
        super::English::default(),
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let read = loop {
        let read = constants.resources(&Caller::server()).unwrap();
        if read.cpu_used >= 0.0 {
            break read;
        }
        assert!(std::time::Instant::now() < deadline, "{read:?}");
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    assert!(read.memory_used > 1 << 20, "{read:?}");
    assert!(
        read.memory_limit == -1 || read.memory_limit > 1 << 20,
        "{read:?}"
    );
    assert!(read.cpu_cores > 0.0, "{read:?}");
}

/// A plugin's `load` asks before the table is there and gets its text; a load that panics leaves
/// an empty table instead of a plugin that waits for ever.
#[test]
fn a_text_asked_for_early_waits_for_the_table() {
    use soulshale_protocol::text::Language;
    let thread = || soulshale_platform::thread::named("English texts".to_owned());
    let table = || Language::from_iter([("a.key".to_owned(), "%s of it".to_owned())]);
    let english = super::English::default();
    let early = english.clone();
    let asked = thread().spawn(move || early.wait().get("a.key").map(str::to_owned));
    let asked = asked.expect("a thread");
    assert_eq!(english.load_with(|| (7, table())), 7);
    assert_eq!(asked.join().unwrap().as_deref(), Some("%s of it"));

    let broken = super::English::default();
    let loading = broken.clone();
    let load = move || loading.load_with(|| -> ((), Language) { panic!("no data") });
    let loading = thread().spawn(load).expect("a thread");
    assert!(loading.join().is_err());
    assert!(broken.wait().is_empty());
}
