//! While a plugin listens, an explosion hurts and pushes one entity after the other, as on Paper:
//! what the damage event's handler does counts for the push of its entity and for the entities
//! after it, and nothing drops twice.

use std::sync::Mutex;

use soulshale_abi::{Uuid, Vec3};
use soulshale_plugin::event::Event as _;
use soulshale_plugin::{Concurrent, ConcurrentPlugin, Ctx, Damage, Key, Load, event};

use super::super::travel::on;
use super::super::*;
use soulshale_plugin_host::GlobalWorlds as _;

const PLAIN: u128 = 1;
/// Its damage is cancelled.
const REFUSED: u128 = 2;
/// Its handler removes [`GONE`] and moves [`MOVED`] out of reach.
const MEDDLER: u128 = 3;
const GONE: u128 = 4;
const MOVED: u128 = 5;
/// Its handler removes it.
const LEAVER: u128 = 6;
const CHEST: u128 = 7;
const BOX: u128 = 8;
/// Its handler makes a second explosion, at [`FAR`].
const BOMBER: u128 = 9;
const LAST: u128 = 10;
const FAR: u128 = 11;
/// Explodes after the others: it hurts and pushes [`NEAR`].
const CRYSTAL: u128 = 12;
const NEAR: [u128; 2] = [13, 14];
/// As [`CRYSTAL`]; the handler of its explosion makes another one at [`FAR`] and hurts the
/// crystals [`HURT`].
const SECOND: u128 = 15;
const NESTED: [u128; 2] = [16, 17];
const HURT: [u128; 2] = [19, 20];
/// What stands beside each of [`HURT`].
const BESIDE: [[u128; 2]; 2] = [[21, 22], [23, 24]];
/// As [`HURT`], by two commands of a function.
const BY_COMMAND: [u128; 2] = [25, 26];
const ASIDE: [[u128; 2]; 2] = [[27, 28], [29, 30]];
/// Stands in [`SEEN`] for the blocks of an explosion.
const BLOCKS: u128 = 18;

/// The damage (`true`) and push events, in order.
static SEEN: Mutex<Vec<(bool, u128)>> = Mutex::new(Vec::new());
/// Which entity each of these events names as what exploded.
static SOURCES: Mutex<Vec<u128>> = Mutex::new(Vec::new());

fn hurt(ctx: &Ctx<'_>, uuid: u128) -> soulshale_plugin::Result<()> {
    let entity = |uuid| ctx.entity(Uuid::from_u128(uuid));
    match uuid {
        MEDDLER => {
            entity(GONE).remove()?;
            let mut to = entity(MOVED).location()?;
            to.pos.y += 60.0;
            entity(MOVED).teleport(&to)
        }
        LEAVER => entity(LEAVER).remove(),
        BOMBER => explode_far(ctx),
        _ => Ok(()),
    }
}

fn explode_far(ctx: &Ctx<'_>) -> soulshale_plugin::Result<()> {
    let at = ctx.entity(Uuid::from_u128(FAR)).location()?;
    let at = Vec3 {
        y: at.pos.y + 3.0,
        ..at.pos
    };
    ctx.world(at_world(ctx)?).explode(at, 2.0, 0, Uuid::NIL)
}

fn at_world(ctx: &Ctx<'_>) -> soulshale_plugin::Result<WorldHandle> {
    match ctx.owner()? {
        soulshale_plugin::Owner::World(world) => Ok(world),
        owner => panic!("an explosion of {owner:?}"),
    }
}

struct Meddler;

impl ConcurrentPlugin for Meddler {
    fn load(load: &mut Load<Self, Concurrent>) -> soulshale_plugin::Result<Self> {
        load.on::<event::EntityDamage>()
            .nested()
            .handle(|_, ctx, e| {
                let uuid = e.entity().to_u128();
                SEEN.lock().unwrap().push((true, uuid));
                SOURCES.lock().unwrap().push(e.direct().to_u128());
                if uuid == REFUSED {
                    e.cancel();
                }
                hurt(ctx, uuid)
            })?;
        load.on::<event::action::Knockback>()
            .nested()
            .handle(|_, _, e| {
                SEEN.lock().unwrap().push((false, e.entity().to_u128()));
                SOURCES.lock().unwrap().push(e.other().to_u128());
                Ok(())
            })?;
        load.on::<event::EntityExplode>()
            .nested()
            .handle(|_, ctx, e| {
                if e.source().to_u128() == SECOND {
                    explode_far(ctx)?;
                    let generic = Damage::of(Key::of("generic")?);
                    for crystal in HURT {
                        ctx.entity(Uuid::from_u128(crystal)).damage(1.0, &generic)?;
                    }
                }
                Ok(())
            })?;
        load.on::<event::ExplosionBlocks>()
            .nested()
            .handle(|_, _, e| {
                SEEN.lock().unwrap().push((false, BLOCKS));
                SOURCES.lock().unwrap().push(e.source().to_u128());
                Ok(())
            })?;
        Ok(Self)
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Meddler>>()
}

#[test]
fn each_entity_of_an_explosion_is_hurt_and_pushed_before_the_next() {
    if !own_process::is_own(
        module_path!(),
        "each_entity_of_an_explosion_is_hurt_and_pushed_before_the_next",
    ) {
        return;
    }
    let dir = new_dir("explosion-turns");
    let functions = dir.join("world/datapacks/trial/data/trial/function");
    fs::create_dir_all(&functions).unwrap();
    let meta = r#"{"pack": {"description": "T", "min_format": 100, "max_format": 9999}}"#;
    fs::write(dir.join("world/datapacks/trial/pack.mcmeta"), meta).unwrap();
    let damage = |uuid: &u128| format!("damage 00000000-0000-0000-0000-{uuid:012x} 1\n");
    let both: String = BY_COMMAND.iter().map(damage).collect();
    fs::write(functions.join("both.mcfunction"), both).unwrap();
    let mut server = start_in(&dir, "");
    let player = 0x52;
    let _inbound = server.join_unread("Watcher", player, None, 2);
    server.step_until_held(WorldId(0), player);
    let host = server.global.plugin.plugins.clone();
    let manifest = "id = \"meddler\"\nname = \"meddler\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"meddler\"\n";
    host.load_linked(manifest, entry).expect("the plugin loads");
    let enabled = host.enable_linked("meddler", &mut lent::LentWorlds::new(&mut server));
    assert_eq!(enabled, soulshale_plugin_host::Switched::On { pack: false });
    drop(std::panic::take_hook());
    {
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        let level = worlds.world(0).unwrap().level_mut();
        let id = level.entities.player_by_uuid(player).unwrap();
        let at = level.entities.store.get(id).unwrap().pos();
        // The middle of a chunk section in the air: its entities come in the order they entered.
        let middle = |v: f64| (v / 16.0).floor() * 16.0 + 8.0;
        let center = soulshale_base::Vec3::new(middle(at.x), middle(at.y + 24.0), middle(at.z));
        let diamonds = |count| format!("{{id:\"minecraft:diamond\",count:{count},Slot:0b}}");
        let boxed = "{id:\"minecraft:shulker_box\",count:1,components:{\"minecraft:container\":[{slot:0,item:{id:\"minecraft:diamond\",count:5}}]}}";
        let golem = || "id:\"minecraft:iron_golem\",NoAI:1b".to_owned();
        let item = |stack: &str| format!("id:\"minecraft:item\",PickupDelay:1000s,Item:{stack}");
        for (uuid, up, data) in [
            (PLAIN, 0.0, golem()),
            (REFUSED, 0.0, golem()),
            (MEDDLER, 0.0, golem()),
            (GONE, 0.0, item(&diamonds(9))),
            (MOVED, 0.0, golem()),
            (LEAVER, 0.0, golem()),
            (
                CHEST,
                0.0,
                format!("id:\"minecraft:chest_minecart\",Items:[{}]", diamonds(7)),
            ),
            (BOX, 0.0, item(boxed)),
            (BOMBER, 0.0, golem()),
            (LAST, 0.0, golem()),
            (FAR, 40.0, golem()),
        ] {
            let data = format!(
                "{{{data},NoGravity:1b,Pos:[{}d,{}d,{}d]}}",
                center.x + 1.0,
                center.y + up,
                center.z
            );
            let data = soulshale_nbt::snbt::parse_compound(&data).unwrap();
            assert!(level.load_entity(data.with("UUID", soulshale_nbt::Tag::uuid(uuid))));
        }
        let keep = soulshale_gamedata::explosion::BlockInteraction::Keep;
        level.explode(None, None, center, 3.0, keep);
        assert!(level.explosion_waits());
    }
    server.step_once();
    let seen = std::mem::take(&mut *SEEN.lock().unwrap());
    let (far, near): (Vec<_>, Vec<_>) = seen.into_iter().partition(|&(_, uuid)| uuid == FAR);
    assert_eq!(
        near,
        [
            (true, PLAIN),
            (false, PLAIN),
            (true, REFUSED),
            (true, MEDDLER),
            (false, MEDDLER),
            (true, LEAVER),
            (true, BOX),
            (true, BOMBER),
            (false, BOMBER),
            (true, LAST),
            (false, LAST),
        ]
    );
    assert_eq!(far, [(true, FAR), (false, FAR)], "the second explosion");
    on(&mut server, WorldId(0), |w| {
        let entities = w.entities();
        let speed = |uuid| {
            let id = entities.store.by_uuid(uuid).unwrap();
            entities.store.get(id).unwrap().velocity().length_sqr()
        };
        assert!(speed(PLAIN) > 0.0 && speed(LAST) > 0.0);
        assert_eq!((speed(REFUSED), speed(MOVED)), (0.0, 0.0));
        for gone in [GONE, LEAVER, CHEST, BOX] {
            assert_eq!(entities.store.by_uuid(gone), None);
        }
        let items = entities.store.ids().filter_map(|id| entities.item(id));
        let mut diamonds: Vec<i32> = items
            .filter(|d| d.stack.item == soulshale_data::item::ids::DIAMOND.0)
            .map(|d| d.stack.count)
            .collect();
        diamonds.sort_unstable();
        assert_eq!(diamonds, [5, 7], "every item drops once");
        assert!(!w.level_mut().explosion_waits());
    });
    crystal_is_named_to_the_last(&mut server, player);
    // Until FAR takes damage again.
    for _ in 0..20 {
        server.step_once();
    }
    explosions_of_a_handler_come_one_by_one(&mut server, player);
    explosions_of_a_function_come_one_by_one(&mut server, player);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// A crystal at `up` over the player and two golems beside it.
fn place_crystal(server: &mut Server, player: u128, up: f64, crystal: u128, near: [u128; 2]) {
    on(server, WorldId(0), |w| {
        let level = w.level_mut();
        let id = level.entities.player_by_uuid(player).unwrap();
        let at = level.entities.store.get(id).unwrap().pos();
        let golem = "id:\"minecraft:iron_golem\",NoAI:1b";
        for (uuid, data) in [
            (crystal, "id:\"minecraft:end_crystal\""),
            (near[0], golem),
            (near[1], golem),
        ] {
            let data = format!(
                "{{{data},NoGravity:1b,Pos:[{}d,{}d,{}d]}}",
                at.x + 2.0,
                at.y + up,
                at.z
            );
            let data = soulshale_nbt::snbt::parse_compound(&data).unwrap();
            assert!(level.load_entity(data.with("UUID", soulshale_nbt::Tag::uuid(uuid))));
        }
    });
    SEEN.lock().unwrap().clear();
    SOURCES.lock().unwrap().clear();
}

/// The events since [`place_crystal`], each with what it names as exploded.
fn events() -> Vec<((bool, u128), u128)> {
    let seen = std::mem::take(&mut *SEEN.lock().unwrap());
    let sources = std::mem::take(&mut *SOURCES.lock().unwrap());
    seen.into_iter().zip(sources).collect()
}

/// A crystal is gone once it explodes, but every damage and push of its explosion names it.
fn crystal_is_named_to_the_last(server: &mut Server, player: u128) {
    place_crystal(server, player, 130.0, CRYSTAL, NEAR);
    server.run_console_command("damage 00000000-0000-0000-0000-00000000000c 1");
    server.step_once();
    let blast = |uuid| [((true, uuid), CRYSTAL), ((false, uuid), CRYSTAL)];
    let expected = [
        vec![((true, CRYSTAL), 0)],
        NEAR.map(blast).concat(),
        vec![((false, BLOCKS), CRYSTAL)],
    ];
    assert_eq!(events(), expected.concat());
    on(server, WorldId(0), |w| {
        assert_eq!(w.entities().store.by_uuid(CRYSTAL), None);
    });
}

/// The explosions a handler sets off leave the running one alone, and each is over before the
/// next: every damage and push names its source, and the push comes after the damage.
fn explosions_of_a_handler_come_one_by_one(server: &mut Server, player: u128) {
    place_crystal(server, player, 160.0, SECOND, NESTED);
    place_crystal(server, player, 190.0, HURT[0], BESIDE[0]);
    place_crystal(server, player, 220.0, HURT[1], BESIDE[1]);
    server.run_console_command("damage 00000000-0000-0000-0000-00000000000f 1");
    server.step_once();
    let expected = [
        crystal(SECOND, NESTED),
        vec![((true, FAR), 0), ((false, FAR), 0)],
        crystal(HURT[0], BESIDE[0]),
        crystal(HURT[1], BESIDE[1]),
    ];
    assert_eq!(events(), expected.concat());
}

/// Each command of a function ends the explosion it sets off before the next one runs.
fn explosions_of_a_function_come_one_by_one(server: &mut Server, player: u128) {
    place_crystal(server, player, 250.0, BY_COMMAND[0], ASIDE[0]);
    place_crystal(server, player, 280.0, BY_COMMAND[1], ASIDE[1]);
    server.run_console_command("function trial:both");
    server.step_once();
    let expected = [
        crystal(BY_COMMAND[0], ASIDE[0]),
        crystal(BY_COMMAND[1], ASIDE[1]),
    ];
    assert_eq!(events(), expected.concat());
}

/// The events of a crystal's explosion beside `near`.
fn crystal(source: u128, near: [u128; 2]) -> Vec<((bool, u128), u128)> {
    let pair = |uuid| [((true, uuid), source), ((false, uuid), source)];
    [
        vec![((true, source), 0)],
        near.map(pair).concat(),
        vec![((false, BLOCKS), source)],
    ]
    .concat()
}
