//! Joining players a plugin sends to another place than the one they left.

use super::*;

const UUID: u128 = 0x2702;
const BOAT: u128 = 0x71;
const PIG: u128 = 0x72;

/// What is prepared in the world a player left goes once it joined another one: nothing keeps
/// that world loaded while the player is online.
#[test]
fn a_world_left_for_another_at_the_join_unloads() {
    let (dir, mut server) = start("left-at-join", "");
    let services = server.services();
    let arena = load(&mut server, &services, "arena", environment::NORMAL);
    let id = WorldId(u16::try_from(arena.index).unwrap());
    let prepare = |server: &mut Server| {
        on(server, id, |w| {
            w.prepare_spawn(UUID, Some([20.5, 80.0, 20.5]), std::sync::Weak::new());
        });
    };

    prepare(&mut server);
    server.step_once();
    assert!(on(&mut server, id, |w| w.occupied()), "it is still joining");

    // Prepared anew, so the timeout of an ended connection is far.
    prepare(&mut server);
    let _inbound = server.join_unread("Guest", UUID, None, 2);
    server.step_once();
    assert!(
        !on(&mut server, id, |w| w.occupied()),
        "it joined elsewhere"
    );
    unload(&mut server, &services, arena);
    server.step_until_held(WorldId(0), UUID);
    assert!(server.holds_player(WorldId(0), UUID));
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// Where the plugin sends the joining player; `None` leaves the place alone.
static CHOSEN: Mutex<Option<Location>> = Mutex::new(None);

struct Chooser;

impl Plugin for Chooser {
    fn load(load: &mut Load<Self>) -> soulshale_plugin::Result<Self> {
        load.on::<event::PlayerSpawnLocation>().handle(|_, _, e| {
            if let Some(at) = *CHOSEN.lock().unwrap() {
                e.set_location(at);
            }
            Ok(())
        })?;
        Ok(Self)
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Chooser>>()
}

fn entity(id: &str, uuid: u128, pos: [f64; 3]) -> Compound {
    let mut entity = Compound::new();
    entity.insert("id", Tag::String(id.to_owned()));
    entity.insert("UUID", Tag::uuid(uuid));
    entity.insert("NoGravity", Tag::Byte(1));
    entity.insert("Pos", Tag::List(List(pos.map(Tag::Double).to_vec())));
    entity
}

/// A player of the arena who left on a pig in a chest boat with 5 diamonds.
fn rider(pos: [f64; 3]) -> PlayerData {
    let mut diamonds = Compound::new();
    diamonds.insert("Slot", Tag::Byte(0));
    diamonds.insert("id", Tag::String("minecraft:diamond".to_owned()));
    diamonds.insert("count", Tag::Int(5));
    let mut pig = entity("minecraft:pig", PIG, pos);
    pig.insert("NoAI", Tag::Byte(1));
    let mut boat = entity("minecraft:oak_chest_boat", BOAT, pos);
    boat.insert("Items", Tag::List(List(vec![Tag::Compound(diamonds)])));
    boat.insert("Passengers", Tag::List(List(vec![Tag::Compound(pig)])));
    let mut vehicle = Compound::new();
    vehicle.insert("Attach", Tag::uuid(PIG));
    vehicle.insert("Entity", Tag::Compound(boat));
    let mut saved = PlayerData {
        pos,
        dimension: "minecraft:arena".to_owned(),
        ..PlayerData::default()
    };
    saved.other.insert("RootVehicle", Tag::Compound(vehicle));
    saved
}

/// The vehicle a player rode comes along to the place a plugin chose, once, with its riders and
/// items; without a plugin's choice the saved data stays as it is.
#[test]
fn a_vehicle_comes_along_to_the_chosen_spawn() {
    let name = "a_vehicle_comes_along_to_the_chosen_spawn";
    if !own_process::is_own(module_path!(), name) {
        return;
    }
    let (dir, mut server) = start("chosen-spawn", "");
    let services = server.services();
    let arena = load(&mut server, &services, "arena", environment::NORMAL);
    let host = server.global.plugin.plugins.clone();
    let manifest = "id = \"chooser\"\nname = \"chooser\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"chooser\"\n";
    host.load_linked(manifest, entry).expect("the plugin loads");
    host.enable_linked("chooser", &mut lent::LentWorlds::new(&mut server));
    drop(std::panic::take_hook());

    let left = [200.5, 200.0, 200.5];
    let choose = |server: &Server, at: Option<Location>| {
        *CHOSEN.lock().unwrap() = at;
        let mut saved = rider(left);
        let new = crate::plugins::spawn_location(&*server.frame, UUID, "Guest", Some(&mut saved));
        assert!(new.is_none());
        saved
    };
    assert_eq!(choose(&server, None), rider(left));

    let place = |world, x, yaw| Location {
        world,
        pos: Vec3 {
            x,
            y: 200.0,
            z: 0.5,
        },
        yaw,
        pitch: 0.0,
    };
    let same_world = choose(&server, Some(place(arena, 40.5, 0.0)));
    assert_eq!(same_world, rider([40.5, 200.0, 0.5]));

    let overworld = handle(&services, WorldId(0));
    let saved = choose(&server, Some(place(overworld, 0.5, 90.0)));
    assert_eq!(saved.dimension, "minecraft:overworld");
    let _inbound = server.join_saved("Guest", UUID, None, 2, Some(saved), None);
    server.step_until_held(WorldId(0), UUID);
    let found = |server: &mut Server, world| {
        on(server, world, |w| {
            let store = &w.entities().store;
            let of = |uuid| {
                let all = store.ids().filter_map(|id| store.get(id));
                let all = all.filter(|e| e.uuid() == uuid);
                all.map(|e| (e.pos().x, e.pos().z)).collect::<Vec<_>>()
            };
            [UUID, PIG, BOAT].map(of)
        })
    };
    for at in found(&mut server, WorldId(0)) {
        assert_eq!(at.len(), 1, "once");
        assert!(
            (at[0].0 - 0.5).abs() < 3.0 && (at[0].1 - 0.5).abs() < 3.0,
            "{at:?}"
        );
    }
    let id = WorldId(u16::try_from(arena.index).unwrap());
    assert!(found(&mut server, id).iter().all(Vec::is_empty));
    let vehicle = on(&mut server, WorldId(0), |w| {
        let player = w.entities().player_by_uuid(UUID).unwrap();
        w.level().save_root_vehicle(player).expect("it rides")
    });
    assert_eq!(vehicle.get_uuid("Attach"), Some(PIG));
    let boat = vehicle.get("Entity").and_then(Tag::as_compound).unwrap();
    let Some(Tag::List(items)) = boat.get("Items") else {
        panic!("no items");
    };
    let counts: Vec<_> = (items.0.iter().filter_map(Tag::as_compound))
        .map(|i| i.get("count").and_then(Tag::as_i64))
        .collect();
    assert_eq!(counts, [Some(5)]);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
