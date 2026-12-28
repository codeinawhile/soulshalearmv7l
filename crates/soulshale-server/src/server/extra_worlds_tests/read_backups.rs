//! A plugin reads chunks out of a backup (`soulshale.backups`) with the SDK.

use std::sync::Mutex;
use std::sync::mpsc;

use soulshale_abi::backups::backup_limits;
use soulshale_abi::status;
use soulshale_plugin::backups::{self, BackupFormat, OpenBackup};
use soulshale_plugin::nbt::Compound;
use soulshale_plugin::{Command, ErrorCode, Load, Plugin, Result, scheduler};
use soulshale_plugin_bridge::{BackupPorts, ChunkPart};
use soulshale_storage::backup::ReadError;

use super::*;

/// What `backups::list` answered inside the command.
static IN_COMMAND: Mutex<Option<ErrorCode>> = Mutex::new(None);

struct Reader;

impl Plugin for Reader {
    fn load(load: &mut Load<Self>) -> Result<Self> {
        load.command(Command::literal("reader").executes(|_, _, _| {
            *IN_COMMAND.lock().unwrap() = backups::list().err().map(|e| e.code());
            Ok(1)
        }))?;
        Ok(Self)
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Reader>>()
}

/// Runs `f` as a task of the plugin.
fn task<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    scheduler::run_concurrent(move || tx.send(f()).unwrap()).unwrap();
    rx.recv_timeout(WAIT).expect("the task ends")
}

fn code<T>(result: Result<T>) -> Option<ErrorCode> {
    result.err().map(|e| e.code())
}

fn back_up(server: &mut Server) {
    assert!(server.start_backup(None).is_ok());
    let deadline = Instant::now() + WAIT;
    while server.backup_running() {
        assert!(Instant::now() < deadline, "the backup ends");
        server.step_once();
    }
}

#[test]
fn a_plugin_reads_chunks_of_a_backup() {
    let name = "a_plugin_reads_chunks_of_a_backup";
    if !own_process::is_own(module_path!(), name) {
        return;
    }
    let (dir, mut server) = start("read-backups", "backup.keep = 1\n");
    let host = server.global.plugin.plugins.clone();
    let manifest = "id = \"reader\"\nname = \"reader\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"reader\"\n";
    host.load_linked(manifest, entry).expect("the plugin loads");
    host.enable_linked("reader", &mut lent::LentWorlds::new(&mut server));
    // The SDK's hook logs panics in the plugin's name: this test's own would not be seen.
    drop(std::panic::take_hook());

    assert_eq!(task(backups::list).unwrap(), []);
    server.run_console_command("forceload add 0 0");
    server.run_console_command("summon minecraft:armor_stand 8 200 8 {NoGravity:1b}");
    for _ in 0..5 {
        server.step_once();
    }
    back_up(&mut server);
    server.run_console_command("reader");
    assert_eq!(
        IN_COMMAND.lock().unwrap().take(),
        Some(ErrorCode::WrongOwner)
    );

    let (first, open) = task(|| {
        let first = backups::list().unwrap().remove(0);
        let open = first.open().unwrap();
        (first, open)
    });
    assert_eq!(
        (first.label, first.format),
        (None, BackupFormat::Incremental)
    );
    let open: OpenBackup = task(move || {
        let overworld = "minecraft:overworld";
        let chunk = open.chunk_nbt(overworld, 0, 0).unwrap().unwrap();
        let chunk = Compound::from_bytes(&chunk).unwrap();
        assert_eq!(chunk.get("xPos").unwrap().as_i64(), Some(0));
        assert_ne!(chunk.get("sections").unwrap().as_list().unwrap(), []);
        let entities = open.entities_nbt(overworld, 0, 0).unwrap().unwrap();
        let entities = Compound::from_bytes(&entities).unwrap();
        let stand = &entities.get("Entities").unwrap().as_list().unwrap()[0];
        let id = stand.as_compound().unwrap().get("id").unwrap();
        assert_eq!(id.as_str(), Some("minecraft:armor_stand"));
        assert_eq!(open.chunk_nbt(overworld, 500, 500).unwrap(), None);
        let unknown = open.chunk_nbt("minecraft:nowhere", 0, 0);
        assert_eq!(code(unknown), Some(ErrorCode::NotLoaded));
        assert_eq!(open.has_world(overworld), Ok(true));
        open
    });

    // The rotation leaves it, and it goes on.
    back_up(&mut server);
    let (more, listed) = task(|| {
        let listed = backups::list().unwrap();
        for id in ["../world", "world/level.dat", ""] {
            assert_eq!(code(backups::open(id)), Some(ErrorCode::NotFound), "{id}");
        }
        let more: Vec<_> = (1..backup_limits::OPEN)
            .map(|_| listed[0].open().unwrap())
            .collect();
        assert_eq!(code(listed[0].open()), Some(ErrorCode::Limit));
        (more, listed)
    });
    assert_eq!(listed.len(), 2, "both are there");
    assert_eq!(listed[1].id, first.id);

    // Forgotten ones are closed.
    let frame = Arc::clone(&server.frame);
    let state = &frame.operator.backups.open;
    let now = soulshale_platform::time::now();
    let idle = u64::from(backup_limits::IDLE_SECONDS);
    state.close_idle(now + Duration::from_secs(idle / 2));
    let open = task(move || {
        assert!(open.chunk_nbt("minecraft:overworld", 0, 0).is_ok());
        open
    });
    state.close_idle(now + Duration::from_secs(2 * idle));
    task(move || {
        let read = open.chunk_nbt("minecraft:overworld", 0, 0);
        assert_eq!(code(read), Some(ErrorCode::NotFound));
        drop(more);
        // Left open: it ends with the plugin.
        std::mem::forget(backups::open(&first.id).unwrap());
    });
    assert_eq!(state.open_count(), 1);
    server.run_console_command("soulshale plugins disable reader");
    let deadline = Instant::now() + WAIT;
    while state.open_count() > 0 {
        assert!(Instant::now() < deadline, "the plugin ends");
        server.step_once();
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// Each reason for which a chunk cannot be read has a status of its own, and `has_world` answers
/// for the worlds that are loaded.
#[test]
fn every_failure_has_its_own_status() {
    let (dir, mut server) = start(
        "backup-statuses",
        "[extra-worlds.plots]\ngenerator = \"void\"\n\n[extra-worlds.late]\ngenerator = \"void\"\n",
    );
    let (overworld, plots, late) = ("minecraft:overworld", "minecraft:plots", "minecraft:late");
    let dims = server.global.world.dimensions.clone();
    let late_id = dims.world(late).unwrap();
    server.unload_world(late_id, false).unwrap();
    // The backup is made without this one.
    for entry in fs::read_dir(&dir).unwrap().flatten() {
        if entry.file_name() == "late" {
            fs::remove_dir_all(entry.path()).unwrap();
        }
    }
    server.run_console_command("forceload add 0 0");
    server.run_console_command("execute in minecraft:plots run forceload add 0 0");
    for _ in 0..5 {
        server.step_once();
    }
    back_up(&mut server);
    let mut configs = server.config.extra_worlds.iter();
    let config = configs.find(|w| w.name == "late").unwrap();
    let spec = crate::worlds::WorldSpec::from_config(config).unwrap();
    let late_id = server.open_world(&spec, true).unwrap();
    server.step_until_loaded(late_id);

    let frame = Arc::clone(&server.frame);
    let ports: &dyn BackupPorts = &*frame;
    let id = ports.list().unwrap().remove(0).id;
    let (mine, other) = (Some(1), Some(2));
    let backup = ports.open(mine, &id).unwrap();
    let read = |plugin, world: &str| {
        let part = ChunkPart::Terrain;
        let read = ports.read(plugin, backup, part, world, (0, 0));
        read.map(|nbt| nbt.is_some()).map_err(|e| e.code)
    };
    let has = |plugin, world: &str| ports.has_world(plugin, backup, world).map_err(|e| e.code);
    for world in [overworld, plots] {
        assert_eq!((read(mine, world), has(mine, world)), (Ok(true), Ok(true)));
    }
    assert_eq!(read(mine, late), Err(status::INVALID_ARGUMENT));
    assert_eq!(has(mine, late), Ok(false));
    assert_eq!(read(other, overworld), Err(status::NOT_FOUND));
    assert_eq!(has(other, overworld), Err(status::NOT_FOUND));
    // Also for a world that was read before it was unloaded.
    server
        .unload_world(dims.world(plots).unwrap(), true)
        .unwrap();
    assert_eq!(read(mine, plots), Err(status::NOT_LOADED));
    assert_eq!(has(mine, plots), Err(status::NOT_LOADED));

    // A file the backup lists and does not have is damage. The first opening has it unpacked.
    let damaged = ports.open(mine, &id).unwrap();
    let (backups, _) = frame.operator.backups.location().unwrap();
    fs::remove_dir_all(backups.join(soulshale_storage::backup::OBJECTS)).unwrap();
    let part = ChunkPart::Terrain;
    let lost = ports.read(mine, damaged, part, overworld, (0, 0));
    assert_eq!(lost.map_err(|e| e.code), Err(status::ERROR));

    ports.close(mine, backup).unwrap();
    assert_eq!(read(mine, overworld), Err(status::NOT_FOUND));
    assert_eq!(has(mine, overworld), Err(status::NOT_FOUND));

    let missing = || std::io::Error::from(std::io::ErrorKind::NotFound);
    for (error, code) in [
        (ReadError::OldChunksOff(missing()), status::UNSUPPORTED),
        (ReadError::NoSpace(missing()), status::LIMIT),
        (ReadError::Failed(missing()), status::ERROR),
    ] {
        assert_eq!(crate::operator::open_backups::read_error(&error).code, code);
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
