//! What placeholder plugins read from any thread: the server's current message of the day and a
//! player's display and player list names; the texts of plugins on the console; and Minecraft's texts
//! in English.

use super::*;
use serde_json::{Value, json};
use soulshale_plugin_host::Text;
use soulshale_plugin_host::api::ServerGlobal;

fn parsed(text: soulshale_plugin_host::api::Result<String>) -> Value {
    serde_json::from_str(&text.unwrap()).unwrap()
}

/// `text` as the server writes a plain text.
fn plain(text: &str) -> Value {
    soulshale_protocol::text::Component::text(text).to_json()
}

/// The configured message until a plugin sets one, then that one at once and after the server
/// list took it over.
#[test]
fn plugins_read_the_current_motd() {
    let (_dir, mut server) = start("plugin-motd", "");
    let services = server.services();
    let caller = Caller::server();
    let motd = || parsed(ServerGlobal::motd(&services, &caller));
    assert_eq!(motd(), plain("A Minecraft Server"));
    let gold = r#"{"text":"Event","color":"gold"}"#;
    ServerGlobal::set_motd(&services, &caller, Text::Json(gold)).unwrap();
    assert_eq!(motd(), json!({"text": "Event", "color": "gold"}));
    server.step_once();
    assert_eq!(motd(), json!({"text": "Event", "color": "gold"}));
}

/// A message that would make the status answer longer than clients read is refused, and the
/// server list keeps the old one.
#[test]
fn a_too_long_motd_is_refused() {
    let (_dir, server) = start("plugin-motd-long", "");
    let services = server.services();
    let caller = Caller::server();
    let set = |len| ServerGlobal::set_motd(&services, &caller, Text::Plain(&"x".repeat(len)));
    let refused = set(32_000).unwrap_err().code;
    assert_eq!(refused, soulshale_abi::status::INVALID_ARGUMENT);
    let now = parsed(ServerGlobal::motd(&services, &caller));
    assert_eq!(now, plain("A Minecraft Server"));
    assert!(server.global.edge.motd.take_new().is_none());
    set(30_000).unwrap();
    assert!(server.global.edge.motd.take_new().is_some());
}

/// The offset from UTC follows `schedule.timezone` and its daylight saving time.
#[test]
fn plugins_read_the_offset_of_the_time_zone() {
    let (_dir, server) = start("plugin-zone", "[schedule]\ntimezone = \"Europe/Berlin\"\n");
    let services = server.services();
    let offset = |ms| ServerGlobal::utc_offset(&services, &Caller::server(), ms);
    // 2026-01-01 and 2026-07-01, 00:00 UTC.
    assert_eq!(offset(1_767_225_600_000).unwrap(), 3600);
    assert_eq!(offset(1_782_864_000_000).unwrap(), 7200);
    let beyond = offset(i64::MAX).unwrap_err().code;
    assert_eq!(beyond, soulshale_abi::status::INVALID_ARGUMENT);
}

/// Display and player list name are two values: each its own, the plain name when unset.
#[test]
fn plugins_read_display_and_list_names() {
    let (_dir, mut server) = start("plugin-names", "");
    let _inbound = server.join_unread("Shown", 1, None, 2);
    server.step_until_held(WorldId(0), 1);
    let services = server.services();
    let caller = Caller::server();
    let id = Uuid::from_u128(1);
    let names = || {
        (
            parsed(PlayersGlobal::display_name(&services, &caller, id)),
            parsed(PlayersGlobal::list_name(&services, &caller, id)),
        )
    };
    let red = json!({"text": "Red", "color": "red"});
    assert_eq!(names(), (plain("Shown"), plain("Shown")));
    PlayersGlobal::set_display_name(&services, &caller, id, Text::Json(&red.to_string())).unwrap();
    assert_eq!(names(), (red.clone(), plain("Shown")));
    PlayersGlobal::set_list_name(&services, &caller, id, Text::Plain("Listed")).unwrap();
    assert_eq!(names(), (red, plain("Listed")));
    PlayersGlobal::set_display_name(&services, &caller, id, Text::Plain("")).unwrap();
    PlayersGlobal::set_list_name(&services, &caller, id, Text::Plain("")).unwrap();
    assert_eq!(names(), (plain("Shown"), plain("Shown")));
    let gone = PlayersGlobal::display_name(&services, &caller, Uuid::from_u128(2));
    assert_eq!(gone.unwrap_err().code, soulshale_abi::status::NOT_FOUND);
}

/// A plugin with English texts of its own.
struct Texts;

impl soulshale_plugin::Plugin for Texts {
    fn load(_: &mut soulshale_plugin::Load<Self>) -> soulshale_plugin::Result<Self> {
        soulshale_plugin::translations::register(
            "en_us",
            r#"{"texts.saved": "Saved %s to %s", "texts.name": "the arena"}"#,
        )?;
        Ok(Self)
    }
}

extern "C" fn texts() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Texts>>()
}

/// The console, the log and RCON show a plugin's own translatable text in English, also inside
/// another text, while the plugin runs; a text without a pattern keeps its fallback.
#[test]
fn the_console_shows_the_texts_of_plugins() {
    use soulshale_protocol::text::Component;
    if !own_process::is_own(module_path!(), "the_console_shows_the_texts_of_plugins") {
        return;
    }
    let (_dir, server) = start("plugin-console-texts", "");
    let host = &server.global.plugin.plugins;
    let manifest = "id = \"texts\"\nname = \"texts\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"texts\"\n";
    host.load_linked(manifest, texts).expect("the plugin loads");
    let name = Component::translatable("texts.name", vec![]);
    let saved = Component::translatable("texts.saved", vec![Component::text("3"), name]);
    let mut nested = Component::text("[Arena] ");
    nested.extra.push(saved);
    let edge = &server.global.edge;
    assert_eq!(edge.english(&nested), "[Arena] Saved 3 to the arena");
    assert_eq!(edge.console_text(&nested), "[Arena] Saved 3 to the arena");
    let unknown = Component::translatable("texts.unknown", vec![]);
    assert_eq!(edge.english(&unknown), "texts.unknown");
    host.turn_off(
        "texts",
        &mut soulshale_plugin_host::NoWorlds,
        Box::new(|_| ()),
    )
    .expect("the plugin stops");
    assert_eq!(edge.english(&nested), "[Arena] texts.saved");
}

/// Loads for the SDK's calls alone.
struct Folders;

impl soulshale_plugin::Plugin for Folders {
    fn load(_: &mut soulshale_plugin::Load<Self>) -> soulshale_plugin::Result<Self> {
        Ok(Self)
    }
}

extern "C" fn folders() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Folders>>()
}

/// The folder a plugin finds a world's region files in, relative to the server's.
#[test]
fn plugins_read_the_folder_of_a_worlds_chunks() {
    if !own_process::is_own(module_path!(), "plugins_read_the_folder_of_a_worlds_chunks") {
        return;
    }
    let (_dir, server) = start("plugin-folders", "");
    let host = &server.global.plugin.plugins;
    let manifest = "id = \"folders\"\nname = \"folders\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"folders\"\n";
    host.load_linked(manifest, folders)
        .expect("the plugin loads");
    let nether = soulshale_plugin::World::find("minecraft:the_nether").unwrap();
    let dir = nether.dimension_dir().unwrap();
    assert_eq!(dir, "world/dimensions/minecraft/the_nether");
}

/// What the plugin below got for [`NAME`] in its `load`, and the code of its `plain` there.
static EARLY: std::sync::Mutex<Option<(String, soulshale_plugin::ErrorCode)>> =
    std::sync::Mutex::new(None);
const NAME: &str = "block.minecraft.oak_stairs";

/// Asks for a name before the server runs.
struct Names;

impl soulshale_plugin::Plugin for Names {
    fn load(_: &mut soulshale_plugin::Load<Self>) -> soulshale_plugin::Result<Self> {
        use soulshale_plugin::translations;
        let plain = translations::plain("early").unwrap_err().code();
        *EARLY.lock().unwrap() = Some((translations::vanilla(NAME)?, plain));
        translations::register("en_us", r#"{"names.of": "%s of %s"}"#)?;
        Ok(Self)
    }
}

extern "C" fn names() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsSerialized<Names>>()
}

/// Minecraft's English texts are the ones the server's console uses, already in `load`, and a
/// whole text reads as on the console, within its limits.
#[test]
fn plugins_read_the_english_texts() {
    use soulshale_plugin::{Component, ErrorCode, Text, translations};
    if !own_process::is_own(module_path!(), "plugins_read_the_english_texts") {
        return;
    }
    let dir = new_dir("plugin-english");
    write_config(&dir, "");
    plugin_data_packs_tests::link_vanilla_pack(&dir);
    let manifest = "id = \"names\"\nname = \"names\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"names\"\n";
    let server = start_with(&dir, true, |builder| {
        builder.vanilla_pack(VanillaPack::Download);
        builder.linked = Some((manifest, names));
    })
    .expect("the server starts");
    drop(std::panic::take_hook());

    let language = &server.global.edge.language;
    let stairs = language.get(NAME).expect("a name").to_owned();
    let early = EARLY.lock().unwrap().take();
    assert_eq!(early, Some((stairs.clone(), ErrorCode::WrongPhase)));
    let summoned = "commands.summon.success";
    let pattern = translations::vanilla(summoned).unwrap();
    assert_eq!(Some(pattern.as_str()), language.get(summoned));
    assert!(pattern.contains("%s"), "{pattern}");
    let code = |key| translations::vanilla(key).unwrap_err().code();
    assert_eq!(code("block.minecraft.no_such_block"), ErrorCode::NotFound);
    assert_eq!(code("names.of"), ErrorCode::NotFound, "a plugin's key");
    let own = translations::pattern(NAME, "en_us").unwrap_err().code();
    assert_eq!(own, ErrorCode::NotFound, "the plugins' patterns alone");

    let name = Component::translatable(NAME).color(soulshale_plugin::TextColor::RED);
    let of = Component::translatable("names.of").args([name, Component::text("oak")]);
    let expected = format!("{stairs} of oak");
    assert_eq!(translations::plain(of).unwrap(), expected);
    let long = translations::plain("a".repeat(40_000)).unwrap();
    assert_eq!(long.len(), 32 * 1024);
    let deep = format!("{}\"x\"{}", "[".repeat(100_000), "]".repeat(100_000));
    assert!(translations::plain(Text::json(deep)).is_ok());
    let more = translations::plain("a".repeat(262_145)).unwrap_err();
    assert_eq!(more.code(), ErrorCode::Limit);
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[path = "plugin_reports.rs"]
mod plugin_reports;
