use super::*;

/// A Nether's generator: netherrack up to y 31, a bedrock roof at y 127.
struct Roofed;

impl soulshale_chunk::slots::ChunkGeneratorProvider for Roofed {
    fn create(
        &self,
        world: &soulshale_chunk::slots::WorldInfo,
    ) -> Result<Arc<dyn soulshale_chunk::slots::ChunkGenerator>, String> {
        use soulshale_data::block::ids;
        let layers: Vec<_> = (world.min_y..=127)
            .map(|y| match y {
                ..32 => ids::NETHERRACK.default_state().0,
                127 => ids::BEDROCK.default_state().0,
                _ => world.air,
            })
            .collect();
        Ok(Arc::new(soulshale_chunk::slots::FlatGenerator::new(
            world, &layers,
        )))
    }
}

/// A new world of a dimension type with a ceiling (a Nether a plugin creates, Multiverse's
/// `/mv create <name> nether`) searches its spawn below the roof from the generator's spawn
/// height (`setInitialSpawn`, `hasCeiling`), as Paper does, not on the bedrock roof.
#[test]
fn a_new_nether_searches_its_spawn_below_the_roof() {
    let (dir, mut server) = start("nether-spawn", "");
    server.factory.generator = Box::new(Roofed);
    let spec = crate::worlds::WorldSpec {
        name: "Netherw".to_owned(),
        environment: Environment::Nether,
        generator: "normal".to_owned(),
        seed: Some(7),
        generate_structures: true,
        dimension_type: None,
        spawn: None,
        base: String::new(),
    };
    let nether = server.open_world_in_background(&spec, true).unwrap();
    server.step_until_loaded(nether);
    let spawn = soulshale_storage::level_dat::LevelData::read(
        &dir.join("world/dimensions/minecraft/netherw"),
    )
    .unwrap()
    .and_then(|l| l.spawn)
    .expect("the searched spawn");
    assert_eq!(spawn.pos, [0, 32, 0]);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
