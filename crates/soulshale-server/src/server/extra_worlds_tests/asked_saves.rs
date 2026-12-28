//! `players.save_soon` and `PLAYERS_SAVED`: plugins hear of a save only once all worlds and
//! players are on the disk as they were together at the call, or newer.

use soulshale_data::item::ids::DIAMOND as GEM;
use soulshale_game::inventory::PlayerInventory;
use soulshale_game::item::ItemStack;
use soulshale_plugin::slots::{PlayerDataStore, PlayerDataWorldView, PlayerRecord};
use soulshale_plugin::{Concurrent, ConcurrentPlugin, Load, abi, event};
use soulshale_plugin_host::GlobalWorlds as _;
use soulshale_storage::player_data::PlayerDataStore as Records;

use super::held_stops::{GLASS_AT, glass_is_saved, on_overworld, play};
use super::joint_saves::prepared;
use super::unload_transfers::{DIAMOND, fill, found_in, killed};
use super::*;

const PLAYER: u128 = 0x2525;

/// The numbers `PLAYERS_SAVED` told.
static TOLD: Mutex<Vec<u64>> = Mutex::new(Vec::new());
/// The server's folder: the next event copies its files, which is what a kill leaves then.
static KILL: Mutex<Option<PathBuf>> = Mutex::new(None);
static IMAGE: Mutex<Option<PathBuf>> = Mutex::new(None);
/// How often the store of a plugin took the players' data.
static TAKEN: Mutex<u32> = Mutex::new(0);

struct Shop<const STORES: bool>;

impl<const STORES: bool> ConcurrentPlugin for Shop<STORES> {
    fn load(load: &mut Load<Self, Concurrent>) -> soulshale_plugin::Result<Self> {
        if STORES {
            soulshale_plugin::slots::player_data(Shelf)?;
        }
        load.on::<event::PlayersSaved>().handle(|_, _, e| {
            if let Some(dir) = KILL.lock().unwrap().take() {
                *IMAGE.lock().unwrap() = Some(killed(&dir, "event"));
            }
            TOLD.lock().unwrap().push(e.upto());
            Ok(())
        })?;
        Ok(Self)
    }
}

struct Shelf;

impl PlayerDataStore for Shelf {
    fn open(&self, _: &PlayerDataWorldView<'_>) -> soulshale_plugin::Result<()> {
        Ok(())
    }

    fn read(&self, _: Uuid, _: PlayerRecord) -> soulshale_plugin::Result<Option<Vec<u8>>> {
        Ok(None)
    }

    fn write(&self, _: Uuid, record: PlayerRecord, _: &[u8]) -> soulshale_plugin::Result<()> {
        if record == PlayerRecord::Data {
            *TAKEN.lock().unwrap() += 1;
        }
        Ok(())
    }

    fn known(&self) -> soulshale_plugin::Result<Vec<Uuid>> {
        Ok(Vec::new())
    }
}

extern "C" fn shop<const STORES: bool>() -> *const abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Shop<STORES>>>()
}

const MANIFEST: &str = "id = \"shop\"\nname = \"shop\"\nversion = \"1.0.0\"\napi = \"1.0\"\n\
                        library = \"shop\"\nthreading = \"concurrent\"\n";

fn ask(server: &Server) -> u64 {
    let player = Uuid::from_u128(PLAYER);
    PlayersGlobal::save_soon(&server.services(), &Caller::server(), player).unwrap()
}

fn told() -> u64 {
    TOLD.lock().unwrap().last().copied().unwrap_or(0)
}

/// Ends ticks until `done`; the files are written meanwhile.
fn until(server: &mut Server, done: impl Fn(&Server) -> bool) {
    let deadline = Instant::now() + WAIT;
    while !done(server) {
        assert!(Instant::now() < deadline, "told {:?}", TOLD.lock().unwrap());
        server.commit_transfers(false);
        soulshale_platform::thread::sleep(Duration::from_millis(5));
    }
}

/// The diamond goes between the player and the chest of the other world.
fn give(server: &mut Server, gone: u32, to_player: bool) {
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    fill(&mut worlds, gone, if to_player { "" } else { DIAMOND });
    let entities = worlds.world(0).unwrap().entities_mut();
    let id = entities.player_by_uuid(PLAYER).unwrap();
    let stack = ItemStack::new(GEM.0, i32::from(to_player));
    entities.player_mut(id).unwrap().inventory.items[0] = stack;
}

/// What a server killed while the last event ran starts with: the player's diamonds, and those
/// in the chests of both worlds.
fn after_the_event() -> (usize, [usize; 2]) {
    let image = IMAGE.lock().unwrap().take().expect("an event came");
    found_in(&image, "", |image| {
        let records = Records::files(image.global.world.level.data.dir());
        let data = records.load(PLAYER).unwrap().unwrap();
        let items = PlayerInventory::load(&data.other).items;
        items.iter().filter(|s| s.item == GEM.0).count()
    })
}

/// Automatic saving is off all the time.
#[test]
fn plugins_hear_of_a_save_once_a_kill_keeps_it() {
    let name = "plugins_hear_of_a_save_once_a_kill_keeps_it";
    if !own_process::is_own(module_path!(), name) {
        return;
    }
    let (dir, mut server, gone) = prepared("asked-saves", "", 1);
    let _inbound = server.join_unread("Buyer", PLAYER, None, 2);
    server.step_until_held(WorldId(0), PLAYER);
    let host = server.global.plugin.plugins.clone();
    host.load_linked(MANIFEST, shop::<false>)
        .expect("the plugin loads");
    host.enable_linked("shop", &mut lent::LentWorlds::new(&mut server));
    drop(std::panic::take_hook());
    let writer = server.global.world.level.writer().clone();
    let points = Arc::clone(writer.save_points());
    server.commit_transfers(false);
    assert!(writer.barrier());
    assert_eq!(points.begin(), None, "nobody asked");

    // Two callers share one save, and no event comes before its files are written.
    let files = soulshale_storage::region::gate("r.0.0.swr");
    let began = Instant::now();
    give(&mut server, gone.index, true);
    let first = ask(&server);
    assert_eq!(ask(&server), first);
    until(&mut server, |_| !points.wanted());
    for _ in 0..20 {
        server.commit_transfers(false);
        soulshale_platform::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(told(), 0, "nothing is written yet");
    *KILL.lock().unwrap() = Some(dir.clone());
    drop(files);
    until(&mut server, |_| told() == first);
    assert_eq!(after_the_event(), (1, [0, 0]));

    // The next one waits for its second.
    let second = ask(&server);
    assert!(second > first);
    until(&mut server, |_| told() >= second);
    assert!(began.elapsed() >= Duration::from_secs(1));
    assert_eq!(*TOLD.lock().unwrap(), [first, second]);

    // A file that cannot be written: no event, and a later save answers for the number.
    let file = soulshale_storage::player_data::uuid_string(PLAYER);
    let file = dir.join(format!("world/players/data/{file}.dat"));
    let before = file.with_extension("before");
    fs::rename(&file, &before).unwrap();
    fs::create_dir(&file).unwrap();
    give(&mut server, gone.index, false);
    let third = ask(&server);
    until(&mut server, |_| points.pause() > Duration::from_secs(1));
    server.commit_transfers(false);
    assert_eq!(told(), second, "it is not in the player's file");
    fs::remove_dir(&file).unwrap();
    fs::rename(&before, &file).unwrap();
    *KILL.lock().unwrap() = Some(dir.clone());
    until(&mut server, |_| told() >= third);
    assert_eq!(after_the_event(), (0, [0, 1]));
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn plugins_hear_of_a_save_that_a_plugins_store_took() {
    let name = "plugins_hear_of_a_save_that_a_plugins_store_took";
    if !own_process::is_own(module_path!(), name) {
        return;
    }
    let dir = new_dir("asked-store");
    write_config(&dir, "");
    let manifest: &'static str =
        Box::leak(format!("{MANIFEST}provides = [\"player-data\"]\n").into_boxed_str());
    let linked = Some((manifest, shop::<true> as abi::EntryFn));
    let mut server = start_with(&dir, true, |b| b.linked = linked).unwrap();
    drop(std::panic::take_hook());
    assert!(server.global.world.level.writer().journal().is_none());
    play(&mut server);
    server.run_console_command("save-off");
    on_overworld(&mut server, |world| {
        let glass = soulshale_data::block::ids::GLASS.default_state();
        world.level_mut().set_block_and_update(GLASS_AT, glass);
    });
    let taken = *TAKEN.lock().unwrap();
    let number = ask(&server);
    *KILL.lock().unwrap() = Some(dir.clone());
    let deadline = Instant::now() + WAIT;
    while told() < number {
        assert!(Instant::now() < deadline, "no event");
        server.step_once();
    }
    assert!(*TAKEN.lock().unwrap() > taken, "the store has the player");
    let dimensions = &server.global.world.dimensions;
    assert!(
        dimensions
            .last_save(WorldId(0))
            .is_some_and(|millis| millis > 0)
    );
    let image = IMAGE.lock().unwrap().take().unwrap();
    assert!(glass_is_saved(&image));
    let _ = fs::remove_dir_all(&image);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
