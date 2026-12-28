//! The spawn a new world searches (`MinecraftServer.setInitialSpawn`, #554) for `level-seed=1`.
//! The column it picks lies under trees of neighbouring chunks, so the height depends on the
//! order in which chunks are decorated: Vanilla 26.3 itself wrote Y 78, 78, 78, 74 and 70 in
//! five runs, Vanilla 26.4.1 Y 78, 70, 70, 78 and 78 (its Y 78 runs have the birch leaves at
//! Y 74 to 77 and leaf litter facing south below them, the Y 70 runs neither; Paper's own chunk
//! system writes Y 70 with leaf litter facing west), and Y 74, 74, 74 and 70 on a busy machine.
//! Most seeds have no such tree: [`STEADY`] are some whose spawn Vanilla repeats. The search
//! decorates in Vanilla's order in every profile (the `balanced` profile otherwise decorates in
//! its own order), which gives Vanilla's most frequent result.

#![allow(
    clippy::unwrap_used,
    reason = "tests may unwrap, index and do unchecked arithmetic on the values they build"
)]

use std::path::{Path, PathBuf};

use soulshale_server::{Server, ServerBuilder, VanillaPack};
use soulshale_storage::level_dat::LevelData;

/// The spawn of a new default overworld with `level-seed=1` in Vanilla's order of features
/// steps, the most frequent one of Vanilla 26.3 and 26.4.1.
const VANILLA_SEED_1: [i32; 3] = [160, 78, 160];

/// Seeds whose spawn Vanilla 26.4.1 wrote the same in three fresh worlds each: at the origin and
/// far from it, low and on mountains, in every quarter of the map.
const STEADY: [(i64, [i32; 3]); 8] = [
    (2, [-32, 66, 0]),
    (4, [-128, 71, 16]),
    (6, [-64, 72, 512]),
    (8, [0, 116, 0]),
    (12, [-16, 71, -48]),
    (-1, [496, 69, 384]),
    (-77, [96, 65, -224]),
    (-5_551_234, [400, 62, 256]),
];

/// A new server folder with `level-seed=1` in `profile` (`name` keeps tests apart).
fn new_world(profile: &str, name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "soulshale-initial-spawn-{name}-{profile}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("eula.txt"), "eula=true\n").unwrap();
    std::fs::write(
        dir.join("server.properties"),
        "level-seed=1\nview-distance=2\nsimulation-distance=2\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("soulshale.toml"),
        format!("profile = \"{profile}\"\n"),
    )
    .unwrap();
    let cache = std::env::var_os("SOULSHALE_CACHE").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/vanilla-cache"),
        PathBuf::from,
    );
    let cache = std::fs::canonicalize(&cache).unwrap_or(cache);
    #[cfg(unix)]
    std::os::unix::fs::symlink(&cache, dir.join("cache")).unwrap();
    dir
}

fn start(dir: &Path) -> Server {
    start_with(dir, false)
}

fn start_with(dir: &Path, bonus_chest: bool) -> Server {
    let mut builder = ServerBuilder::new(dir);
    builder
        .vanilla_pack(VanillaPack::Download)
        .network(false)
        .bonus_chest(bonus_chest);
    builder.start().unwrap()
}

/// Writes the data pack `name` with the function `run` in the function tag `tag`, and the
/// function `other` beside it.
fn write_pack(dir: &Path, name: &str, tag: &str, run: &str, other: &str) {
    let pack = dir.join("world/datapacks").join(name);
    let functions = pack.join("data").join(name).join("function");
    std::fs::create_dir_all(pack.join("data/minecraft/tags/function")).unwrap();
    std::fs::create_dir_all(&functions).unwrap();
    std::fs::write(
        pack.join("pack.mcmeta"),
        r#"{"pack": {"description": "test", "min_format": 121, "max_format": 121}}"#,
    )
    .unwrap();
    std::fs::write(
        pack.join(format!("data/minecraft/tags/function/{tag}.json")),
        format!(r#"{{"values": ["{name}:run"]}}"#),
    )
    .unwrap();
    std::fs::write(functions.join("run.mcfunction"), run).unwrap();
    std::fs::write(functions.join("other.mcfunction"), other).unwrap();
}

/// The score of `holder` in the objective `o`, 0 without one.
fn score(server: &Server, holder: &str) -> i32 {
    let (scores, _) = server.scores_and_storage();
    let mut scores = scores.iter();
    scores
        .find(|(objective, h, _, _)| objective == "o" && h == holder)
        .map_or(0, |line| line.2)
}

/// `--bonusChest`: one chest in the chunk of the searched spawn of a new world, and no second
/// one at the next start. The pack counts the chests it turns into gold, then the gold.
#[test]
fn a_new_world_gets_one_bonus_chest() {
    let dir = new_world("balanced", "bonus-chest");
    let [x, _, z] = VANILLA_SEED_1;
    let area = format!("{x} 60 {z} {} 100 {}", x + 15, z + 15);
    let turn = |from: &str, to: &str| {
        format!(
            "execute store result score now o run fill {area} {to} replace {from}\n\
             scoreboard players operation {from} o += now o\n"
        )
    };
    let run = format!(
        "scoreboard objectives add o dummy\nforceload add {x} {z}\n{}{}",
        turn("gold_block", "diamond_block"),
        turn("chest", "gold_block")
    );
    write_pack(&dir, "bonus", "tick", &run, "");
    for counted in ["chest", "gold_block"] {
        let mut server = start_with(&dir, true);
        for _ in 0..2000 {
            server.step();
            if score(&server, counted) > 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(score(&server, "chest"), 1);
        assert_eq!(score(&server, counted), 1);
        server.stop();
        server.run();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// `function … with storage` in a world that ticks on its own thread gets the values of the
/// moment it is called, not what the caller writes next.
#[test]
fn functions_in_other_worlds_get_the_storage_of_their_call() {
    let dir = new_world("balanced", "storage-values");
    let toml = "profile = \"balanced\"\n[performance.tick]\nparallel-dimensions = true\n";
    std::fs::write(dir.join("soulshale.toml"), toml).unwrap();
    write_pack(
        &dir,
        "values",
        "tick",
        "scoreboard objectives add o dummy\n\
         data modify storage values:s v set value 1\n\
         execute in minecraft:the_nether run function values:other with storage values:s\n\
         data modify storage values:s v set value 2\n",
        "$scoreboard players add got$(v) o 1\n",
    );
    let mut server = start(&dir);
    for _ in 0..20 {
        server.step();
    }
    let got = (score(&server, "got1"), score(&server, "got2"));
    server.stop();
    server.run();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(got.0 > 0 && got.1 == 0, "{got:?}");
}

/// Starts a server on a new world with `level-seed=<seed>` in `profile`, stops it and reads the
/// spawn it wrote to `level.dat`.
fn initial_spawn(profile: &str, seed: i64) -> [i32; 3] {
    let dir = new_world(profile, &format!("level{seed}"));
    std::fs::write(
        dir.join("server.properties"),
        format!("level-seed={seed}\nview-distance=2\nsimulation-distance=2\n"),
    )
    .unwrap();
    let mut server = start(&dir);
    server.stop();
    server.run();
    let spawn = LevelData::read(&dir.join("world"))
        .unwrap()
        .and_then(|level| level.spawn)
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(spawn.dimension, "minecraft:overworld");
    spawn.pos
}

#[test]
fn vanilla_profile_spawn_is_vanillas() {
    assert_eq!(initial_spawn("vanilla", 1), VANILLA_SEED_1);
}

#[test]
fn balanced_profile_spawn_is_vanillas() {
    assert_eq!(initial_spawn("balanced", 1), VANILLA_SEED_1);
}

#[test]
fn steady_seeds_spawn_is_vanillas() {
    let found = STEADY.map(|(seed, _)| (seed, initial_spawn("balanced", seed)));
    assert_eq!(found, STEADY);
}

/// The `#minecraft:load` functions of a data pack run after the spawn of a new world is ready
/// (the port opens before it, #663): they run at the searched spawn.
#[test]
fn load_functions_see_the_new_spawn() {
    let dir = new_world("vanilla", "load");
    let pack = dir.join("world/datapacks/spawn_check");
    std::fs::create_dir_all(pack.join("data/minecraft/tags/function")).unwrap();
    std::fs::create_dir_all(pack.join("data/spawn_check/function")).unwrap();
    std::fs::write(
        pack.join("pack.mcmeta"),
        r#"{"pack": {"description": "spawn check", "min_format": 121, "max_format": 121}}"#,
    )
    .unwrap();
    std::fs::write(
        pack.join("data/minecraft/tags/function/load.json"),
        r#"{"values": ["spawn_check:load"]}"#,
    )
    .unwrap();
    std::fs::write(
        pack.join("data/spawn_check/function/load.mcfunction"),
        "scoreboard objectives add spawn dummy\n\
         summon minecraft:marker ~ ~ ~ {Tags:[\"spawn\"]}\n\
         execute store result score x spawn run data get entity @e[type=marker,tag=spawn,limit=1] Pos[0]\n\
         execute store result score y spawn run data get entity @e[type=marker,tag=spawn,limit=1] Pos[1]\n\
         execute store result score z spawn run data get entity @e[type=marker,tag=spawn,limit=1] Pos[2]\n",
    )
    .unwrap();
    let mut server = start(&dir);
    server.step();
    let (scores, _) = server.scores_and_storage();
    server.stop();
    server.run();
    let _ = std::fs::remove_dir_all(&dir);
    let score = |holder: &str| {
        scores
            .iter()
            .find(|(objective, h, _, _)| objective == "spawn" && h == holder)
            .map(|line| line.2)
    };
    assert_eq!(
        [score("x"), score("y"), score("z")],
        VANILLA_SEED_1.map(Some)
    );
}
