//! Worlds plugins delete, names that come back, and players whose last world is gone.

use soulshale_nbt::{Compound, List, Tag};
use soulshale_plugin::{Load, Plugin, event};
use soulshale_storage::deleted;
use soulshale_storage::player_data::PlayerData;

use super::travel::on;
use super::*;

#[path = "backed_up_worlds.rs"]
mod backed_up_worlds;
#[path = "chosen_spawns.rs"]
mod chosen_spawns;
#[path = "moved_worlds.rs"]
mod moved_worlds;

fn delete(services: &crate::plugins::Services, name: &str) -> Result<(), i32> {
    let deleted = services.delete_world(&Caller::server(), name);
    deleted.map_err(|e| e.code)
}

fn unload(server: &mut Server, services: &crate::plugins::Services, world: WorldHandle) {
    services.unload(&Caller::server(), world, true).unwrap();
    server.step_until_unloaded(WorldId(u16::try_from(world.index).unwrap()));
}

/// Opens the world `name` and waits until it is loaded.
fn load(
    server: &mut Server,
    services: &crate::plugins::Services,
    name: &str,
    environment: u32,
) -> WorldHandle {
    let world = open_in(services, name, 0, environment).unwrap();
    server.step_until_loaded(WorldId(u16::try_from(world.index).unwrap()));
    world
}

/// A deleted world is gone as a whole with the undo stores of its trims, its handles are refused
/// and its name is free; whatever is refused keeps every file.
#[test]
fn plugins_delete_unloaded_worlds() {
    let (dir, mut server) = start("deleted", "[extra-worlds.lobby]\ngenerator = \"void\"\n");
    server.set_pause_when_empty(0);
    let services = server.services();
    let dims = server.global.world.dimensions.clone();
    let folder = dir.join("world/dimensions/minecraft/arena");
    let undo = soulshale_storage::trim::trash::dimension_dir(&dir.join("trim"), "minecraft:arena");

    let old = load(&mut server, &services, "arena", environment::NETHER);
    fs::create_dir_all(undo.join("1")).unwrap();
    assert_eq!(delete(&services, "arena"), Err(status::DENIED), "loaded");
    unload(&mut server, &services, old);
    let found = WorldsGlobal::find(&services, &Caller::server(), "arena").map_err(|e| e.code);
    assert_eq!(found.map(|w| w.index), Err(status::NOT_FOUND), "unloaded");

    // Refused, with every file kept: during a backup, through a link, with another world inside.
    let copying = dims.copying();
    assert_eq!(delete(&services, "arena"), Err(status::DENIED), "backup");
    assert!(folder.join("level.dat").is_file() && undo.is_dir());
    drop(copying);
    let aside = dir.join("aside");
    fs::rename(&folder, &aside).unwrap();
    if fs::symlink(&aside, &folder, true).is_ok() {
        assert_eq!(delete(&services, "arena"), Err(status::DENIED), "a link");
        assert!(aside.join("level.dat").is_file());
        fs::remove_file(&folder).unwrap();
    }
    fs::rename(&aside, &folder).unwrap();
    fs::create_dir_all(folder.join("inner")).unwrap();
    fs::write(folder.join("inner/level.dat"), "another world").unwrap();
    assert_eq!(delete(&services, "arena"), Err(status::DENIED), "inside");
    fs::remove_dir_all(folder.join("inner")).unwrap();

    assert_eq!(delete(&services, "arena"), Ok(()));
    assert!(!folder.exists() && !undo.exists());
    assert_eq!(delete(&services, "arena"), Err(status::NOT_FOUND));
    assert!(services.unload(&Caller::server(), old, false).is_err());
    // The name is free, also for another kind of world.
    let new = load(&mut server, &services, "arena", environment::NORMAL);
    assert_ne!((new.index, new.generation), (old.index, old.generation));
    let new_id = WorldId(u16::try_from(new.index).unwrap());
    assert_eq!(dims.extra_environment(new_id), Some(Environment::Normal));

    // Never the default world, nothing outside, and no world the configuration creates again.
    for (name, code) in [
        ("world", status::DENIED),
        ("world_nether", status::DENIED),
        ("overworld", status::DENIED),
        ("the_nether", status::DENIED),
        ("lobby", status::DENIED),
        ("../world", status::INVALID_ARGUMENT),
        ("a:../../b", status::INVALID_ARGUMENT),
        ("plugins", status::NOT_FOUND),
    ] {
        assert_eq!(delete(&services, name), Err(code), "{name}");
    }
    let lobby = info(&services, dims.world("minecraft:lobby").unwrap()).1;
    assert_ne!(lobby & world_flag::CONFIGURED, 0);
    assert_eq!(info(&services, new_id).1 & world_flag::CONFIGURED, 0);
    let lobby = handle(&services, dims.world("minecraft:lobby").unwrap());
    unload(&mut server, &services, lobby);
    assert_eq!(delete(&services, "lobby"), Err(status::DENIED));

    // A world in a folder of its own, never loaded in this run.
    unload(&mut server, &services, new);
    fs::create_dir_all(dir.join("Old/region")).unwrap();
    fs::write(dir.join("Old/level.dat"), "a world").unwrap();
    assert_eq!(delete(&services, "Old"), Ok(()));
    assert!(!dir.join("Old").exists());
    server.shutdown();

    // What a stop left of deleted worlds goes at the next start; other worlds stay.
    for base in [dir.clone(), dir.join("world")] {
        fs::create_dir_all(base.join(deleted::DIR).join("77/region")).unwrap();
    }
    start_in(&dir, "").shutdown();
    assert!(!dir.join(deleted::DIR).exists());
    assert!(!dir.join("world").join(deleted::DIR).exists());
    assert!(folder.join("level.dat").is_file());
    let _ = fs::remove_dir_all(&dir);
}

/// What a creation that failed left can be deleted; a folder that is no world's stays.
#[test]
fn plugins_delete_worlds_whose_creation_failed() {
    let (dir, mut server) = start("deleted-unfinished", "");
    server.set_pause_when_empty(0);
    let services = server.services();
    let folder = dir.join("world/dimensions/minecraft/bad");
    let marker = folder.join("soulshale-unfinished-world");
    let spec = WorldCreate {
        size: soulshale_abi::size_of::<WorldCreate>(),
        name: Str::new("bad"),
        environment: environment::NORMAL,
        generator: Str::new("nobody:nothing"),
        seed: 7,
        flags: 0,
        dimension_type: Str::new(""),
        spawn: soulshale_abi::Vec3 {
            x: 0.0,
            y: 0.0,
            z: 0.0,
        },
        spawn_yaw: 0.0,
        generator_settings: Str::new(""),
        replaces: Str::new(""),
        spawn_pitch: 0.0,
    };
    services.create(&Caller::server(), &spec).unwrap();
    assert_eq!(delete(&services, "bad"), Err(status::DENIED), "opening");
    let deadline = Instant::now() + WAIT;
    let dims = server.global.world.dimensions.clone();
    while dims.begin_delete("minecraft:bad").is_err() {
        assert!(Instant::now() < deadline);
        server.step_once();
    }
    assert!(marker.is_file() && !folder.join("level.dat").exists());

    // It is no world to move, and no copy takes its place.
    let moved = services.move_world(&Caller::server(), "bad", "good");
    assert_eq!(moved.map_err(|e| e.code), Err(status::NOT_FOUND));
    let main = handle(&services, WorldId(0));
    let copied = services.snapshot(&Caller::server(), main, "bad");
    assert_eq!(copied.map_err(|e| e.code), Err(status::DENIED));
    assert!(marker.is_file());

    // Another one inside is not deleted along with it.
    fs::create_dir_all(folder.join("inner")).unwrap();
    fs::write(folder.join("inner/soulshale-unfinished-world"), "").unwrap();
    assert_eq!(delete(&services, "bad"), Err(status::DENIED), "inside");
    fs::remove_dir_all(folder.join("inner")).unwrap();
    assert_eq!(delete(&services, "bad"), Ok(()));
    assert!(!folder.exists());

    // Without the marker and without a world it is not ours.
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("notes.txt"), "keep").unwrap();
    assert_eq!(delete(&services, "bad"), Err(status::NOT_FOUND));
    assert!(folder.join("notes.txt").is_file());
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// The trims of a world whose folder is moved away wait for it: another world of its name neither
/// sees nor settles them, nor takes them along when it is deleted. Trims of older servers, which
/// name no world, are everybody's with the name, as before.
#[test]
fn trims_stay_with_their_world() {
    use super::chosen_chunks::aside;
    use soulshale_storage::trim::{DIR, trash::RunDir};
    const KEY: &str = "minecraft:arena";
    let (dir, mut server) = start("trims-of-worlds", "");
    server.set_pause_when_empty(0);
    let services = server.services();
    let runs = |server: &mut Server, world: WorldHandle| {
        let id = WorldId(u16::try_from(world.index).unwrap());
        aside(server, move |trim| trim.runs("editor", id).unwrap())
    };
    let create = |server: &mut Server, world: WorldHandle| {
        let id = WorldId(u16::try_from(world.index).unwrap());
        aside(server, move |trim| trim.run_create("editor", id).unwrap())
    };
    let folder = dir.join("world/dimensions/minecraft/arena");
    let parked = dir.join("parked");

    let first = load(&mut server, &services, "arena", environment::NORMAL);
    let own = create(&mut server, first);
    let old = RunDir::create(&dir.join(DIR), KEY).unwrap();
    old.write_meta(&serde_json::json!({"format": "soulshale"}))
        .unwrap();
    assert_eq!(runs(&mut server, first), [own.clone(), old.id()]);
    let own_path = old.path.with_file_name(&own);
    fs::write(own_path.join("r.1.1.doubt"), "[[40,40]]").unwrap();
    unload(&mut server, &services, first);
    fs::rename(&folder, &parked).unwrap();

    let second = load(&mut server, &services, "arena", environment::NORMAL);
    assert_eq!(runs(&mut server, second), [old.id()]);
    assert!(own_path.join("r.1.1.doubt").exists(), "not settled here");
    let id = WorldId(u16::try_from(second.index).unwrap());
    let run = own.clone();
    let restored = aside(&mut server, move |trim| {
        trim.restore("editor", id, &run, 0)
            .map(|_| ())
            .map_err(|e| e.code)
    });
    assert_eq!(restored, Err(status::NOT_FOUND));
    let its = create(&mut server, second);
    unload(&mut server, &services, second);
    assert_eq!(delete(&services, "arena"), Ok(()));
    assert!(!old.path.exists() && !old.path.with_file_name(its).exists());

    fs::rename(&parked, &folder).unwrap();
    let back = load(&mut server, &services, "arena", environment::NORMAL);
    assert_eq!(runs(&mut server, back), [own]);
    assert!(!own_path.join("r.1.1.doubt").exists(), "settled");
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// What the event told: the saved dimension, whether it is not loaded, and where the player goes.
static TOLD: Mutex<Vec<(String, bool, [f64; 3])>> = Mutex::new(Vec::new());

struct Listener;

impl Plugin for Listener {
    fn load(load: &mut Load<Self>) -> soulshale_plugin::Result<Self> {
        load.on::<event::PlayerSpawnLocation>().handle(|_, _, e| {
            let at = e.location().pos;
            let told = (
                e.saved_dimension().to_owned(),
                e.not_loaded(),
                [at.x, at.y, at.z],
            );
            TOLD.lock().unwrap().push(told);
            Ok(())
        })?;
        Ok(Self)
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Listener>>()
}

/// A player whose last world is not loaded joins at the main world's spawn, not at its old
/// coordinates there, with its items and the vehicle it rode; the event names the world.
#[test]
fn players_of_a_missing_world_join_at_the_spawn() {
    const UUID: u128 = 0x2463;
    let name = "players_of_a_missing_world_join_at_the_spawn";
    if !own_process::is_own(module_path!(), name) {
        return;
    }
    let (dir, mut server) = start("missing-world", "");
    let host = server.global.plugin.plugins.clone();
    let manifest = "id = \"listener\"\nname = \"listener\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"listener\"\n";
    host.load_linked(manifest, entry).expect("the plugin loads");
    host.enable_linked("listener", &mut lent::LentWorlds::new(&mut server));
    drop(std::panic::take_hook());

    let far = [5000.5, 200.0, 5000.5];
    let mut pig = Compound::new();
    pig.insert("id", Tag::String("minecraft:pig".to_owned()));
    pig.insert("UUID", Tag::uuid(7));
    pig.insert("NoAI", Tag::Byte(1));
    pig.insert("Pos", Tag::List(List(far.map(Tag::Double).to_vec())));
    let mut vehicle = Compound::new();
    vehicle.insert("Attach", Tag::uuid(7));
    vehicle.insert("Entity", Tag::Compound(pig));
    let mut saved = PlayerData {
        pos: far,
        dimension: "minecraft:plots".to_owned(),
        ..PlayerData::default()
    };
    saved.other.insert("XpLevel", Tag::Int(12));
    saved.other.insert("RootVehicle", Tag::Compound(vehicle));

    let spawn = server.global.systems.game.spawn();
    let chosen = crate::plugins::spawn_location(&*server.frame, UUID, "Guest", Some(&mut saved));
    assert!(chosen.is_none() && saved.dimension == "minecraft:plots");
    let told = std::mem::take(&mut *TOLD.lock().unwrap());
    let at_spawn = [spawn.x, spawn.y, spawn.z];
    assert_eq!(told, [("minecraft:plots".to_owned(), true, at_spawn)]);

    let _inbound = server.join_saved("Guest", UUID, None, 2, Some(saved), None);
    server.step_until_held(WorldId(0), UUID);
    let (player, pig, level) = on(&mut server, WorldId(0), |w| {
        let entities = w.entities();
        let id = entities.player_by_uuid(UUID).unwrap();
        let ridden = entities.store.ids().find(|&e| {
            let kind = entities.store.get(e).map(|e| e.kind());
            kind == Some(soulshale_data::entity::ids::PIG)
        });
        let ridden = ridden.expect("its vehicle came along");
        assert!(entities.passengers_of(ridden).contains(&id));
        let pos = |id| entities.store.get(id).unwrap().pos();
        let level = entities.player(id).unwrap().survival.xp.level;
        (pos(id), pos(ridden), level)
    });
    for pos in [player, pig] {
        assert!(
            pos.distance_to_sqr(spawn) < 100.0,
            "{pos:?} is not at {spawn:?}"
        );
    }
    assert_eq!(level, 12, "its own data stays");
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
