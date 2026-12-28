//! Trims refuse the worlds the plugin in the `chunk-generator` slot makes, except for that plugin.

use std::sync::Arc;

use soulshale_abi::trim::trim_keep;
use soulshale_base::ChunkPos;
use soulshale_chunk::slots::{ChunkGenerator, ChunkGeneratorProvider, FlatGenerator, WorldInfo};
use soulshale_plugin::Concurrent;
use soulshale_plugin::prelude::{ConcurrentPlugin, Load};
use soulshale_plugin::slots::Generator;
use soulshale_plugin_bridge::TrimPorts;
use soulshale_plugin_host::GlobalWorlds as _;
use soulshale_plugin_host::api::ChunksWrite;
use soulshale_storage::trim::trash::RunDir;

use super::chosen_chunks::{aside, let_go};
use super::trim_own_generator_tests::Floor;
use super::*;
use crate::server::builder::GeneratorWrap;

const FILLER: &str = "filler";
const CHOSEN: ChunkPos = ChunkPos::new(40, 40);
const REFUSED: std::result::Result<(), i32> = Err(status::UNSUPPORTED);
/// The world the plugin leaves to the server's own generator.
const LEFT: &str = "minecraft:left";

struct Filler;

impl ConcurrentPlugin for Filler {
    fn load(_: &mut Load<Self, Concurrent>) -> soulshale_plugin::Result<Self> {
        Generator::named(FILLER)
            .replace()
            .register(|_| Ok(Box::new(Floor)))?;
        Ok(Self)
    }
}

/// The plugin's provider when the plugin makes no generator for [`LEFT`], which the SDK cannot say.
struct Leaves(Box<dyn ChunkGeneratorProvider>);

impl ChunkGeneratorProvider for Leaves {
    fn create(&self, world: &WorldInfo) -> std::result::Result<Arc<dyn ChunkGenerator>, String> {
        if world.dimension == LEFT {
            return Ok(Arc::new(FlatGenerator::classic(world)));
        }
        self.0.create(world)
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Filler>>()
}

#[test]
fn trims_leave_the_worlds_of_the_plugin_in_the_generator_slot_alone() {
    let name = "trims_leave_the_worlds_of_the_plugin_in_the_generator_slot_alone";
    if !own_process::is_own(module_path!(), name) {
        return;
    }
    let dir = new_dir("trim-slot-generator");
    write_config(
        &dir,
        "[extra-worlds.lands]\ngenerator = \"void\"\n\n[extra-worlds.left]\ngenerator = \"void\"\n",
    );
    let manifest = "id = \"filler\"\nname = \"filler\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"filler\"\nthreading = \"concurrent\"\nprovides = [\"chunk-generator\"]\n";
    let mut server = start_with(&dir, true, |b| {
        b.linked = Some((manifest, entry));
        b.wrap_generator = Some(GeneratorWrap(Box::new(|slot| Box::new(Leaves(slot)))));
    })
    .unwrap();
    drop(std::panic::take_hook());
    server.set_pause_when_empty(0);
    let dims = server.global.world.dimensions.clone();
    let [lands, left] = ["minecraft:lands", LEFT].map(|w| dims.world(w).unwrap());
    let folder = server
        .frame()
        .operator
        .dir()
        .join(soulshale_storage::trim::DIR);

    for (world, generator) in [
        (WorldId(0), "chunk-generator:filler"),
        (lands, "chunk-generator:filler"),
        (left, ""),
    ] {
        let trim = &**server.frame();
        assert_eq!(trim.generator(world).unwrap(), generator);
        let facts = TrimPorts::world(trim, world).unwrap();
        assert_eq!(facts.plugin_generator, u32::from(!generator.is_empty()));
    }

    // A trim everybody may use, for `/trim`'s way and for chosen chunks.
    let shared = RunDir::create(&folder, "minecraft:lands").unwrap();
    shared.write_meta(&serde_json::json!({})).unwrap();
    let shared = shared.id();
    let mut choose = |plugin: &'static str, run: &str| {
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        worlds.with_world(u32::from(lands.0), &mut |w| {
            let handle = w.handle();
            ChunksWrite::load(w, handle, CHOSEN.x, CHOSEN.z).unwrap();
            status::OK
        });
        drop(worlds);
        let_go(&mut server, lands, &[CHOSEN]);
        let run = run.to_owned();
        aside(&mut server, move |trim| {
            let mut results = [u32::MAX];
            trim.remove_chosen(plugin, lands, &run, (1, 1), &[CHOSEN], &mut results)
                .map(|done| (done.removed, results[0]))
                .map_err(|e| e.code)
        })
    };
    assert_eq!(choose("editor", &shared).map(drop), REFUSED);
    assert_eq!(choose(FILLER, &shared), Ok((1, trim_keep::NONE)));
    for plugin in [FILLER, "editor"] {
        let run = shared.clone();
        let refused = aside(&mut server, move |trim| {
            trim.remove(plugin, lands, &run, (1, 1), vec![(CHOSEN, 0)], i64::MAX)
        });
        assert_eq!(refused.map(drop).map_err(|e| e.code), REFUSED, "{plugin}");
    }
    let mut create = |plugin: &'static str, world| {
        let made = aside(&mut server, move |trim| trim.run_create(plugin, world));
        made.map(drop).map_err(|e| e.code)
    };
    assert_eq!(create("editor", lands), REFUSED);
    assert_eq!(create(FILLER, lands), Ok(()));
    assert_eq!(create("editor", left), Ok(()));

    // Without the plugin the worlds would get no new chunks: it cannot be turned off.
    let host = server.global.plugin.plugins.clone();
    let mut worlds = lent::LentWorlds::new(&mut server);
    let off = host.turn_off(FILLER, &mut worlds, Box::new(|_| ()));
    assert!(off.unwrap_err().contains("it generates terrain"));
    drop(worlds);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
