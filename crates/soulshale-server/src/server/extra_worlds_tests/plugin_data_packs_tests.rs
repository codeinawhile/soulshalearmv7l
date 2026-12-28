//! What a plugin gets from the server's data packs, on a server with the Vanilla data pack: the tags
//! in use after `/reload` and trees planned on blocks of no world; and which of its suggestions the
//! console sees; and the loaded recipes.
//!
//! The Vanilla pack is extracted from the pinned server jar into `$SOULSHALE_CACHE` (default
//! `<workspace>/target/vanilla-cache`); `$SOULSHALE_SERVER_JAR` is used instead of a download.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use soulshale_plugin::abi::recipes::{recipe_category, recipe_type};
use soulshale_plugin::abi::worlds::{FeatureSpec, feature_flag};
use soulshale_plugin::prelude::*;
use soulshale_plugin::{
    ArgType, BlockState, Choice, ErrorCode, Feature, Ingredient, Recipe, abi, raw, tag_entries,
};

use super::*;

const BLOCKS: &str = "minecraft:block";
const BIOMES: &str = "minecraft:worldgen/biome";
const TAG: &str = "trial:some";

/// The block and the biome tag as `ResourcesReloaded` found them, each time.
static SEEN: Mutex<Vec<[Vec<String>; 2]>> = Mutex::new(Vec::new());

/// Which tick events' handlers read a block: 1 the start's, 2 the end's.
static READ: AtomicU32 = AtomicU32::new(0);

/// Reads a block of the overworld in an event of no world.
fn read_spawn(ctx: &Ctx<'_>) -> Result<()> {
    let spawn = BlockPos { x: 0, y: 64, z: 0 };
    ctx.world(World::find("overworld")?.0).block(spawn)?;
    Ok(())
}

struct Reader;

impl Plugin for Reader {
    fn load(load: &mut Load<Self>) -> Result<Self> {
        load.on::<event::TickStart>().handle(|_, ctx, _| {
            read_spawn(ctx)?;
            READ.fetch_or(1, Relaxed);
            Ok(())
        })?;
        load.on::<event::TickEnd>().handle(|_, ctx, _| {
            read_spawn(ctx)?;
            READ.fetch_or(2, Relaxed);
            Ok(())
        })?;
        load.on::<event::ResourcesReloaded>().handle(|_, ctx, _| {
            read_spawn(ctx)?;
            let tags = [tag_entries(BLOCKS, TAG)?, tag_entries(BIOMES, TAG)?];
            assert!(soulshale_plugin::registry_tags(BLOCKS)?.contains(&TAG.to_owned()));
            SEEN.lock().unwrap().push(tags);
            Ok(())
        })?;
        load.command(Command::literal("plan").executes(|_, _, _| {
            plan_trees()?;
            Ok(1)
        }))?;
        load.command(Command::literal("pick").then(
            Command::argument("what", ArgType::GreedyString).suggests(|_, _, request| {
                if request.remaining().contains('%') {
                    request.show_all()?;
                }
                Ok(["minecraft:stone", "50%stone,dirt"]
                    .map(str::to_owned)
                    .into())
            }),
        ))?;
        Ok(Self)
    }
}

/// Whether `/plan` came to its end.
static PLANNED: Mutex<bool> = Mutex::new(false);

/// An oak on a dirt floor of 3 by 3 chunks: as SDK 2.0.0 asks for it (without `CAPTURE`), as the
/// SDK does now, and without a seed.
fn plan_trees() -> Result<()> {
    let (dirt, air) = (BlockState::parse("dirt")?.0, BlockState::parse("air")?.0);
    let mut states = vec![air; 48 * 48 * 32];
    states[..48 * 48].fill(dirt);
    let min = BlockPos { x: 0, y: 64, z: 0 };
    let origin = BlockPos {
        x: 24,
        y: 65,
        z: 24,
    };
    let oak = Feature::new("minecraft:oak");
    let at = |(pos, state): (BlockPos, BlockState)| ([pos.x, pos.y, pos.z], state);
    let planned: Vec<_> = oak
        .seed(7)
        .plan(origin, min, &states)?
        .into_iter()
        .map(at)
        .collect();
    let trunk = at((origin, BlockState::parse("oak_log")?));
    assert!(planned.contains(&trunk), "{planned:?}");
    let unseeded = oak.plan(origin, min, &states).unwrap_err();
    assert_eq!(unseeded.code(), ErrorCode::InvalidArgument);

    let spec = FeatureSpec {
        size: abi::size_of::<FeatureSpec>(),
        feature: abi::Str::new("minecraft:oak"),
        origin,
        flags: feature_flag::SEEDED,
        seed: 7,
    };
    let mut blocks = Vec::new();
    // SAFETY: the record's string is static.
    unsafe {
        raw::worlds::plan_feature(&spec, min, &states, &mut |b| {
            blocks.push(at((b.pos, BlockState(b.state))));
        })?;
    }
    assert_eq!(blocks, planned);
    *PLANNED.lock().unwrap() = true;
    Ok(())
}

extern "C" fn entry() -> *const abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Reader>>()
}

/// Links the cache with the Vanilla data pack into the server folder `dir`.
pub(super) fn link_vanilla_pack(dir: &Path) {
    let cache = std::env::var_os("SOULSHALE_CACHE").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/vanilla-cache"),
        PathBuf::from,
    );
    let jar = std::env::var_os("SOULSHALE_SERVER_JAR").map(PathBuf::from);
    soulshale_datapack::vanilla::ensure_vanilla_pack(&cache, jar.as_deref())
        .expect("Vanilla data pack (set SOULSHALE_SERVER_JAR for an offline copy)");
    let cache = cache.canonicalize().unwrap();
    std::os::unix::fs::symlink(cache, dir.join("cache")).unwrap();
}

/// A server of a flat world with the Vanilla data pack.
pub(super) fn start_vanilla(dir: &Path) -> Server {
    link_vanilla_pack(dir);
    fs::write(dir.join("eula.txt"), "eula=true\n").unwrap();
    let properties = format!(
        "level-type=flat\nview-distance=2\nsimulation-distance=2\nmax-tick-time={}\n",
        2 * WAIT.as_millis()
    );
    fs::write(dir.join("server.properties"), properties).unwrap();
    fs::write(dir.join(SOULSHALE_FILE), "profile = \"vanilla\"\n").unwrap();
    let packs = |builder: &mut ServerBuilder| {
        builder.vanilla_pack(VanillaPack::Download);
    };
    start_with(dir, true, packs).expect("server starts")
}

/// [`start_vanilla`] with the plugin.
fn start_with_packs(dir: &Path, id: &str, entry: abi::EntryFn) -> Server {
    let mut server = start_vanilla(dir);
    let host = server.global.plugin.plugins.clone();
    let manifest = format!(
        "id = \"{id}\"\nname = \"{id}\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"{id}\"\n"
    );
    host.load_linked(&manifest, entry)
        .expect("the plugin loads");
    let on = host.enable_linked(id, &mut lent::LentWorlds::new(&mut server));
    assert_eq!(on, soulshale_plugin_host::Switched::On { pack: false });
    // The SDK's hook logs panics in the plugin's name: this test's own would not be seen.
    drop(std::panic::take_hook());
    server.step_once();
    server
}

#[test]
fn plugins_use_the_data_packs_of_the_running_server() {
    if !own_process::is_own(
        module_path!(),
        "plugins_use_the_data_packs_of_the_running_server",
    ) {
        return;
    }
    let dir = new_dir("plugin-data-packs");
    let mut server = start_with_packs(&dir, "reader", entry);

    server.step_once();
    assert_eq!(READ.load(Relaxed), 3, "the tick events read a block");

    server.run_console_command("plan");
    assert!(*PLANNED.lock().unwrap(), "the trees are planned");

    let pack = dir.join("world/datapacks/trial");
    let tags = pack.join("data/trial/tags");
    fs::create_dir_all(tags.join("block")).unwrap();
    fs::create_dir_all(tags.join("worldgen/biome")).unwrap();
    let meta = r#"{"pack": {"description": "T", "min_format": 100, "max_format": 9999}}"#;
    fs::write(pack.join("pack.mcmeta"), meta).unwrap();
    for (block, biome) in [("stone", "plains"), ("gold_block", "desert")] {
        let tag = |entry: &str| format!(r#"{{"values": ["{entry}"]}}"#);
        fs::write(tags.join("block/some.json"), tag(block)).unwrap();
        fs::write(tags.join("worldgen/biome/some.json"), tag(biome)).unwrap();
        let old = server.global.world.game();
        server.run_console_command("reload");
        server.step_once();
        // Worlds that tick one after another have the new data too.
        let new = server.global.world.game();
        assert!(!Arc::ptr_eq(&old, &new));
        let Worlds::Sequential(worlds) = &server.worlds else {
            panic!("sequential worlds");
        };
        for world in worlds.iter().flatten() {
            let data = world.level().game_data_arc();
            assert!(Arc::ptr_eq(data.unwrap(), &new), "{}", world.dimension());
        }
        let seen = std::mem::take(&mut *SEEN.lock().unwrap());
        let expected = [block, biome].map(|e| vec![format!("minecraft:{e}")]);
        assert_eq!(seen, [expected]);
    }

    let ask = |input: &str| {
        let global = server.global.parts();
        crate::commands::console_suggestions(&global, &*server.frame, input).1
    };
    assert_eq!(ask("pick sto"), ["minecraft:stone"]);
    assert_eq!(
        ask("pick 50%stone,di"),
        ["50%stone,dirt", "minecraft:stone"]
    );
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

/// Loads for the SDK's calls alone.
struct Cook;

impl Plugin for Cook {
    fn load(_: &mut Load<Self>) -> Result<Self> {
        Ok(Self)
    }
}

extern "C" fn cook() -> *const abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Cook>>()
}

/// The recipe files of the test's data pack: one of each kind of station, then those a
/// `Recipe` cannot describe.
const RECIPES: [(&str, &str); 14] = [
    (
        "shaped",
        r##"{"type": "crafting_shaped", "category": "equipment", "group": "clubs",
            "show_notification": false, "pattern": ["W ", " S"],
            "key": {"W": "#kitchen:wood", "S": "stick"},
            "result": {"id": "wooden_sword", "count": 1, "components": {"damage": 3,
                "custom_name": {"text": "Club", "color": "gold"}}}}"##,
    ),
    (
        "shapeless",
        r##"{"type": "crafting_shapeless", "ingredients": ["#kitchen:wood", ["coal", "charcoal"]],
            "result": {"id": "torch", "count": 5}}"##,
    ),
    (
        "smelting",
        r#"{"type": "smelting", "category": "food", "ingredient": "rotten_flesh",
            "experience": 0.25, "cookingtime": 70, "result": {"id": "leather"}}"#,
    ),
    (
        "stonecutting",
        r#"{"type": "stonecutting", "ingredient": "stone", "result": {"id": "stone_button", "count": 4}}"#,
    ),
    (
        "smithing",
        r#"{"type": "smithing_transform", "base": "iron_sword", "addition": "diamond",
            "result": {"id": "diamond_sword"}}"#,
    ),
    (
        "brewing",
        r#"{"type": "brewing", "input": {"item": "glass_bottle"}, "reagent": {"item": "honeycomb"},
            "output": {"id": "honey_bottle"}}"#,
    ),
    (
        "potion",
        r#"{"type": "brewing", "reagent": {"item": "sugar"},
            "input": {"item": "potion", "potion_contents": {"potions": "minecraft:awkward"}},
            "output": {"id": "honey_bottle"}}"#,
    ),
    ("repair", r#"{"type": "crafting_special_repairitem"}"#),
    (
        "transmute",
        r#"{"type": "crafting_transmute", "input": "bundle", "material": "red_dye",
            "result": {"id": "red_bundle", "count": 2}}"#,
    ),
    (
        "counted",
        r#"{"type": "crafting_transmute", "input": "bundle", "material": "red_dye",
            "material_count": 2, "result": {"id": "red_bundle"}}"#,
    ),
    (
        "added",
        r#"{"type": "crafting_transmute", "input": "bundle", "material": "red_dye",
            "add_material_count_to_result": true, "result": {"id": "red_bundle"}}"#,
    ),
    (
        "components",
        r#"{"type": "crafting_transmute", "input": "bundle", "material": "red_dye",
            "result": {"id": "red_bundle", "components": {"!custom_name": {}}}}"#,
    ),
    (
        "same_item",
        r#"{"type": "crafting_transmute", "input": "bundle", "material": "red_dye",
            "result": {"count": 2}}"#,
    ),
    (
        "empty_tag",
        r##"{"type": "smithing_transform", "template": "#kitchen:nothing", "base": "iron_sword",
            "addition": "diamond", "result": {"id": "diamond_sword"}}"##,
    ),
];

/// Everything of a recipe but its key.
fn content(recipe: &Recipe) -> String {
    let choices = |i: &Ingredient| format!("{:?}", i.choices().collect::<Vec<_>>());
    let symbols = recipe.symbols().iter();
    format!(
        "{:?}",
        (
            (recipe.kind(), recipe.rows(), recipe.result().to_snbt()),
            symbols.map(|(c, i)| (*c, choices(i))).collect::<Vec<_>>(),
            recipe.ingredients().iter().map(choices).collect::<Vec<_>>(),
            (recipe.experience_given(), recipe.cooking_ticks()),
            (recipe.book_category(), recipe.book_group()),
            (recipe.trim_pattern(), recipe.notifies()),
        )
    )
}

/// Ticks until the recipe `key` is loaded.
fn loaded(server: &mut Server, key: &str) -> Recipe {
    let deadline = Instant::now() + WAIT;
    loop {
        server.step_once();
        match Recipe::get(key) {
            Ok(recipe) => return recipe,
            Err(e) => assert!(Instant::now() < deadline, "{key}: {e}"),
        }
    }
}

/// A plugin reads the loaded recipes of a data pack and of plugins, each the same after it is
/// added under another key; one a `Recipe` cannot describe is told from one that is not there.
#[test]
fn plugins_read_loaded_recipes() {
    if !own_process::is_own(module_path!(), "plugins_read_loaded_recipes") {
        return;
    }
    let dir = new_dir("plugin-recipes");
    let pack = dir.join("world/datapacks/kitchen");
    let recipes = pack.join("data/kitchen/recipe");
    let tags = pack.join("data/kitchen/tags/item");
    fs::create_dir_all(&recipes).unwrap();
    fs::create_dir_all(&tags).unwrap();
    let meta = r#"{"pack": {"description": "K", "min_format": 100, "max_format": 9999}}"#;
    fs::write(pack.join("pack.mcmeta"), meta).unwrap();
    let wood = r#"{"values": ["minecraft:oak_log", "minecraft:birch_log"]}"#;
    fs::write(tags.join("wood.json"), wood).unwrap();
    fs::write(tags.join("nothing.json"), r#"{"values": []}"#).unwrap();
    for (name, json) in RECIPES {
        fs::write(recipes.join(format!("{name}.json")), json).unwrap();
    }
    let mut server = start_with_packs(&dir, "cook", cook);

    let get = |name: &str| Recipe::get(&format!("kitchen:{name}")).expect(name);
    let choices = |i: &Ingredient| -> Vec<String> {
        let names = i.choices().map(|choice| match choice {
            Choice::Item(name) => name.replace("minecraft:", ""),
            other => format!("{other:?}"),
        });
        names.collect()
    };
    let ingredients = |r: &Recipe| r.ingredients().iter().map(choices).collect::<Vec<_>>();

    let shaped = get("shaped");
    assert_eq!(shaped.key(), "kitchen:shaped");
    assert_eq!(shaped.kind(), recipe_type::SHAPED);
    assert_eq!(shaped.rows(), ["A ", " B"]);
    let symbols = shaped.symbols().iter().map(|(c, i)| (*c, choices(i)));
    let symbols: Vec<_> = symbols.collect();
    assert_eq!(symbols[0].0, 'A');
    assert_eq!(symbols[0].1, ["oak_log", "birch_log"]);
    assert_eq!(
        (symbols[1].0, &symbols[1].1[..]),
        ('B', &["stick".to_owned()][..])
    );
    assert_eq!(shaped.book_category(), recipe_category::EQUIPMENT);
    assert_eq!((shaped.book_group(), shaped.notifies()), ("clubs", false));
    let club = shaped.result().to_snbt().unwrap();
    assert!(club.contains("Club") && club.contains("damage"), "{club}");

    let shapeless = get("shapeless");
    assert_eq!(shapeless.kind(), recipe_type::SHAPELESS);
    assert_eq!(
        ingredients(&shapeless),
        [["oak_log", "birch_log"], ["coal", "charcoal"]]
    );
    assert_eq!(shapeless.result().count().unwrap(), 5);

    let smelting = get("smelting");
    assert_eq!(smelting.kind(), recipe_type::SMELTING);
    assert_eq!(smelting.cooking_ticks(), 70);
    assert!((smelting.experience_given() - 0.25).abs() < f32::EPSILON);
    assert_eq!(ingredients(&smelting), [["rotten_flesh"]]);

    let stonecutting = get("stonecutting");
    assert_eq!(stonecutting.kind(), recipe_type::STONECUTTING);
    assert_eq!(ingredients(&stonecutting), [["stone"]]);

    let smithing = get("smithing");
    assert_eq!(smithing.kind(), recipe_type::SMITHING_TRANSFORM);
    let none: Vec<String> = Vec::new();
    assert_eq!(
        ingredients(&smithing),
        [
            none,
            vec!["iron_sword".to_owned()],
            vec!["diamond".to_owned()]
        ]
    );

    let brewing = get("brewing");
    assert_eq!(brewing.kind(), recipe_type::BREWING);
    assert_eq!(ingredients(&brewing), [["glass_bottle"], ["honeycomb"]]);

    let transmute = get("transmute");
    assert_eq!(transmute.kind(), recipe_type::TRANSMUTE);
    assert_eq!(ingredients(&transmute), [["bundle"], ["red_dye"]]);

    // A plugin's own: exact stacks, whose components stay.
    let own = Recipe::shapeless("own", ItemStack::of("minecraft:cookie", 2).unwrap())
        .ingredient(Ingredient::exact([shaped.result()]).unwrap());
    assert!(own.add().unwrap());
    let own = loaded(&mut server, "cook:own");
    let stack = own.ingredients()[0].choices().next();
    assert!(
        matches!(stack, Some(Choice::Stack(snbt)) if snbt.contains("Club")),
        "{stack:?}"
    );

    for recipe in [
        shaped,
        shapeless,
        smelting,
        stonecutting,
        smithing,
        brewing,
        transmute,
        own,
    ] {
        let before = content(&recipe);
        let key = recipe.key().replace(':', "/");
        assert!(recipe.with_key(&key).add().unwrap(), "{key}");
        let again = loaded(&mut server, &format!("cook:{key}"));
        assert_eq!(content(&again), before);
    }

    let code = |key: &str| Recipe::get(key).unwrap_err().code();
    assert!(
        Recipe::all()
            .unwrap()
            .contains(&"kitchen:repair".to_owned())
    );
    for name in [
        "repair",
        "potion",
        "counted",
        "added",
        "components",
        "same_item",
        "empty_tag",
    ] {
        let code = code(&format!("kitchen:{name}"));
        assert_eq!(code, ErrorCode::Unsupported, "{name}");
    }
    assert_eq!(code("kitchen:none"), ErrorCode::NotFound);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
