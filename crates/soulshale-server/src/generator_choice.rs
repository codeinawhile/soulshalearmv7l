//! The generator a world is generated with (#348): the server's own generator (built-in, or the
//! `chunk-generator` slot) or a named plugin generator (`plugin:<name>[:<id>]`,
//! `bukkit:<Plugin>[:<id>]`), with the engine of the built-in generator.
//!
//! The choice is stored in the world's `level.dat` ([`GeneratorRecord`]) when the world is first
//! started and wins on every later start: a changed configuration or profile never switches an
//! existing world, unless `generation.switch` is on (with a warning about the border between
//! the old and the new chunks) or a plugin takes the world over ([`take_over`]). A world whose
//! plugin generator is missing does not start.

use soulshale_data::names;
use std::path::Path;
use std::sync::Arc;

use soulshale_chunk::slots::{ChunkGenerator, ChunkGeneratorProvider, WorldInfo};
use soulshale_config::{GenerationRules, GeneratorEngine, plugin_generator};
use soulshale_plugin_host::PluginHost;
use soulshale_storage::level_dat::GeneratorRecord;

/// The stored generator choice of the default world's `dimension`: in its `level.dat`, else
/// (a plugin world created at runtime, loaded by its data pack dimension now) in the
/// `level.dat` of its own folder below `level_dir`.
pub(crate) fn stored(
    level: &crate::level::LevelState,
    level_dir: &Path,
    dimension: &str,
) -> Option<GeneratorRecord> {
    level.generator(dimension).or_else(|| {
        let dir = crate::worlds::plugin_key_dir(level_dir, dimension)?;
        let data = soulshale_storage::level_dat::LevelData::read(&dir).ok()??;
        data.generator(dimension)
    })
}

/// Whether `record` names a plugin generator (Bukkit's `CustomChunkGenerator`).
pub(crate) fn is_plugin(record: &GeneratorRecord) -> bool {
    matches!(plugin_generator(&record.generator), Some(Ok(_)))
}

/// What [`running`] names a world's generator by when the plugin after it makes the chunks from
/// the `chunk-generator` slot. No value of a configuration or a `level.dat`: there such a world
/// has the server's generator, whoever fills the slot.
const SLOT: &str = "chunk-generator:";

/// The generator a world of the choice `record` runs with, now that `generator` was made for it:
/// `chunk-generator:<plugin>` when that is the one of the plugin in the slot, else the choice.
pub(crate) fn running(
    plugins: &PluginHost,
    record: &GeneratorRecord,
    generator: &dyn ChunkGenerator,
) -> GeneratorRecord {
    let mut running = record.clone();
    // The plugin may leave the world to the built-in generator.
    if record.generator.is_empty()
        && generator.runs_plugin_code()
        && let Some(slot) = plugins.chunk_generator()
    {
        running.generator = format!("{SLOT}{}", slot.plugin());
    }
    running
}

/// The stored choice of a world that is [`running`] with `running`.
pub(crate) fn choice_of(running: &GeneratorRecord) -> GeneratorRecord {
    let mut choice = running.clone();
    if choice.generator.starts_with(SLOT) {
        choice.generator.clear();
    }
    choice
}

/// Whether `plugin` provides `generator` (as [`running`] names it). Never for the Open Bukkit
/// Layer's: it stands for every Bukkit plugin.
pub(crate) fn provides(plugins: &PluginHost, plugin: &str, generator: &str) -> bool {
    let provider = if generator.starts_with(SLOT) {
        plugins.chunk_generator()
    } else {
        match plugin_generator(generator) {
            Some(Ok((name, _))) if name != "bukkit" => plugins.named_generator(name),
            _ => None,
        }
    };
    provider.is_some_and(|g| g.plugin() == plugin)
}

/// What the configuration asks for: an extra world's `generator` when it names a plugin
/// generator, else `generation.generator`, else the plugin generator a Bukkit server gave the
/// world in its `bukkit.yml` (`bukkit`, see [`bukkit_yml`]), with `generation.engine`.
pub(crate) fn configured(
    rules: &GenerationRules,
    extra_generator: Option<&str>,
    bukkit: Option<&str>,
) -> GeneratorRecord {
    let generator = extra_generator
        .filter(|g| plugin_generator(g).is_some())
        .or_else(|| (!rules.generator.is_empty()).then_some(rules.generator.as_str()))
        .or(bukkit)
        .unwrap_or_default();
    GeneratorRecord {
        generator: generator.to_owned(),
        engine: rules.engine.name().to_owned(),
        replaced: String::new(),
    }
}

/// The plugin generator `worlds.<world>.generator: Plugin[:id]` of the `bukkit.yml` in
/// `server_dir`, as `bukkit:Plugin[:id]`: a world taken over from a Bukkit server keeps the
/// generator it was created with there (Bukkit names the default world's dimensions
/// `<level-name>`, `<level-name>_nether` and `<level-name>_the_end`).
pub(crate) fn bukkit_yml(server_dir: &Path, world: &str) -> Option<String> {
    let text = soulshale_platform::fs::read_to_string(server_dir.join("bukkit.yml")).ok()?;
    if let Some(error) = soulshale_config::migrate::yaml_error(&text) {
        // As Paper: a broken bukkit.yml is read as empty; it is never written over.
        log::error!(
            "bukkit.yml is no valid YAML ({error}): it names no generator for world {world}, so \
             the world's configured generator is used; the file is left as it is"
        );
        return None;
    }
    let generator = format!("bukkit:{}", bukkit_yml_generator(&text, world)?);
    if let Some(Ok(_)) = plugin_generator(&generator) {
        Some(generator)
    } else {
        log::warn!("bukkit.yml: ignoring the generator of world {world}: it names no plugin");
        None
    }
}

/// The Bukkit name of a dimension of the default world `level_name`; `None` for a dimension
/// Bukkit has no world of its own for. A data pack's dimension of another namespace is
/// `<level>_<namespace>_<path>`, as Paper names it (the worlds of a `WorldCreator` key).
pub(crate) fn bukkit_world_name(level_name: &str, dimension: &str) -> Option<String> {
    match dimension {
        names::dimension::OVERWORLD => Some(level_name.to_owned()),
        names::dimension::THE_NETHER => Some(format!("{level_name}_nether")),
        names::dimension::THE_END => Some(format!("{level_name}_the_end")),
        other => match other.split_once(':') {
            Some((namespace, path)) if namespace != "minecraft" => Some(format!(
                "{level_name}_{namespace}_{}",
                path.replace('/', "_")
            )),
            _ => None,
        },
    }
}

/// `worlds.<world>.generator` of a `bukkit.yml` text (block style, as Bukkit writes it).
fn bukkit_yml_generator(text: &str, world: &str) -> Option<String> {
    let unquote = |s: &str| {
        let s = s.trim();
        s.strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| s.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
            .unwrap_or(s)
            .to_owned()
    };
    let mut in_worlds = false;
    let mut world_indent = None;
    let mut in_world = false;
    for line in text.lines() {
        let line = line.split(" #").next().unwrap_or_default().trim_end();
        let content = line.trim_start();
        if content.is_empty() || content.starts_with('#') {
            continue;
        }
        let indent = line.len() - content.len();
        let Some((key, value)) = content.split_once(':') else {
            continue;
        };
        if indent == 0 {
            in_worlds = key == "worlds";
            world_indent = None;
            in_world = false;
            continue;
        }
        if !in_worlds {
            continue;
        }
        let world_level = *world_indent.get_or_insert(indent);
        if indent <= world_level {
            in_world = indent == world_level && unquote(key) == world;
        } else if in_world && unquote(key) == "generator" {
            let generator = unquote(value);
            return (!generator.is_empty()).then_some(generator);
        }
    }
    None
}

/// How a record reads in the log.
fn describe(record: &GeneratorRecord) -> String {
    let generator = if record.generator.is_empty() {
        "the server's generator"
    } else {
        &record.generator
    };
    format!("{generator} (engine {})", record.engine)
}

/// The generator `world` starts with, and whether it has to be stored: the stored choice, the
/// configured one for a new world (`new_world`) or with `switch`. A world without a stored
/// choice that is not new was created by Vanilla, another server or an older Soulshale: it
/// keeps the exact engine and takes the configured generator (a world imported from a Bukkit
/// server names its plugin generator so).
pub(crate) fn resolve(
    world: &str,
    stored: Option<GeneratorRecord>,
    configured: GeneratorRecord,
    new_world: bool,
    switch: bool,
) -> Result<(GeneratorRecord, bool), String> {
    let Some(stored) = stored else {
        if new_world {
            return Ok((configured, true));
        }
        let mut record = GeneratorRecord {
            engine: GeneratorEngine::Exact.name().to_owned(),
            ..configured
        };
        if !record.generator.is_empty() && !switch {
            UNKNOWN.clone_into(&mut record.replaced);
        }
        if !record.generator.is_empty() {
            log::warn!(
                "World {world} was created before its generator was stored: it is generated with \
                 {} from now on; if it was created with another generator, new chunks do not fit \
                 at the border to the old ones",
                record.generator
            );
        }
        return Ok((record, true));
    };
    known_engine(world, &stored)?;
    if stored.generator == configured.generator && stored.engine == configured.engine {
        return Ok((stored, false));
    }
    if switch {
        log::warn!(
            "World {world} switches from {} to {} (generation.switch): new chunks come from the \
             new generator, and the terrain does not fit at the border to the chunks generated \
             before (steps, cut caves)",
            describe(&stored),
            describe(&configured)
        );
        return Ok((configured, true));
    }
    log::warn!(
        "World {world} keeps {}, which it was created with; the configuration names {}, which only \
         applies to new worlds (generation.switch = true changes it, with a visible border to the \
         old chunks)",
        describe(&stored),
        describe(&configured)
    );
    Ok((stored, false))
}

/// Refuses a world with an engine this server does not have.
fn known_engine(world: &str, stored: &GeneratorRecord) -> Result<(), String> {
    if GeneratorEngine::parse(&stored.engine).is_some() {
        return Ok(());
    }
    Err(format!(
        "world {world} was created with the generator engine {:?}, which this server does not have",
        stored.engine
    ))
}

/// What plugins call the server's own generator, which a record leaves empty.
const SERVER: &str = "server";

/// What [`GeneratorRecord::replaced`] has for a world from before its generator was stored.
const UNKNOWN: &str = "unknown";

/// [`resolve`] for a plugin that takes `world` over from the generator `from`, or with an empty
/// `from` from a missing one, by the `configured` one. The world remembers what it had, so nobody
/// takes its old chunks for chunks of the new generator.
pub(crate) fn take_over(
    plugins: &PluginHost,
    world: &str,
    stored: GeneratorRecord,
    configured: GeneratorRecord,
    from: &str,
) -> Result<(GeneratorRecord, bool), String> {
    known_engine(world, &stored)?;
    if stored.generator == configured.generator {
        return Ok((stored, false));
    }
    let had = match stored.generator.as_str() {
        "" => SERVER,
        generator => generator,
    };
    let allowed = if from.is_empty() {
        matches!(plugin_generator(had), Some(Ok((name, _))) if plugins.named_generator(name).is_none())
    } else {
        from == had
    };
    if !allowed {
        let wanted = if from.is_empty() {
            "a missing one"
        } else {
            from
        };
        return Err(format!(
            "world {world} has the generator {had}; a plugin asked to replace {wanted}"
        ));
    }
    let replaced = had.to_owned();
    Ok((
        GeneratorRecord {
            replaced,
            ..configured
        },
        true,
    ))
}

/// The generator of the world `name` with the choice `record`: the named plugin generator, or
/// `built_in` (the `chunk-generator` slot) with the record's engine; the plugins' chunk
/// populators run after its steps. The world is never generated with another one: when the
/// plugin generator is missing or creates none, an error, or with `keep` (an existing world
/// loading at the start) a generator that generates nothing
/// ([`PluginHost::missing_generator`]), so the server starts and the world loads its saved
/// chunks (#763).
pub(crate) fn create(
    plugins: &PluginHost,
    built_in: &dyn ChunkGeneratorProvider,
    info: &WorldInfo,
    name: (&str, u128),
    record: &GeneratorRecord,
    keep: bool,
) -> Result<Arc<dyn ChunkGenerator>, String> {
    match create_strict(plugins, built_in, info, name, record) {
        Err(e) if keep && plugin_generator(&record.generator).is_some_and(|g| g.is_ok()) => {
            log::error!(
                "World {}: {e}. It loads its saved chunks but generates no new ones until the \
                 generator is there again (restart once its plugin loads)",
                info.dimension
            );
            Ok(crate::plugins::chunk_generator::missing_generator(
                plugins,
                info,
                &record.generator,
                format!("missing: {e}"),
            ))
        }
        other => other.map(|generator| {
            crate::plugins::with_populators(generator, info, name, plugins.chunk_populators())
        }),
    }
}

fn create_strict(
    plugins: &PluginHost,
    built_in: &dyn ChunkGeneratorProvider,
    info: &WorldInfo,
    name: (&str, u128),
    record: &GeneratorRecord,
) -> Result<Arc<dyn ChunkGenerator>, String> {
    match plugin_generator(&record.generator) {
        Some(Ok((generator, id))) => {
            let Some(named) = plugins.named_generator(generator) else {
                let registered = plugins.generator_names();
                let registered = if registered.is_empty() {
                    "none".to_owned()
                } else {
                    registered.join(", ")
                };
                let by = if generator == "bukkit" {
                    "the Open Bukkit Layer (plugins.openbukkit)"
                } else {
                    "no plugin"
                };
                return Err(format!(
                    "generator {} is missing: {by} registered the generator {generator:?} \
                     (registered: {registered}); the world is not generated with another \
                     generator",
                    record.generator
                ));
            };
            crate::plugins::chunk_generator::create_named(&named, info, name, id, built_in)
        }
        Some(Err(e)) => Err(e),
        None if !record.generator.is_empty() => Err(format!(
            "unknown generator {:?} in level.dat",
            record.generator
        )),
        None => match GeneratorEngine::parse(&record.engine).unwrap_or_default() {
            // A faster engine that is not bit-exact docks here: the built-in generator then
            // gets the engine to build its terrain with.
            GeneratorEngine::Exact => built_in.create(info),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(generator: &str) -> GeneratorRecord {
        GeneratorRecord {
            generator: generator.to_owned(),
            engine: "exact".to_owned(),
            replaced: String::new(),
        }
    }

    #[test]
    fn new_worlds_take_the_configuration() {
        let (choice, store) = resolve("w", None, record("plugin:terra"), true, false).unwrap();
        assert_eq!((choice, store), (record("plugin:terra"), true));
    }

    #[test]
    fn the_stored_choice_wins_unless_switched() {
        let stored = Some(record("plugin:terra"));
        assert_eq!(
            resolve("w", stored.clone(), record(""), false, false).unwrap(),
            (record("plugin:terra"), false)
        );
        assert_eq!(
            resolve("w", stored.clone(), record("plugin:terra"), false, true).unwrap(),
            (record("plugin:terra"), false)
        );
        assert_eq!(
            resolve("w", stored, record("bukkit:Iris"), false, true).unwrap(),
            (record("bukkit:Iris"), true)
        );
    }

    #[test]
    fn a_plugin_takes_over_only_from_the_named_or_a_missing_generator() {
        let plugins = PluginHost::empty();
        let take =
            |stored, from| take_over(&plugins, "w", record(stored), record("plugin:a"), from);
        let taken = |from: &str| {
            let replaced = from.to_owned();
            Ok((
                GeneratorRecord {
                    replaced,
                    ..record("plugin:a")
                },
                true,
            ))
        };
        assert_eq!(take("", "server"), taken("server"));
        assert_eq!(take("bukkit:Old:x", "bukkit:Old:x"), taken("bukkit:Old:x"));
        assert_eq!(take("bukkit:Old:x", ""), taken("bukkit:Old:x"));
        assert!(take("", "").is_err());
        assert!(take("bukkit:Old:x", "bukkit:Old").is_err());
        // Taken over before.
        let (own, _) = take("", "server").unwrap();
        let again = take_over(&plugins, "w", own.clone(), record("plugin:a"), "server");
        assert_eq!(again, Ok((own.clone(), false)));
        assert_eq!(
            resolve("w", Some(own.clone()), record("plugin:a"), false, false),
            Ok((own, false))
        );
    }

    #[test]
    fn worlds_from_before_keep_the_exact_engine_and_take_the_generator() {
        let configured = GeneratorRecord {
            generator: "bukkit:Iris".to_owned(),
            engine: "later".to_owned(),
            replaced: String::new(),
        };
        // Other chunks than the generator's are in it, unless the owner says to switch.
        for (switch, replaced) in [(false, UNKNOWN), (true, "")] {
            let (record, store) = resolve("w", None, configured.clone(), false, switch).unwrap();
            assert_eq!((record.generator.as_str(), store), ("bukkit:Iris", true));
            assert_eq!(
                (record.engine.as_str(), &*record.replaced),
                ("exact", replaced)
            );
        }
    }

    #[test]
    fn an_unknown_stored_engine_stops_the_world() {
        let stored = GeneratorRecord {
            generator: String::new(),
            engine: "fast".to_owned(),
            replaced: String::new(),
        };
        assert!(resolve("w", Some(stored), record(""), false, true).is_err());
    }

    #[test]
    fn extra_worlds_name_plugin_generators_directly() {
        let rules = GenerationRules {
            generator: "plugin:a".to_owned(),
            ..<soulshale_config::WorldRules as soulshale_config::RuleSet>::for_profile(
                soulshale_config::Profile::Vanilla,
            )
            .generation
        };
        assert_eq!(configured(&rules, Some("flat"), None), record("plugin:a"));
        assert_eq!(
            configured(&rules, Some("plugin:b:x"), None),
            record("plugin:b:x")
        );
        assert_eq!(configured(&rules, None, None), record("plugin:a"));
        assert_eq!(
            configured(&rules, None, Some("bukkit:VoidGen")),
            record("plugin:a")
        );
        let unset = GenerationRules {
            generator: String::new(),
            ..rules
        };
        assert_eq!(
            configured(&unset, None, Some("bukkit:VoidGen")),
            record("bukkit:VoidGen")
        );
    }

    #[test]
    fn bukkit_yml_names_the_generator_of_a_world() {
        let yml = "settings:\n  allow-end: true\nworlds:\n  world:\n    generator: Terra:OVERWORLD # pack\n  \
                   world_nether:\n    other: 1\n  'void':\n    generator: \"VoidGen\"\naliases: now-in-commands.yml\n";
        assert_eq!(
            bukkit_yml_generator(yml, "world").as_deref(),
            Some("Terra:OVERWORLD")
        );
        assert_eq!(bukkit_yml_generator(yml, "world_nether"), None);
        assert_eq!(
            bukkit_yml_generator(yml, "void").as_deref(),
            Some("VoidGen")
        );
        assert_eq!(bukkit_yml_generator(yml, "aliases"), None);
        assert_eq!(
            bukkit_world_name("survival", "minecraft:the_nether").as_deref(),
            Some("survival_nether")
        );
        assert_eq!(
            bukkit_world_name("world", "iris:iw/one").as_deref(),
            Some("world_iris_iw_one")
        );
        assert_eq!(bukkit_world_name("world", "minecraft:other"), None);
    }
}
