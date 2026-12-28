//! `generator_flag::STANDALONE_CHUNKS`: only the finished chunks of such a generator are in the
//! files, and the others are made again.

use soulshale_base::{BlockPos, ChunkPos};
use soulshale_plugin::Concurrent;
use soulshale_plugin::prelude::{ConcurrentPlugin, Load};
use soulshale_plugin::slots::Generator;
use soulshale_plugin_host::GlobalWorlds as _;
use soulshale_plugin_host::api::{BlocksRead, ChunksWrite};
use soulshale_storage::region::RegionFile;

use super::super::travel::on;
use super::super::trim_own_generator_tests::Floor;
use super::super::unload_writes::creator;
use super::super::*;

const PLOT: ChunkPos = ChunkPos::new(20, 20);
const BESIDE: ChunkPos = ChunkPos::new(21, 20);

struct Plots;

impl ConcurrentPlugin for Plots {
    fn load(_: &mut Load<Self, Concurrent>) -> soulshale_plugin::Result<Self> {
        Generator::named("alone")
            .standalone_chunks()
            .register(|_| Ok(Box::new(Floor)))?;
        Generator::named("plain").register(|_| Ok(Box::new(Floor)))?;
        Ok(Self)
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Plots>>()
}

/// Opens the world with that generator and loads `chunk`; the lowest block in it.
fn open(server: &mut Server, name: &str, new: bool, chunk: ChunkPos) -> (WorldHandle, u32) {
    let generator = format!("plugin:{name}");
    let creator = WorldCreator {
        generator: &generator,
        ..creator(name)
    };
    let mut worlds = lent::LentWorlds::new(server);
    worlds.lend();
    let index = worlds.open_world(&creator, new).unwrap();
    let mut found = None;
    worlds.with_world(index, &mut |w| {
        let world = w.handle();
        ChunksWrite::load(w, world, chunk.x, chunk.z).unwrap();
        let at = soulshale_abi::BlockPos {
            x: chunk.x * 16,
            y: -64,
            z: chunk.z * 16,
        };
        found = Some((world, BlocksRead::get(w, world, at).unwrap()));
        status::OK
    });
    found.unwrap()
}

/// The chunks around [`PLOT`] in the world's files.
fn stored(dir: &Path, world: &str) -> Vec<ChunkPos> {
    let file = dir.join(format!(
        "world/dimensions/minecraft/{world}/region/r.0.0.mca"
    ));
    let region = RegionFile::open(&file, false).unwrap().expect("the file");
    let near = (10..31).flat_map(|x| (10..31).map(move |z| ChunkPos::new(x, z)));
    near.filter(|&chunk| region.contains(chunk)).collect()
}

/// `/save-all flush`.
fn save_flushed(server: &mut Server) {
    let (done, result) = std::sync::mpsc::channel();
    let then = Box::new(move |ok: std::result::Result<(), _>| done.send(ok.is_ok()).unwrap());
    server.save_everything(true, true, Some(then));
    let deadline = Instant::now() + WAIT;
    loop {
        if let Ok(ok) = result.try_recv() {
            assert!(ok, "the save says it is not complete");
            assert!(server.global.world.level.writer().publish_now());
            return;
        }
        assert!(Instant::now() < deadline, "the save waits");
        server.step_once();
    }
}

#[test]
fn only_finished_chunks_of_a_generator_whose_chunks_stand_alone_are_saved() {
    let name = "only_finished_chunks_of_a_generator_whose_chunks_stand_alone_are_saved";
    if !own_process::is_own(module_path!(), name) {
        return;
    }
    let dir = new_dir("standalone-chunks");
    write_config(&dir, "[storage]\nworld-format = \"anvil\"\n");
    let manifest = "id = \"plots\"\nname = \"plots\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"plots\"\nthreading = \"concurrent\"\n";
    let mut server = start_with(&dir, true, |b| b.linked = Some((manifest, entry))).unwrap();
    drop(std::panic::take_hook());
    server.set_pause_when_empty(0);
    let stone = u32::from(soulshale_data::block::ids::STONE.default_state().0);
    for name in ["alone", "plain"] {
        let alone = name == "alone";
        let (world, floor) = open(&mut server, name, true, PLOT);
        assert_eq!(floor, stone, "{name}");
        // Near [`BESIDE`], but its updates do not load that chunk.
        let lamp = BlockPos::new(PLOT.x * 16 + 14, 100, PLOT.z * 16 + 8);
        server.run_console_command(&format!(
            "execute in minecraft:{name} run setblock {} {} {} glowstone",
            lamp.x, lamp.y, lamp.z
        ));
        save_flushed(&mut server);
        assert_eq!(stored(&dir, name) == [PLOT], alone, "{name}");
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        assert_eq!(worlds.unload_now(world, true), Ok(()), "{name}");
        drop(worlds);
        save_flushed(&mut server);
        assert_eq!(stored(&dir, name) == [PLOT], alone, "{name}: unloaded");

        // One of the chunks that were unfinished then.
        assert_eq!(open(&mut server, name, false, BESIDE).1, stone, "{name}");
        let dimensions = &server.global.world.dimensions;
        let id = dimensions.world(&format!("minecraft:{name}")).unwrap();
        let lit = BlockPos::new(lamp.x + 2, lamp.y, lamp.z);
        let light = on(&mut server, id, |w| w.level_mut().light(lit).1);
        assert_eq!(light, 13, "{name}: the light of the saved lamp comes over");
        save_flushed(&mut server);
        assert_eq!(stored(&dir, name) == [PLOT, BESIDE], alone, "{name}: again");
        assert!(stored(&dir, name).contains(&BESIDE), "{name}: again");
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
