//! A plugin's generator takes an existing world over, and nothing else about the world changes.

use soulshale_abi::blocks::set_mode;
use soulshale_base::ChunkPos;
use soulshale_plugin::prelude::{ConcurrentPlugin, Load};
use soulshale_plugin::{Concurrent, slots::Generator};
use soulshale_plugin_host::GlobalWorlds as _;
use soulshale_plugin_host::api::{BlocksRead, BlocksWrite, ChunksWrite, Result as ApiResult};
use soulshale_storage::level_dat::LevelData;

use super::chosen_chunks::aside;
use super::trim_own_generator_tests::Floor;
use super::unload_writes::creator;
use super::*;

const PLOTS: &str = "plots";
const OLD: ChunkPos = ChunkPos::new(0, 0);
const NEW: ChunkPos = ChunkPos::new(40, 40);

struct Plots;

impl ConcurrentPlugin for Plots {
    fn load(_: &mut Load<Self, Concurrent>) -> soulshale_plugin::Result<Self> {
        Generator::named(PLOTS).register(|_| Ok(Box::new(Floor)))?;
        Ok(Self)
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Plots>>()
}

fn state(block: soulshale_data::block::BlockId) -> u32 {
    u32::from(block.default_state().0)
}

/// Opens the world `lands` with `generator`, which replaces the one `replaces` names.
fn open(server: &mut Server, generator: &str, replaces: Option<&str>) -> ApiResult<WorldId> {
    let creator = WorldCreator {
        generator,
        replaces,
        ..creator("lands")
    };
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    let index = worlds.open_world(&creator, true)?;
    Ok(WorldId(u16::try_from(index).unwrap()))
}

/// The lowest block of `chunk`, in whose place `block` goes if any.
fn lowest(server: &mut Server, world: WorldId, chunk: ChunkPos, block: Option<u32>) -> u32 {
    let mut found = 0;
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    worlds.with_world(u32::from(world.0), &mut |w| {
        let handle = w.handle();
        ChunksWrite::load(w, handle, chunk.x, chunk.z).unwrap();
        let at = soulshale_abi::BlockPos {
            x: chunk.x * 16,
            y: -64,
            z: chunk.z * 16,
        };
        found = BlocksRead::get(w, handle, at).unwrap();
        if let Some(block) = block {
            BlocksWrite::set(w, handle, at, block, set_mode::NO_PHYSICS).unwrap();
        }
        status::OK
    });
    found
}

fn unload(server: &mut Server, world: WorldId) {
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    let mut handle = None;
    worlds.with_world(u32::from(world.0), &mut |w| {
        handle = Some(w.handle());
        status::OK
    });
    worlds.unload_now(handle.unwrap(), true).unwrap();
}

#[test]
fn a_plugin_takes_an_existing_world_over() {
    let name = "a_plugin_takes_an_existing_world_over";
    if !own_process::is_own(module_path!(), name) {
        return;
    }
    let dir = new_dir("taken-over");
    write_config(&dir, "");
    let manifest = "id = \"plots\"\nname = \"plots\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"plots\"\nthreading = \"concurrent\"\n";
    let mut server = start_with(&dir, true, |b| b.linked = Some((manifest, entry))).unwrap();
    drop(std::panic::take_hook());
    let [stone, gold] = [
        soulshale_data::block::ids::STONE,
        soulshale_data::block::ids::GOLD_BLOCK,
    ]
    .map(state);
    let folder = dir.join("world/dimensions/minecraft/lands");
    let settings = || fs::read(folder.join("data/minecraft/world_gen_settings.dat")).unwrap();
    let level = || fs::read(folder.join("level.dat")).unwrap();
    let code = |opened: ApiResult<WorldId>| opened.map(drop).map_err(|e| e.code);

    let lands = open(&mut server, "void", None).unwrap();
    lowest(&mut server, lands, OLD, Some(gold));
    let mine = "plugin:plots:small";
    // Not while it is loaded, and only by a plugin's generator.
    let loaded = open(&mut server, mine, Some("server"));
    assert_eq!(code(loaded), Err(status::DENIED));
    let spec = crate::worlds::WorldSpec::from_creator(&WorldCreator {
        generator: mine,
        replaces: Some("server"),
        ..creator("lands")
    })
    .unwrap();
    assert!(server.open_world_in_background(&spec, false).is_err());
    let flat = open(&mut server, "flat", Some("server"));
    assert_eq!(code(flat), Err(status::INVALID_ARGUMENT));
    unload(&mut server, lands);

    // The wrong generator named, one that is not missing, and a new one that is.
    let before = (settings(), level());
    for (generator, from, why) in [
        (mine, "bukkit:Old", "has the generator server"),
        (mine, "", "has the generator server"),
        ("plugin:gone", "server", "is missing"),
    ] {
        let refused = open(&mut server, generator, Some(from)).unwrap_err();
        assert!(refused.message().contains(why), "{refused:?}");
        assert!((settings(), level()) == before, "{generator} {from}");
    }

    let taken = open(&mut server, mine, Some("server")).unwrap();
    let found = [OLD, NEW].map(|chunk| lowest(&mut server, taken, chunk, None));
    assert_eq!(found, [gold, stone]);
    unload(&mut server, taken);
    assert_eq!(settings(), before.0);

    // It stays, and the plugin may not remove the chunks its generator did not make.
    let again = open(&mut server, "void", None).unwrap();
    let stored = LevelData::read(&folder).unwrap().unwrap();
    let stored = stored.generator("minecraft:lands").unwrap();
    assert_eq!((&*stored.generator, &*stored.replaced), (mine, "server"));
    let refused = aside(&mut server, move |trim| trim.run_create(PLOTS, again));
    assert_eq!(
        refused.map(drop).map_err(|e| e.code),
        Err(status::UNSUPPORTED)
    );
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
