//! The lag, profile and memory reports as data for plugins (`soulshale.server`'s `report`).

use std::sync::Mutex;

use serde_json::{Value, json};
use soulshale_abi::server::report_kind;
use soulshale_abi::status;
use soulshale_base::ChunkPos;
use soulshale_platform::time::Duration;
use soulshale_plugin::{ErrorCode, event, server as sdk};
use soulshale_plugin_host::PluginTime;
use soulshale_plugin_host::api::{Caller, ServerGlobal};

use super::super::{Instant, WAIT, start};
use crate::diagnostics::{WorldMemory, WorldSnapshot};
use crate::profiler::{Finished, Kind, Phase, WorldProfile};

fn sample_world() -> WorldProfile {
    let mut world = WorldProfile::new(
        (0, Duration::ZERO),
        soulshale_world::chunks::Relights::default(),
    );
    world.begin_tick();
    world.add(Phase::Entities, Duration::from_millis(30));
    world.add(Phase::BlockEntities, Duration::from_millis(50));
    let zombie = soulshale_data::entity::EntityTypeId::by_name("minecraft:zombie").unwrap();
    let hopper = soulshale_data::registry::BLOCK_ENTITY_TYPE
        .id("minecraft:hopper")
        .unwrap();
    world.entities.by.insert(
        (zombie, ChunkPos::new(1, -2)),
        (Duration::from_millis(20), 4),
    );
    world.blocks.costs.insert(
        (
            soulshale_game::level::BlockCost::BlockEntity(hopper),
            ChunkPos::new(3, -5),
        ),
        (Duration::from_millis(40), 10),
    );
    world.blocks.spawning[soulshale_game::mob::Category::Ambient.index()] =
        (Duration::from_millis(2), 5);
    world.sync_loads = (2, Duration::from_millis(12));
    world.relights = soulshale_world::chunks::Relights {
        computed: 3,
        discarded: 1,
        time: Duration::from_millis(7),
    };
    world.waste.made_full = 5;
    world.waste.steps_skipped = 2;
    world.waste.loads_cancelled = 1;
    world.waste.done_unneeded = 3;
    world.waste.unloaded_unfinished = 4;
    world.waste.unloaded_unsent = 6;
    world.waste.reloaded = 7;
    world
}

fn sample_finished(server: &crate::server::Server, kind: Kind) -> Finished {
    Finished {
        number: 1,
        source: crate::commands::CommandSource::new(
            server.frame().shared(),
            crate::commands::SourceKind::Server,
            4,
            crate::world::WorldId(0),
            soulshale_base::Vec3::new(0.0, 0.0, 0.0),
            (0.0, 0.0),
            None,
        ),
        kind,
        wall: Duration::from_secs(2),
        ticks: 20,
        server: [
            Duration::from_millis(4),
            Duration::ZERO,
            Duration::from_millis(2),
        ],
        tick_time: Duration::from_millis(100),
        plugins: vec![PluginTime {
            name: "Example".into(),
            time: Duration::from_millis(5),
            calls: 7,
        }],
    }
}

/// What a plugin gets for `kind`: the report, or the code of the error.
fn report(server: &crate::server::Server, kind: u32) -> Result<Value, soulshale_abi::Status> {
    ServerGlobal::report(&server.services(), &Caller::server(), kind)
        .map(|json| serde_json::from_str(&json).unwrap())
        .map_err(|e| e.code)
}

#[test]
fn a_report_that_is_not_there_is_not_found() {
    let (_dir, server) = start("plugin-reports-empty", "");
    let code = |kind| report(&server, kind).unwrap_err();
    assert_eq!(code(report_kind::LAG), status::NOT_FOUND);
    assert_eq!(code(report_kind::PROFILE), status::NOT_FOUND);
    assert_eq!(code(99), status::INVALID_ARGUMENT);
}

#[test]
fn plugins_read_the_last_lag_and_profile_report() {
    let (dir, server) = start("plugin-reports-lag-profile", "");
    let worlds = vec![("minecraft:overworld".to_owned(), sample_world())];
    crate::commands::lag_finished(
        &server.global,
        &sample_finished(&server, Kind::Lag),
        &worlds,
    );
    crate::commands::profile_finished(
        &server.global,
        &dir.join("profiles"),
        &sample_finished(&server, Kind::Profile),
        &worlds,
    );

    let lag = report(&server, report_kind::LAG).unwrap();
    assert_eq!(lag["schema"], 1);
    assert_eq!(lag["kind"], "lag");
    assert_eq!(lag["ticks"], 20);
    assert!((lag["mspt"].as_f64().unwrap() - 5.0).abs() < 1e-9);
    assert!((lag["tps"].as_f64().unwrap() - 10.0).abs() < 1e-9);
    let top_chunk = &lag["rankings"]["chunks"][0];
    let place = json!({ "dimension": "minecraft:overworld", "x": 3, "z": -5 });
    assert_eq!(top_chunk["chunk"], place);
    assert_eq!(lag["rankings"]["entities"][0]["name"], "zombie");
    assert_eq!(
        lag["rankings"]["blocks"][0]["name"],
        "hopper (block entity)"
    );
    assert_eq!(lag["rankings"]["worlds"][0]["name"], "overworld");
    assert_eq!(lag["rankings"]["plugins"][0]["name"], "Example");
    assert_eq!(lag["rankings"]["plugins"][0]["count"], 7);

    let prof = report(&server, report_kind::PROFILE).unwrap();
    assert_eq!(prof["schema"], 1);
    assert_eq!(prof["kind"], "profile");
    assert_eq!(prof["ticks"], 20);
    assert!((prof["mspt"].as_f64().unwrap() - 5.0).abs() < 1e-9);
    assert!((prof["tps"].as_f64().unwrap() - 10.0).abs() < 1e-9);
    assert_eq!(prof["sync_loads"], json!({ "count": 2, "millis": 12 }));
    let relights = json!({ "computed": 3, "discarded": 1, "millis": 7 });
    assert_eq!(prof["relights"], relights);
    let waste = json!({
        "made_full": 5,
        "steps_skipped": 2,
        "loads_cancelled": 1,
        "done_unneeded": 3,
        "unloaded_unfinished": 4,
        "unloaded_unsent": 6,
        "reloaded": 7,
    });
    assert_eq!(prof["waste"], waste);
    assert_ne!(prof["phases"].as_array().unwrap().len(), 0);
    assert_ne!(prof["unattributed"].as_array().unwrap().len(), 0);
    assert_eq!(prof["spawning"][0]["name"], "ambient");
    assert_eq!(prof["entity_types"][0]["name"], "zombie");
    assert_eq!(prof["chunks"][0]["chunk"]["x"], 1);
    assert_eq!(prof["chunks"][0]["chunk"]["z"], -2);
    assert_eq!(prof["plugins"][0]["name"], "Example");
    assert_eq!(prof["block_work"][0]["name"], "hopper (block entity)");
}

#[test]
fn memory_json_has_the_parts_and_their_totals() {
    let mut facts = crate::commands::ServerFacts::for_test();
    facts.allocator = crate::budget::AllocatorMemory {
        active: Some(40 << 20),
        reserve: Some(4 << 20),
    };
    facts.net = Some(soulshale_net::NetMemory {
        connections: 2,
        buffers: 1 << 20,
        queued: 512,
    });
    let world = |dimension: &str, times: usize| WorldSnapshot {
        dimension: dimension.to_owned(),
        memory: Some(WorldMemory {
            chunks: times << 20,
            chunk_stored: 64 * times,
            entities: 32 * times,
            block_entities: 16 * times,
            packets: 8 * times,
            generation_state: 4 * times,
            generation: 2 * times,
            generation_jobs: times,
            generator: times == 2,
        }),
        ..WorldSnapshot::default()
    };
    let worlds = [world("minecraft:overworld", 1), world("a:b", 2)];
    let process = soulshale_platform::limits::ProcessStats {
        rss: Some(64 << 20),
        owned: Some(56 << 20),
        peak: Some(80 << 20),
        threads: Some(8),
        cpu_seconds: Some(1.0),
    };
    let json = crate::profiler::json::memory_json(77, &facts, &worlds, process, Some(8192));
    let mem: Value = serde_json::from_str(&json).unwrap();
    let parts = |times: u64| {
        json!({
            "chunks_bytes": times << 20,
            "chunk_stored_bytes": 64 * times,
            "entities_bytes": 32 * times,
            "block_entities_bytes": 16 * times,
            "chunk_packets_bytes": 8 * times,
            "generation_state_bytes": 4 * times,
            "generation_jobs_bytes": 2 * times,
            "generation_jobs": times,
            "generator_loaded": times > 1,
        })
    };
    let row = |dimension: &str, times| {
        let mut row = parts(times);
        row["dimension"] = json!(dimension);
        row
    };
    let history = crate::tick_rate::HISTORY * 8;
    let counted = (3 << 20) + 3 * 126 + history + (1 << 20);
    let expected = json!({
        "schema": 1,
        "kind": "memory",
        "uptime_millis": 77,
        "process_rss_bytes": 64 << 20,
        "process_peak_bytes": 80 << 20,
        "process_owned_bytes": 56 << 20,
        "memory_limit_bytes": 1 << 30,
        "huge_pages_bytes": 8192,
        "allocator_active_bytes": 40 << 20,
        "allocator_reserve_bytes": 4 << 20,
        "program_bytes": 8 << 20,
        "outside_heap_bytes": 12 << 20,
        "other_bytes": (40 << 20) - counted,
        "plugins": 3,
        "jvm": true,
        "tick_history_bytes": history,
        "network": { "connections": 2, "buffers_bytes": 1 << 20, "queued_bytes": 512 },
        "totals": parts(3),
        "worlds": [row("minecraft:overworld", 1), row("a:b", 2)],
    });
    assert_eq!(mem, expected);
}

/// The memory report once the server gathered it, from calls that never wait.
fn memory(
    server: &mut crate::server::Server,
    ask: impl Fn(&crate::server::Server) -> Option<Value>,
) -> Value {
    assert!(ask(server).is_none(), "nothing gathered yet");
    let deadline = Instant::now() + WAIT;
    loop {
        server.step_once();
        if let Some(report) = ask(server) {
            return report;
        }
        assert!(Instant::now() < deadline, "the report was gathered");
    }
}

#[test]
fn the_memory_report_covers_every_world() {
    let (_dir, mut server) = start("plugin-reports-memory", "");
    let mem = memory(&mut server, |server| {
        report(server, report_kind::MEMORY)
            .inspect_err(|code| assert_eq!(*code, status::NOT_FOUND))
            .ok()
    });
    assert_eq!(mem["schema"], 1);
    assert_eq!(mem["kind"], "memory");
    assert_eq!(mem["tick_history_bytes"], crate::tick_rate::HISTORY * 8);
    assert_eq!(mem["jvm"], false);
    let worlds = mem["worlds"].as_array().unwrap();
    assert_eq!(worlds.len(), server.loaded_worlds().len());
    assert_eq!(worlds[0]["dimension"], "minecraft:overworld");
    for key in ["chunks_bytes", "chunk_stored_bytes"] {
        let sum = worlds.iter().map(|w| w[key].as_u64().unwrap()).sum::<u64>();
        assert_eq!(mem["totals"][key], sum, "{key}");
    }
}

/// Asks for every report in `load`, where it holds the plugin's lock.
struct ReportReader;

impl soulshale_plugin::Plugin for ReportReader {
    fn load(_: &mut soulshale_plugin::Load<Self>) -> soulshale_plugin::Result<Self> {
        use soulshale_plugin::ErrorCode;
        use soulshale_plugin::server::report;
        let code = |kind| report(kind).unwrap_err().code();
        assert_eq!(code(report_kind::LAG), ErrorCode::NotFound);
        assert_eq!(code(report_kind::PROFILE), ErrorCode::NotFound);
        assert_eq!(code(report_kind::MEMORY), ErrorCode::NotFound);
        assert_eq!(code(99), ErrorCode::InvalidArgument);
        Ok(Self)
    }
}

extern "C" fn report_reader() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<ReportReader>>()
}

#[test]
fn a_plugin_reads_the_reports_in_a_callback_and_later() {
    if !super::own_process::is_own(
        module_path!(),
        "a_plugin_reads_the_reports_in_a_callback_and_later",
    ) {
        return;
    }
    let (dir, mut server) = start("plugin-reports-sdk", "");
    let manifest = "id = \"report-reader\"\nname = \"report-reader\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"report-reader\"\n";
    server
        .global
        .plugin
        .plugins
        .load_linked(manifest, report_reader)
        .expect("the plugin loads");
    let host = server.global.plugin.plugins.clone();
    host.enable_linked(
        "report-reader",
        &mut super::lent::LentWorlds::new(&mut server),
    );
    let read = |kind| -> Option<Value> {
        let json = soulshale_plugin::server::report(kind).ok()?;
        Some(serde_json::from_str(&json).unwrap())
    };
    let mem = memory(&mut server, |_| read(report_kind::MEMORY));
    assert_eq!(mem["kind"], "memory");
    let worlds = vec![("minecraft:overworld".to_owned(), sample_world())];
    let finished = sample_finished(&server, Kind::Lag);
    crate::commands::lag_finished(&server.global, &finished, &worlds);
    let lag = read(report_kind::LAG).unwrap();
    assert_eq!(lag["kind"], "lag");
    assert!(lag["uptime_millis"].as_u64() >= mem["uptime_millis"].as_u64());
    server.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

/// The measurements `REPORT_FINISH` told, and what the first one's handler started.
static ENDED: Mutex<Vec<(u32, u64)>> = Mutex::new(Vec::new());
static NEXT: Mutex<Option<soulshale_plugin::Result<u64>>> = Mutex::new(None);

struct Panel;

impl soulshale_plugin::Plugin for Panel {
    fn load(load: &mut soulshale_plugin::Load<Self>) -> soulshale_plugin::Result<Self> {
        load.on::<event::TickStart>().handle(|_, _, _| Ok(()))?;
        load.on::<event::ReportFinish>().handle(|_, _, e| {
            ENDED.lock().unwrap().push((e.kind(), e.number()));
            let mut next = NEXT.lock().unwrap();
            if next.is_none() {
                *next = Some(sdk::start_lag(Duration::from_millis(1)));
            }
            Ok(())
        })?;
        Ok(Self)
    }
}

extern "C" fn panel() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Panel>>()
}

/// Ticks until `count` measurements ended; the last one.
fn ended(server: &mut crate::server::Server, count: usize) -> (u32, u64) {
    let deadline = Instant::now() + WAIT;
    loop {
        server.step_once();
        let ended = ENDED.lock().unwrap();
        if ended.len() >= count {
            assert_eq!(ended.len(), count);
            return ended[count - 1];
        }
        drop(ended);
        assert!(Instant::now() < deadline, "the measurement ends");
    }
}

#[test]
fn a_plugin_measures_lag_and_hears_of_the_end() {
    if !super::own_process::is_own(module_path!(), "a_plugin_measures_lag_and_hears_of_the_end") {
        return;
    }
    let (dir, mut server) = start("plugin-start-lag", "");
    let manifest = "id = \"panel\"\nname = \"panel\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"panel\"\n";
    let host = server.global.plugin.plugins.clone();
    host.load_linked(manifest, panel).expect("the plugin loads");
    host.enable_linked("panel", &mut super::lent::LentWorlds::new(&mut server));
    drop(std::panic::take_hook());
    let code = |seconds| {
        let started = sdk::start_lag(Duration::from_secs(seconds));
        started.unwrap_err().code()
    };
    assert_eq!(code(0), ErrorCode::InvalidArgument);
    assert_eq!(code(301), ErrorCode::InvalidArgument);

    let first = sdk::start_lag(Duration::from_secs(1)).unwrap();
    assert_eq!(code(1), ErrorCode::Limit);
    assert_eq!(ended(&mut server, 1), (report_kind::LAG, first));
    // The handler already started the next one.
    let second = NEXT.lock().unwrap().clone().unwrap().unwrap();
    assert!(second > first);
    let lag = report(&server, report_kind::LAG).unwrap();
    assert_eq!(lag["number"], first);
    assert_eq!(lag["rankings"]["plugins"][0]["name"], "panel");
    assert_eq!(code(1), ErrorCode::Limit);
    assert_eq!(ended(&mut server, 2), (report_kind::LAG, second));

    server.run_console_command("soulshale profile 1");
    server.step_once();
    assert_eq!(code(1), ErrorCode::Limit);
    let (kind, third) = ended(&mut server, 3);
    assert_eq!(kind, report_kind::PROFILE);
    assert_eq!(report(&server, kind).unwrap()["number"], third);

    // A world that unloads drops its part, and the collecting ends without a report.
    let profiler = &server.global.diagnostics.stats.profiler;
    let source = sample_finished(&server, Kind::Lag).source;
    let lost = profiler.start(source, Kind::Lag, 0).unwrap();
    let laps = crate::profiler::ServerLaps {
        before: Duration::ZERO,
        worlds: Duration::ZERO,
        after: Duration::ZERO,
        total: Duration::ZERO,
    };
    assert!(profiler.server_tick(laps).is_some());
    assert_eq!(code(1), ErrorCode::Limit);
    let collecting = crate::server::measuring::Collecting {
        global: std::sync::Arc::clone(&server.global),
        handle: server.handle(),
        kind: Kind::Lag,
        number: lost,
    };
    let unrun = move |_: Vec<()>| drop(collecting);
    drop(unrun);
    assert_eq!(ended(&mut server, 4), (report_kind::LAG, lost));
    assert_eq!(report(&server, report_kind::LAG).unwrap()["number"], second);
    assert!(sdk::start_lag(Duration::from_secs(1)).is_ok());
    server.shutdown();
    let _ = std::fs::remove_dir_all(&dir);

    let blocked = "[commands]\nblocked = [\"soulshale lag\"]\n";
    let (_dir, server) = start("plugin-start-lag-blocked", blocked);
    let refused = ServerGlobal::start_lag(&server.services(), &Caller::server(), 5);
    assert_eq!(refused.unwrap_err().code, status::DENIED);
}
