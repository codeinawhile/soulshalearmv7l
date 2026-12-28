//! A plugin removes chunks of a world its own generator makes; nobody else does.

use std::sync::atomic::{AtomicBool, Ordering};

use soulshale_abi::slots::{GenStepMask, gen_step};
use soulshale_abi::trim::trim_keep;
use soulshale_base::ChunkPos;
use soulshale_plugin::prelude::{ConcurrentPlugin, Load};
use soulshale_plugin::slots::{ChunkGenerator, GenChunkView, Generator};
use soulshale_plugin::{Concurrent, Error};
use soulshale_plugin_bridge::TrimPorts;
use soulshale_plugin_host::GlobalWorlds as _;
use soulshale_plugin_host::api::{BlocksRead, BlocksWrite, ChunksWrite};
use soulshale_storage::level_dat::GeneratorRecord;
use soulshale_storage::trim::trash::RunDir;

use super::chosen_chunks::{aside, let_go};
use super::travel::on;
use super::*;

const PLOTS: &str = "plots";
const DIMENSION: &str = "minecraft:lands";
const CHOSEN: ChunkPos = ChunkPos::new(40, 40);
/// A block of the chosen chunk's lowest layer, which the generator fills.
const FLOOR: soulshale_abi::BlockPos = soulshale_abi::BlockPos {
    x: 648,
    y: -64,
    z: 648,
};
const REFUSED: std::result::Result<(), i32> = Err(status::UNSUPPORTED);

/// Whether the generator fails from now on.
static FAILS: AtomicBool = AtomicBool::new(false);

fn state(block: soulshale_data::block::BlockId) -> u32 {
    u32::from(block.default_state().0)
}

/// Stone in the lowest layer.
pub(super) struct Floor;

impl ChunkGenerator for Floor {
    fn steps(&self) -> GenStepMask {
        GenStepMask {
            size: soulshale_plugin::record_size::<GenStepMask>(),
            built_in: 0,
            plugin: gen_step::NOISE,
        }
    }

    fn step(&self, _: u32, chunks: &mut [GenChunkView<'_>]) -> soulshale_plugin::Result<()> {
        if FAILS.load(Ordering::Relaxed) {
            return Err(Error::msg("told to fail"));
        }
        for chunk in chunks {
            let layer = chunk.width() * chunk.width();
            chunk.blocks()[..layer].fill(state(soulshale_data::block::ids::STONE));
        }
        Ok(())
    }
}

struct Plots;

impl ConcurrentPlugin for Plots {
    fn load(_: &mut Load<Self, Concurrent>) -> soulshale_plugin::Result<Self> {
        for name in [PLOTS, "bukkit"] {
            Generator::named(name).register(|_| Ok(Box::new(Floor)))?;
        }
        Ok(Self)
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Plots>>()
}

/// Removes the chosen chunk for `plugin` into `run`: how many went and what became of it.
fn choose(
    server: &mut Server,
    world: WorldId,
    plugin: &'static str,
    run: &str,
) -> std::result::Result<(u64, u32), i32> {
    let_go(server, world, &[CHOSEN]);
    let run = run.to_owned();
    aside(server, move |trim| {
        let mut results = [u32::MAX];
        trim.remove_chosen(plugin, world, &run, (1, 1), &[CHOSEN], &mut results)
            .map(|done| (done.removed, results[0]))
            .map_err(|e| e.code)
    })
}

/// Loads the chosen chunk, sets `block` in its floor if any, and reads what was there before.
fn floor(server: &mut Server, world: WorldId, block: Option<u32>) -> u32 {
    let mut found = 0;
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    worlds.with_world(u32::from(world.0), &mut |w| {
        let handle = w.handle();
        ChunksWrite::load(w, handle, CHOSEN.x, CHOSEN.z).unwrap();
        found = BlocksRead::get(w, handle, FLOOR).unwrap();
        if let Some(block) = block {
            let mode = soulshale_abi::blocks::set_mode::NO_PHYSICS;
            BlocksWrite::set(w, handle, FLOOR, block, mode).unwrap();
        }
        status::OK
    });
    found
}

#[test]
fn a_plugin_removes_chosen_chunks_of_its_own_generator() {
    let name = "a_plugin_removes_chosen_chunks_of_its_own_generator";
    if !own_process::is_own(module_path!(), name) {
        return;
    }
    let dir = new_dir("trim-own-generator");
    write_config(
        &dir,
        "[extra-worlds.lands]\ngenerator = \"plugin:plots:small\"\n",
    );
    let manifest = "id = \"plots\"\nname = \"plots\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"plots\"\nthreading = \"concurrent\"\n";
    let mut server = start_with(&dir, true, |b| b.linked = Some((manifest, entry))).unwrap();
    drop(std::panic::take_hook());
    server.set_pause_when_empty(0);
    let dims = server.global.world.dimensions.clone();
    let lands = dims.world(DIMENSION).unwrap();
    let create = |server: &mut Server, plugin: &'static str| {
        aside(server, move |trim| trim.run_create(plugin, lands)).map_err(|e| e.code)
    };
    let [stone, gold] = [
        soulshale_data::block::ids::STONE,
        soulshale_data::block::ids::GOLD_BLOCK,
    ]
    .map(state);
    let facts = TrimPorts::world(&**server.frame(), lands).unwrap();
    assert_eq!(facts.plugin_generator, 1);

    // Removed, made again by the generator, removed again: the first one comes back.
    assert_eq!(floor(&mut server, lands, Some(gold)), stone);
    let first = create(&mut server, PLOTS).unwrap();
    let removed = Ok((1, trim_keep::NONE));
    assert_eq!(choose(&mut server, lands, PLOTS, &first), removed);
    assert_eq!(floor(&mut server, lands, None), stone);
    let second = create(&mut server, PLOTS).unwrap();
    assert_eq!(choose(&mut server, lands, PLOTS, &second), removed);
    let run = first.clone();
    let restored = aside(&mut server, move |trim| trim.restore(PLOTS, lands, &run, 0)).unwrap();
    assert_eq!((restored.restored, restored.present), (1, 0));
    assert_eq!(floor(&mut server, lands, None), gold);

    // Another plugin, also with a trim it may use, and the rules' removal for both.
    let folder = server
        .frame()
        .operator
        .dir()
        .join(soulshale_storage::trim::DIR);
    let shared = RunDir::create(&folder, DIMENSION).unwrap();
    shared.write_meta(&serde_json::json!({})).unwrap();
    let shared = shared.id();
    assert_eq!(create(&mut server, "editor").map(drop), REFUSED);
    let refused = choose(&mut server, lands, "editor", &shared);
    assert_eq!(refused.map(drop), REFUSED);
    for plugin in [PLOTS, "editor"] {
        let run = shared.clone();
        let refused = aside(&mut server, move |trim| {
            trim.remove(plugin, lands, &run, (1, 1), vec![(CHOSEN, 0)], i64::MAX)
        });
        assert_eq!(refused.map(drop).map_err(|e| e.code), REFUSED, "{plugin}");
    }

    // The Open Bukkit Layer's generator stands for every Bukkit plugin, and one nobody
    // registered makes nothing.
    let own = dims.generator(lands).unwrap();
    for other in ["bukkit:Plots", "plugin:bukkit:Plots", "plugin:gone"] {
        let record = GeneratorRecord {
            generator: other.to_owned(),
            engine: own.engine.clone(),
            replaced: String::new(),
        };
        dims.set_generator(lands, &record);
        assert_eq!(create(&mut server, PLOTS).map(drop), REFUSED, "{other}");
    }
    dims.set_generator(lands, &own);
    assert!(create(&mut server, PLOTS).is_ok());

    // Failed, it makes no new chunks: the chosen one stays.
    FAILS.store(true, Ordering::Relaxed);
    on(&mut server, lands, |w| {
        w.level_mut().set_chunk_forced(ChunkPos::new(90, 90), true)
    });
    let host = server.global.plugin.plugins.clone();
    let deadline = Instant::now() + WAIT;
    while host.generator_failures().is_empty() {
        assert!(Instant::now() < deadline, "the generator fails");
        server.step_once();
    }
    assert_eq!(create(&mut server, PLOTS).map(drop), REFUSED);
    let refused = choose(&mut server, lands, PLOTS, &second);
    assert_eq!(refused.map(drop), REFUSED);
    assert_eq!(floor(&mut server, lands, None), gold);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
