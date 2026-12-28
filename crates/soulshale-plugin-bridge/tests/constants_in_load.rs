//! What a plugin reads in its `load`, before the server runs. The SDK connects one plugin per
//! process, so each plugin linked into a test has a test binary of its own.

#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a test: a failed step fails it"
)]

use std::sync::{Mutex, PoisonError};

use soulshale_plugin::abi::data::upgrade_kind;
use soulshale_plugin::abi::structures::{mirror, rotation};
use soulshale_plugin::prelude::*;
use soulshale_plugin::{
    BlockState, Color, Concurrent, DataVersion, ErrorCode, GeneratorType, Key, abi,
    block_state_count, block_type, item_type, light_opacities, map_colors, raw, server,
    server_rule, set_attribute_max, translations, upgrade_chunk,
};
use soulshale_plugin_bridge::{English, VanillaJar};

/// What the plugin read in its `load`.
type Read = (
    server::ServerVersion,
    server::Resources,
    std::time::Duration,
    String,
    u32,
    String,
);

static READ: Mutex<Option<Read>> = Mutex::new(None);
/// The blocks the plugin's handler was told are placed.
static PLACED: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Reader;

/// A plugin raises the highest value of an attribute; what is no maximum is refused.
fn attribute_maximum() -> Result<()> {
    let health = Key::of("minecraft:max_health")?;
    let max = || raw::data::attribute(health.raw()).map(|info| info.max);
    assert_eq!(max()?, 1024.0);
    set_attribute_max(health, 5000.0)?;
    assert_eq!(max()?, 5000.0);
    for refused in [0.5, f64::NAN, f64::INFINITY] {
        let refused = set_attribute_max(health, refused).map_err(|e| e.code());
        assert_eq!(refused, Err(ErrorCode::InvalidArgument));
    }
    assert_eq!(max()?, 5000.0);
    Ok(())
}

impl ConcurrentPlugin for Reader {
    fn load(load: &mut Load<Self, Concurrent>) -> Result<Self> {
        let log = BlockState::parse("oak_log[axis=x]")?;
        raw::data::block_state_info(log.0)?;
        raw::data::entity_type(Key::of("minecraft:pig")?.raw())?;
        attribute_maximum()?;
        block_type(log.kind()?)?;
        upgrade_old_data()?;
        light_and_colours()?;
        let stairs = BlockState::parse("oak_stairs[facing=north]")?;
        assert_eq!(
            stairs.transformed(rotation::CLOCKWISE_90, mirror::NONE)?,
            BlockState::parse("oak_stairs[facing=east]")?
        );
        let read = (
            server::version()?,
            server::resources()?,
            server::uptime()?,
            log.text()?,
            item_type(Key::of("minecraft:ender_pearl")?)?.max_stack_size,
            server_rule("plugins.enabled")?,
        );
        *READ.lock().unwrap_or_else(PoisonError::into_inner) = Some(read);
        load.on::<event::BlockPlace>().handle(|_, _, e| {
            let state = BlockState(e.state()).text()?;
            PLACED
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(state);
            Ok(())
        })?;
        // The table is loaded beside this call, which waits for it.
        assert_eq!(translations::vanilla("a.key")?, "%s of it");
        let unknown = translations::vanilla("no.key").map_err(|e| e.code());
        assert_eq!(unknown, Err(ErrorCode::NotFound));
        // What needs the running server still says so.
        match server::motd() {
            Err(e) if e.code() == ErrorCode::WrongPhase => Ok(Self),
            other => panic!("the server does not run yet: {other:?}"),
        }
    }
}

/// Data an older version saved, and the errors a plugin tells its causes apart by.
fn upgrade_old_data() -> Result<()> {
    let current = DataVersion::current()?;
    assert_eq!(current.0, soulshale_data::version::DATA_VERSION);
    let old = DataVersion(1343);
    assert_eq!(
        old.block_state("stone[variant=granite]")?,
        Some(BlockState::parse("granite")?)
    );
    assert_eq!(old.block_state("mod:machine")?, None);
    assert_eq!(old.biome("hell")?, "minecraft:nether_wastes");

    let record = |fields: soulshale_nbt::Compound| {
        let mut nbt = Vec::new();
        soulshale_nbt::write::write_named("", &fields, &mut nbt).expect("short texts");
        nbt
    };
    let nothing = soulshale_nbt::Compound::new;
    let pig = record(nothing().with("id", "minecraft:pig"));
    let chest = record(nothing().with("id", "minecraft:chest"));
    old.entity(&pig)?;
    old.block_entity(&chest)?;
    assert_eq!(current.block_entity(&chest)?, chest);
    let wool = nothing().with("id", "minecraft:wool").with("Damage", 14i16);
    let item = |fields| raw::data::upgrade_nbt(upgrade_kind::ITEM, old.0, &record(fields));
    let red_wool = nothing().with("id", "minecraft:red_wool").with("count", 3);
    assert_eq!(item(wool.clone().with("Count", 3i8))?, record(red_wool));

    let code = |result: Result<Vec<u8>>| result.map_err(|e| e.code()).expect_err("refused");
    let oldest = record(nothing().with("id", "Pig"));
    assert_eq!(DataVersion(165).entity(&oldest)?, pig);
    for version in [DataVersion(164), DataVersion(current.0 + 1)] {
        assert_eq!(code(version.entity(&pig)), ErrorCode::Unsupported);
    }
    for version in [DataVersion(1138), DataVersion(current.0 + 1)] {
        assert!(version.block_state("stone").is_err() && version.biome("hell").is_err());
    }
    assert_eq!(
        code(raw::data::upgrade_nbt(3, current.0, &pig)),
        ErrorCode::Unsupported
    );
    assert_eq!(code(old.entity(b"")), ErrorCode::InvalidArgument);
    assert_eq!(code(item(wool)), ErrorCode::InvalidArgument);
    let largest = usize::try_from(soulshale_plugin::abi::data::upgrade_limits::MAX_NBT)
        .expect("a small number");
    assert_eq!(largest, soulshale_storage::datafix::MAX_NBT);
    assert_eq!(
        code(current.entity(&vec![0; largest + 1])),
        ErrorCode::Limit
    );

    let chunk = |version: i32| {
        let position = nothing().with("xPos", 3).with("zPos", -2);
        record(position.with("DataVersion", version))
    };
    let upgrade = |nbt: &[u8]| upgrade_chunk("overworld", GeneratorType::Noise, nbt);
    let now = chunk(current.0);
    assert_eq!(upgrade(&now)?, now);
    assert_ne!(upgrade(&chunk(3465))?, chunk(3465));
    assert_eq!(code(upgrade(&chunk(1138))), ErrorCode::Unsupported);
    assert_eq!(code(upgrade(&pig)), ErrorCode::Unsupported);
    assert_eq!(
        code(raw::data::upgrade_chunk("overworld", 3, &now)),
        ErrorCode::Unsupported
    );
    assert_eq!(
        code(upgrade(&record(nothing().with("DataVersion", current.0)))),
        ErrorCode::InvalidArgument
    );
    let largest = usize::try_from(soulshale_plugin::abi::data::upgrade_chunk_limits::MAX_NBT)
        .expect("a small number");
    assert_eq!(largest, soulshale_storage::datafix::MAX_CHUNK_NBT);
    assert_eq!(code(upgrade(&vec![0; largest + 1])), ErrorCode::Limit);
    Ok(())
}

/// The light each state takes and its map colour, for one state and for all of them.
fn light_and_colours() -> Result<()> {
    let (opacities, colors) = (light_opacities()?, map_colors()?);
    let total = block_state_count()?;
    assert_eq!(total, soulshale_data::block::STATE_COUNT);
    assert_eq!((opacities.len(), colors.len()), (total, total));
    for (text, opacity, rgb) in [
        ("air", 0, None),
        ("glass", 0, None),
        ("stone", 15, Some(0x70_7070)),
        ("water", 1, Some(0x40_40FF)),
        ("oak_leaves", 1, Some(0x00_7C00)),
        ("stone_slab[type=bottom]", 0, Some(0x70_7070)),
        ("stone_slab[type=double]", 15, Some(0x70_7070)),
    ] {
        let state = BlockState::parse(text)?;
        let color = rgb.map(Color::rgb);
        assert_eq!(state.light_opacity()?, opacity, "{text}");
        assert_eq!(state.map_color()?, color, "{text}");
        assert_eq!(opacities[state.0 as usize], opacity, "{text}");
        assert_eq!(colors[state.0 as usize], color, "{text}");
    }

    let end = u32::try_from(total).expect("a small number");
    for unknown in [BlockState(end), BlockState::NONE] {
        let error = unknown.light_opacity().expect_err("no such state");
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
    }
    // One array inside the states, the other past the last one or longer than any array, and a
    // record cut short: refused, and nothing is written.
    let ask = |size, first, opacity: &mut [u8], (ptr, len): (*mut u32, usize)| {
        let mut facts = abi::data::BlockStateFacts {
            size,
            first,
            total: 77,
            light_opacity: abi::ItemsMut {
                ptr: opacity.as_mut_ptr(),
                len: opacity.len(),
            },
            map_rgb: abi::ItemsMut { ptr, len },
        };
        // SAFETY: the arrays outlive the call; a length that is not theirs is refused unread.
        let result = unsafe { raw::data::block_state_facts(&mut facts) };
        (result.map_err(|error| error.code()), facts.total)
    };
    let size = abi::size_of::<abi::data::BlockStateFacts>();
    for (size, first, len) in [(size, end - 1, 2), (size, 1, usize::MAX), (size - 1, 0, 2)] {
        let (mut opacity, mut rgb) = ([77], [77; 2]);
        let answer = ask(size, first, &mut opacity, (rgb.as_mut_ptr(), len));
        assert_eq!(answer, (Err(ErrorCode::InvalidArgument), 77));
        assert_eq!((opacity, rgb), ([77], [77; 2]));
    }
    // A null array is an empty one, also where no state is left.
    let null = (std::ptr::null_mut(), 5);
    assert_eq!(ask(size, end, &mut [], null), (Ok(()), end));
    Ok(())
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Reader>>()
}

/// A plugin reads in `load`, before the server runs, what does not depend on it, and the events
/// tell it the state of a block the server gives as text.
#[test]
fn plugins_and_events_read_constants() {
    let dir = std::env::temp_dir().join(format!("soulshale-constants-{}", std::process::id()));
    let mut config = soulshale_config::Config::peek(&dir).expect("the defaults");
    config.server.plugins.enabled = false;
    let english = English::default();
    let table = english.clone();
    let texts = [("a.key".to_owned(), "%s of it".to_owned())];
    let limits = soulshale_game::effect::limits::AttributeLimits::default();
    let (host, _, loading) = soulshale_plugin_bridge::load(
        &dir,
        &config,
        soulshale_platform::time::now()
            .checked_sub(std::time::Duration::from_secs(90))
            .expect("the machine runs longer"),
        (limits, english),
        VanillaJar::None,
        || std::thread::spawn(move || table.load_with(|| ((), texts.into_iter().collect()))),
    );
    let manifest = "id = \"reader\"\nname = \"reader\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"reader\"\nthreading = \"concurrent\"\n";
    host.load_linked(manifest, entry).expect("load reads them");
    loading.join().expect("the table is loaded");
    let (version, _, uptime, log, pearls, enabled) = READ
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
        .expect("the plugin loaded");
    // Since the start of the server, not of the plugin.
    assert!((90..120).contains(&uptime.as_secs()), "{uptime:?}");
    assert_eq!(version.game, soulshale_data::version::VERSION_ID);
    assert_eq!(version.protocol, soulshale_data::version::PROTOCOL_VERSION);
    assert_eq!(version.software_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(log, "minecraft:oak_log[axis=x]");
    assert_eq!(pearls, 16);
    assert_eq!(enabled, "false");
    host.enable_all(&mut soulshale_plugin_host::NoWorlds);
    let facts = soulshale_plugin_host::PlaceFacts {
        against: [1, 63, 2],
        hand: 0,
        item: soulshale_abi::item_stack::EMPTY,
    };
    let pos = [1, 64, 2];
    assert!(host.block_change(None, Some(&facts), 0, 7, pos, "minecraft:stone"));
    assert_eq!(*PLACED.lock().expect("heard"), ["minecraft:stone"]);
}

/// Every function `Constants` implements is listed as answered in every phase, and no other: a call
/// of one that is missing there reaches an empty default and answers `UNSUPPORTED`.
#[test]
fn every_constant_answer_is_reachable() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut implemented = Vec::new();
    for file in std::fs::read_dir(src).expect("the sources") {
        let path = file.expect("an entry").path();
        if path.extension().is_none_or(|e| e != "rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("a source file");
        let mut table = None;
        for line in text.lines() {
            if let Some(start) = line.strip_prefix("impl ") {
                table = start
                    .strip_suffix("Global for Constants {")
                    .map(str::to_owned);
            } else if line == "}" {
                table = None;
            } else if let Some(table) = &table
                && let Some(function) = line.strip_prefix("    fn ")
            {
                let name = function.split(['(', '<']).next().expect("a name");
                implemented.push(format!("{table}::{name}"));
            }
        }
    }
    let mut listed: Vec<String> = soulshale_plugin_host::api::AT_LOAD
        .iter()
        .flat_map(|(table, functions)| functions.iter().map(move |f| format!("{table}::{f}")))
        .collect();
    implemented.sort();
    listed.sort();
    assert_eq!(implemented, listed);
}
