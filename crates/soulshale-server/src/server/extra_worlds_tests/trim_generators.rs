//! Trims refuse the worlds a plugin's generator makes, each by its own generator.

use soulshale_plugin_bridge::TrimPorts;
use soulshale_storage::level_dat::GeneratorRecord;

use super::*;

#[test]
fn trims_leave_extra_worlds_of_a_plugins_generator_alone() {
    let (dir, mut server) = start(
        "trim-generators",
        "[extra-worlds.plots]\ngenerator = \"void\"\n\n[extra-worlds.mine]\ngenerator = \"void\"\n",
    );
    let dims = server.global.world.dimensions.clone();
    let [plots, mine] = ["minecraft:plots", "minecraft:mine"].map(|w| dims.world(w).unwrap());
    // Every world remembers what it was built with. A plugin registers its generator before the
    // server starts, so a test cannot build a world with one.
    for world in dims.worlds() {
        assert_eq!(dims.generator(world).unwrap().generator, "", "{world:?}");
    }
    let lands = GeneratorRecord {
        generator: "plugin:lands:small".to_owned(),
        engine: String::new(),
        replaced: String::new(),
    };
    dims.set_generator(plots, &lands);
    let trim = &**server.frame();
    assert_eq!(trim.generator(plots).unwrap(), lands.generator);
    assert_eq!(TrimPorts::world(trim, plots).unwrap().plugin_generator, 1);
    let refused = trim.run_create("trimmer", plots).map_err(|e| e.code);
    assert_eq!(refused, Err(status::UNSUPPORTED));
    for world in [WorldId(0), mine] {
        assert_eq!(TrimPorts::world(trim, world).unwrap().plugin_generator, 0);
    }

    // Loaded again, it is asked what it is built with now.
    let spec = crate::worlds::WorldSpec::from_config(&server.config.extra_worlds[0]).unwrap();
    server.unload_world(plots, true).unwrap();
    let plots = server.open_world(&spec, false).unwrap();
    assert_eq!(server.frame().generator(plots).unwrap(), "");
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
