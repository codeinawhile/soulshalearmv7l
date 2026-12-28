//! A stop with a plugin that never lets it go on: its `disable` or its player data store does not
//! return. The worlds and players are saved all the same.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

use soulshale_block::StateExt;
use soulshale_data::block::ids::GLASS;
use soulshale_data::item::ids::DIAMOND;
use soulshale_game::item::ItemStack;
use soulshale_plugin::slots::{PlayerDataStore, PlayerDataWorldView, PlayerRecord};
use soulshale_plugin::{BlockState, Concurrent, ConcurrentPlugin, Ctx, Load, Result, Uuid, abi};
use soulshale_plugin_host::GlobalWorlds as _;
use soulshale_storage::player_data::{PlayerFiles, PlayerRecordStore as _};

use super::*;

#[path = "joined_workers.rs"]
mod joined_workers;

const PLAYER: u128 = 0x2578;
pub(super) const GLASS_AT: soulshale_base::BlockPos = soulshale_base::BlockPos::new(24, 100, 8);

/// Changes the world in its `disable`, which then never returns.
struct Stuck<const EXCLUSIVE: bool>;

impl<const EXCLUSIVE: bool> ConcurrentPlugin for Stuck<EXCLUSIVE> {
    const EXCLUSIVE_LIFECYCLE: bool = EXCLUSIVE;

    fn load(_: &mut Load<Self, Concurrent>) -> Result<Self> {
        Ok(Self)
    }

    fn disable(&self, ctx: &Ctx<'_>) -> Result<()> {
        let at = abi::BlockPos {
            x: GLASS_AT.x,
            y: GLASS_AT.y,
            z: GLASS_AT.z,
        };
        let world = ctx.world(abi::WorldHandle {
            index: 0,
            generation: 0,
        });
        world.set_block_quietly(at, BlockState(u32::from(GLASS.default_state().0)))?;
        loop {
            std::thread::park();
        }
    }
}

extern "C" fn stuck<const EXCLUSIVE: bool>() -> *const abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Stuck<EXCLUSIVE>>>(
    )
}

/// A store that never answers once `GONE`.
struct Database;

static GONE: AtomicBool = AtomicBool::new(false);

impl PlayerDataStore for Database {
    fn open(&self, _: &PlayerDataWorldView<'_>) -> Result<()> {
        Ok(())
    }

    fn read(&self, _: Uuid, _: PlayerRecord) -> Result<Option<Vec<u8>>> {
        Ok(None)
    }

    fn write(&self, _: Uuid, _: PlayerRecord, _: &[u8]) -> Result<()> {
        while GONE.load(Ordering::Relaxed) {
            std::thread::park();
        }
        Ok(())
    }

    fn known(&self) -> Result<Vec<Uuid>> {
        Ok(Vec::new())
    }
}

impl ConcurrentPlugin for Database {
    fn load(_: &mut Load<Self, Concurrent>) -> Result<Self> {
        soulshale_plugin::slots::player_data(Database)?;
        Ok(Self)
    }
}

extern "C" fn database() -> *const abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Database>>()
}

fn manifest(id: &str) -> String {
    format!(
        "id = \"{id}\"\nname = \"{id}\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"{id}\"\n\
         threading = \"concurrent\"\n"
    )
}

pub(super) fn on_overworld<T>(server: &mut Server, run: impl FnOnce(&mut ServerWorld) -> T) -> T {
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    let world = worlds.world(0).unwrap();
    world.level_mut().load_chunk(GLASS_AT.chunk());
    run(world)
}

/// A player with 7 levels and 5 diamonds no save has seen yet.
pub(super) fn play(server: &mut Server) {
    // Kept open: the player stays until the server stops.
    std::mem::forget(server.join_unread("Player", PLAYER, None, 2));
    let deadline = Instant::now() + WAIT;
    let levels = |world: &mut ServerWorld| {
        let entities = &mut world.level_mut().entities;
        let id = entities.player_by_uuid(PLAYER)?;
        let player = entities.player_mut(id)?;
        player.survival.xp.level = 7;
        player.inventory.set(0, ItemStack::new(DIAMOND.0, 5));
        Some(())
    };
    while on_overworld(server, levels).is_none() {
        assert!(Instant::now() < deadline, "the player joins");
        server.step_once();
    }
}

fn saved_level(files: &Path) -> Option<i64> {
    let data = PlayerFiles::new(files).read_data(PLAYER).unwrap()?;
    data.get("XpLevel")?.as_i64()
}

fn saved_diamonds(files: &Path) -> bool {
    let data = PlayerFiles::new(files).read_data(PLAYER).unwrap();
    let inventory = format!("{:?}", data.as_ref().and_then(|data| data.get("Inventory")));
    inventory.matches("minecraft:diamond").count() == 1
}

/// Whether the glass is in the world's files. The stopped server's thread still has the folder
/// locked, so a copy of it is opened.
pub(super) fn glass_is_saved(dir: &Path) -> bool {
    fn copy(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap().map(std::result::Result::unwrap) {
            let to = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &to);
            } else {
                fs::copy(entry.path(), to).unwrap();
            }
        }
    }
    let again = dir.with_extension("again");
    copy(dir, &again);
    let mut server = start_in(&again, "");
    let found = on_overworld(&mut server, |world| world.level().block(GLASS_AT).is(GLASS));
    server.shutdown();
    let _ = fs::remove_dir_all(&again);
    found
}

fn saved_without<const EXCLUSIVE: bool>(name: &'static str, toml: &'static str) {
    let dir = new_dir(name);
    let (end, ended) = mpsc::channel();
    let folder = dir.clone();
    // Stays in the plugin until the test's process ends.
    let thread = soulshale_platform::thread::named("Server thread".to_owned());
    let stopping = thread
        .spawn(move || {
            let mut server = start_in(&folder, toml);
            let host = server.global.plugin.plugins.clone();
            host.load_linked(&manifest("stuck"), stuck::<EXCLUSIVE>)
                .expect("the plugin loads");
            host.enable_linked("stuck", &mut lent::LentWorlds::new(&mut server));
            drop(std::panic::take_hook());
            play(&mut server);
            server.end_with(move |code| end.send(code).unwrap());
            server.shutdown();
        })
        .expect("the server's thread starts");
    let code = ended.recv_timeout(WAIT).expect("the stop ends");
    assert!(!stopping.is_finished(), "the plugin let the stop go on");
    assert_eq!(code, 0, "not everything is saved");
    assert_eq!(saved_level(&dir.join("world")), Some(7));
    assert!(glass_is_saved(&dir), "what the plugin changed in `disable`");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_stop_saves_without_a_plugin_whose_disable_never_returns() {
    let name = "a_stop_saves_without_a_plugin_whose_disable_never_returns";
    if own_process::is_own(module_path!(), name) {
        saved_without::<false>("stuck-disable", "");
    }
}

/// As the Open Bukkit Layer, with every world lent to the plugin by the worlds' threads.
#[test]
fn a_stop_saves_the_worlds_lent_to_a_disable_that_never_returns() {
    let name = "a_stop_saves_the_worlds_lent_to_a_disable_that_never_returns";
    if own_process::is_own(module_path!(), name) {
        let toml = "[performance.tick]\nparallel-dimensions = true\n";
        saved_without::<true>("stuck-exclusive-disable", toml);
    }
}

/// `/soulshale plugins disable` of a plugin that never returns: the server saves and ends with
/// `code`. `stop`: asked for meanwhile, long before the limit.
fn saved_while_running(name: &'static str, toml: &'static str, stop: bool, code: u8) {
    let dir = new_dir(name);
    let (end, ended) = mpsc::channel();
    let (handle, handed) = mpsc::channel();
    let folder = dir.clone();
    let thread = soulshale_platform::thread::named("Server thread".to_owned());
    let stuck = thread
        .spawn(move || {
            write_config(&folder, toml);
            if !stop {
                let file = folder.join("server.properties");
                let properties = fs::read_to_string(&file).unwrap();
                let limit = format!("max-tick-time={}", 2 * WAIT.as_millis());
                fs::write(&file, properties.replace(&limit, "max-tick-time=2000")).unwrap();
            }
            let mut server = start_with(&folder, true, |_| {}).expect("server starts");
            let host = server.global.plugin.plugins.clone();
            host.load_linked(&manifest("stuck"), stuck::<true>)
                .expect("the plugin loads");
            host.enable_linked("stuck", &mut lent::LentWorlds::new(&mut server));
            drop(std::panic::take_hook());
            play(&mut server);
            server.end_with(move |code| end.send(code).unwrap());
            handle.send(server.handle()).unwrap();
            let _ = server.turn_plugin_off("stuck", Box::new(|_| {}));
        })
        .expect("the server's thread starts");
    let handle = handed.recv_timeout(WAIT).expect("the server runs");
    if stop {
        handle.console("stop".to_owned());
    }
    let ended = ended.recv_timeout(WAIT).expect("the server ends");
    assert!(!stuck.is_finished(), "the plugin let the server go on");
    assert_eq!(ended, code);
    assert_eq!(saved_level(&dir.join("world")), Some(7));
    assert!(saved_diamonds(&dir.join("world")), "the inventory");
    assert!(glass_is_saved(&dir), "what the plugin changed in `disable`");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_running_server_saves_without_a_plugin_whose_disable_never_returns() {
    let name = "a_running_server_saves_without_a_plugin_whose_disable_never_returns";
    if own_process::is_own(module_path!(), name) {
        saved_while_running("stuck-running", "", false, 1);
    }
}

#[test]
fn a_stop_ends_a_running_server_that_waits_for_a_disable() {
    let name = "a_stop_ends_a_running_server_that_waits_for_a_disable";
    if own_process::is_own(module_path!(), name) {
        let toml = "[performance.tick]\nparallel-dimensions = true\n";
        saved_while_running("stuck-running-stop", toml, true, 0);
    }
}

#[test]
fn a_stop_keeps_the_players_a_store_does_not_confirm() {
    let name = "a_stop_keeps_the_players_a_store_does_not_confirm";
    if !own_process::is_own(module_path!(), name) {
        return;
    }
    let dir = new_dir("stuck-store");
    write_config(&dir, "");
    let manifest: &'static str =
        Box::leak((manifest("database") + "provides = [\"player-data\"]\n").into_boxed_str());
    let mut server = start_with(&dir, true, |b| b.linked = Some((manifest, database))).unwrap();
    drop(std::panic::take_hook());
    play(&mut server);
    on_overworld(&mut server, |world| {
        let level = world.level_mut();
        level.set_block_and_update(GLASS_AT, GLASS.default_state());
    });
    GONE.store(true, Ordering::Relaxed);
    let (_, saved) = server.shutdown_keeping(false);
    assert!(!saved, "the store did not confirm the player");
    let kept = fs::read_dir(dir.join("world/soulshale"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.to_string_lossy().contains("unconfirmed-players"))
        .expect("the players are kept in files");
    assert_eq!(saved_level(&kept), Some(7));
    assert!(glass_is_saved(&dir), "the world waits for the store");
    let _ = fs::remove_dir_all(&dir);
}
