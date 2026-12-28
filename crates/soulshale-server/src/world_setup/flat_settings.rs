//! `generator-settings` of `server.properties`: Vanilla's `DedicatedServerProperties`
//! `WorldDimensionData` parses it as `FlatLevelGeneratorSettings` and puts it into the
//! overworld of a new `minecraft:flat` world. The settings plugins give a new world are read the
//! same way, but any problem refuses them ([`own`]).

use serde_json::{Map, Value};
use soulshale_data::names;
use soulshale_data::registry::{HolderSetRef, split_identifier};
use soulshale_datapack::LoadedPacks;

/// `DimensionType.Y_SIZE`: the most block rows a layer list may have.
const Y_SIZE: u64 = 4064;

/// The longest settings a plugin gives a new world, in bytes: far more than [`Y_SIZE`] layers.
const MAX_OWN: usize = 1 << 20;

/// The longest reason a plugin is told, in characters: it quotes the settings.
const MAX_REASON: usize = 300;

/// Whether the dynamic registry `registry` of `packs` has `id` (`#` ids: the tag).
pub(super) fn registry_has(packs: Option<&LoadedPacks>, registry: &str, id: &str) -> bool {
    let Some(packs) = packs else {
        return false;
    };
    match HolderSetRef::parse(id) {
        HolderSetRef::Tag(tag) => packs.tags(registry).is_some_and(|t| t.contains_key(&*tag)),
        HolderSetRef::Id(id) => packs
            .registry(registry)
            .is_some_and(|r| r.get(&id).is_some()),
    }
}

/// `GsonHelper.parse` of the property (empty: `{}`): Vanilla refuses to start when it is not a
/// JSON object.
pub(super) fn parse(raw: &str) -> Result<Map<String, Value>, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err("generator-settings must be a JSON object".to_owned()),
        Err(e) => Err(format!("generator-settings is not valid JSON: {e}")),
    }
}

/// What the settings of a plugin's new world replace in the generator of its preset.
#[derive(Debug, PartialEq)]
pub(crate) enum OwnSettings {
    /// The whole generator.
    Generator(Value),
    /// Its biome source.
    BiomeSource(Value),
}

/// The settings `raw` a plugin gives the generator type `base` of a new world; `None` for none
/// (empty or `{}`). The first problem in them is the error.
pub(crate) fn own(
    base: &str,
    raw: &str,
    packs: Option<&LoadedPacks>,
) -> Result<Option<OwnSettings>, String> {
    own_with(base, raw, &|registry, id| registry_has(packs, registry, id)).map_err(|mut reason| {
        if let Some((end, _)) = reason.char_indices().nth(MAX_REASON) {
            reason.truncate(end);
            reason.push('…');
        }
        reason
    })
}

fn own_with(
    base: &str,
    raw: &str,
    exists: &dyn Fn(&str, &str) -> bool,
) -> Result<Option<OwnSettings>, String> {
    if raw.len() > MAX_OWN {
        return Err(format!("generator-settings: longer than {MAX_OWN} bytes"));
    }
    let settings = parse(raw)?;
    if settings.is_empty() {
        return Ok(None);
    }
    let known: &[&str] = match base {
        "flat" => &[
            "layers",
            "biome",
            "features",
            "lakes",
            "structure_overrides",
        ],
        "single_biome_surface" => &["biome"],
        other => {
            return Err(format!(
                "generator-settings: the generator {other:?} has none, only flat and \
                 single_biome_surface"
            ));
        }
    };
    if let Some(key) = settings.keys().find(|k| !known.contains(&k.as_str())) {
        return Err(format!(
            "generator-settings: unknown field {key:?} for {base} (known: {})",
            known.join(", ")
        ));
    }
    if base != "flat" {
        let biome = known_biome(&settings["biome"], exists)
            .map_err(|e| format!("generator-settings: {e}"))?;
        return Ok(Some(OwnSettings::BiomeSource(serde_json::json!({
            "type": names::worldgen::biome_source::FIXED,
            "biome": biome,
        }))));
    }
    if let Some(Value::Array(layers)) = settings.get("layers") {
        check_layers(layers).map_err(|e| format!("generator-settings: {e}"))?;
    }
    let mut first = None;
    let generator = flat_generator(&settings, exists, &mut |problem| {
        first.get_or_insert(problem);
    });
    match first {
        Some(problem) => Err(format!("generator-settings: {problem}")),
        None => Ok(generator.map(OwnSettings::Generator)),
    }
}

/// Refuses what reading the layers of a plugin's settings like Vanilla would leave out without a
/// word, and lists longer than a world is high (layers may have the height 0).
fn check_layers(layers: &[Value]) -> Result<(), String> {
    if layers.len() as u64 > Y_SIZE {
        return Err(format!("more than {Y_SIZE} layers"));
    }
    for (i, layer) in (1..).zip(layers) {
        let Some(layer) = layer.as_object() else {
            return Err(format!("layer {i}: not a JSON object"));
        };
        if let Some(key) = layer.keys().find(|k| !matches!(&***k, "block" | "height")) {
            return Err(format!("layer {i}: unknown field {key:?}"));
        }
        if let Some(height) = layer.get("height")
            && !height.as_f64().is_some_and(|h| h.fract() == 0.0)
        {
            return Err(format!("layer {i}: the height {height} is no whole number"));
        }
    }
    Ok(())
}

/// The biome a settings value names.
fn known_biome(value: &Value, exists: &dyn Fn(&str, &str) -> bool) -> Result<String, String> {
    value
        .as_str()
        .and_then(identifier)
        .filter(|id| exists(names::registry::WORLDGEN_BIOME, id))
        .ok_or_else(|| format!("unknown biome {value}"))
}

/// [`flat_generator`] of the server's own settings: every problem is only logged, and without a
/// generator the preset's stays.
pub(super) fn lenient(
    settings: &Map<String, Value>,
    exists: &dyn Fn(&str, &str) -> bool,
) -> Option<Value> {
    // Vanilla logs the missing layers of its own default `{}` too; that one stays silent here.
    if settings.is_empty() {
        return None;
    }
    let generator = flat_generator(settings, exists, &mut |problem| {
        log::error!("generator-settings: {problem}");
    });
    if generator.is_none() {
        log::error!("generator-settings: the preset's flat world is used");
    }
    generator
}

/// The `minecraft:flat` generator `FlatLevelGeneratorSettings.CODEC` makes of `settings`, read
/// like `resultOrPartial`: layers that do not parse are left out, a bad `biome` or
/// `structure_overrides` is dropped (lenient), a bad `lakes` or `features` is `false`; every
/// problem is told `problem`. `None` (the preset's generator stays) without a `layers` list.
/// `exists(registry, id)` says whether a dynamic registry has the entry (`#` ids: the tag).
fn flat_generator(
    settings: &Map<String, Value>,
    exists: &dyn Fn(&str, &str) -> bool,
    problem: &mut dyn FnMut(String),
) -> Option<Value> {
    let Some(Value::Array(layers)) = settings.get("layers") else {
        problem("no layers list".to_owned());
        return None;
    };
    let mut out = Vec::with_capacity(layers.len());
    let mut rows = 0u64;
    for (i, layer) in layers.iter().enumerate() {
        match parse_layer(layer) {
            Ok((height, block)) => {
                rows += height;
                out.push(serde_json::json!({"height": height, "block": block}));
            }
            Err(e) => problem(format!("layer {}: {e}", i + 1)),
        }
    }
    if rows > Y_SIZE {
        // Vanilla keeps such layers and then cannot load the world it saved.
        problem(format!("Sum of layer heights is > {Y_SIZE}"));
        return None;
    }
    let mut flat = Map::new();
    if let Some(value) = settings.get("structure_overrides") {
        if let Some(overrides) = structure_overrides(value, exists) {
            flat.insert("structure_overrides".to_owned(), overrides);
        } else {
            problem(format!("unknown structure set in {value}"));
        }
    }
    flat.insert("layers".to_owned(), Value::Array(out));
    flat.insert(
        "lakes".to_owned(),
        Value::from(flag(settings, "lakes", problem)),
    );
    flat.insert(
        "features".to_owned(),
        Value::from(flag(settings, "features", problem)),
    );
    let biome = settings
        .get("biome")
        .and_then(|value| known_biome(value, exists).map_err(&mut *problem).ok())
        .unwrap_or_else(|| names::worldgen::biome::PLAINS.to_owned());
    flat.insert("biome".to_owned(), Value::from(biome));
    let mut generator = Map::new();
    generator.insert(
        "type".to_owned(),
        Value::from(names::worldgen::chunk_generator::FLAT),
    );
    generator.insert("settings".to_owned(), Value::Object(flat));
    Some(Value::Object(generator))
}

/// `FlatLayerInfo.CODEC`: `height` 0..=4064 and an existing `block`.
fn parse_layer(layer: &Value) -> Result<(u64, String), String> {
    let height = layer
        .get("height")
        .and_then(number)
        .ok_or_else(|| "no height".to_owned())?;
    if !(0..=Y_SIZE as i64).contains(&height) {
        return Err(format!("height outside of range [0:{Y_SIZE}]"));
    }
    let block = layer
        .get("block")
        .and_then(Value::as_str)
        .and_then(identifier)
        .filter(|id| soulshale_data::block::BlockId::by_name(id).is_some())
        .ok_or_else(|| "unknown block".to_owned())?;
    Ok((height as u64, block))
}

/// `JsonOps.getNumberValue` as `Codec.INT`: numbers (truncated) and booleans (1, 0).
fn number(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::Bool(b) => Some(i64::from(*b)),
        _ => None,
    }
}

/// `optionalAlwaysPresentFieldOf(Codec.BOOL, name, false)`: booleans and numbers (non-zero
/// byte); anything else is a problem and `false`.
fn flag(settings: &Map<String, Value>, name: &str, problem: &mut dyn FnMut(String)) -> bool {
    match settings.get(name) {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().map_or_else(
            || n.as_f64().is_some_and(|f| f as i64 as i8 != 0),
            |i| i as i8 != 0,
        ),
        Some(other) => {
            problem(format!("{name} is not a boolean: {other}"));
            false
        }
    }
}

/// `RegistryCodecs.holderSet(STRUCTURE_SET)` read leniently: a `#tag`, one id or a list of
/// ids, all of them known; anything else is dropped (every structure set).
fn structure_overrides(value: &Value, exists: &dyn Fn(&str, &str) -> bool) -> Option<Value> {
    const REGISTRY: &str = names::registry::WORLDGEN_STRUCTURE_SET;
    let known = |id: &str| -> Option<String> {
        let entry = HolderSetRef::parse(id);
        let id = identifier(entry.name())?;
        let id = if entry.is_tag() { format!("#{id}") } else { id };
        exists(REGISTRY, &id).then_some(id)
    };
    match value {
        Value::String(id) => known(id).map(Value::from),
        Value::Array(ids) => ids
            .iter()
            .map(|id| {
                id.as_str()
                    .filter(|id| !id.starts_with('#'))
                    .and_then(known)
            })
            .collect::<Option<Vec<_>>>()
            .map(Value::from),
        _ => None,
    }
}

/// `Identifier.read`: `minecraft:` added to a bare path; `None` for invalid characters.
fn identifier(id: &str) -> Option<String> {
    let (namespace, path) = split_identifier(id);
    let namespace_ok = namespace
        .bytes()
        .all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' | b'.'));
    let path_ok = !path.is_empty()
        && path
            .bytes()
            .all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' | b'.' | b'/'));
    (namespace_ok && path_ok).then(|| format!("{namespace}:{path}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn exists(registry: &str, id: &str) -> bool {
        match registry {
            "minecraft:worldgen/biome" => {
                ["minecraft:the_void", "minecraft:plains", "minecraft:desert"].contains(&id)
            }
            _ => ["minecraft:villages", "#minecraft:test"].contains(&id),
        }
    }

    fn generator(raw: &str) -> Option<Value> {
        lenient(&parse(raw).unwrap(), &exists)
    }

    #[test]
    fn a_plugins_settings_are_taken_whole_or_refused() {
        let own = |base: &str, raw: &str| own_with(base, raw, &exists);
        for base in [
            "flat",
            "single_biome_surface",
            "normal",
            "minecraft:the_nether",
        ] {
            assert_eq!(own(base, ""), Ok(None), "{base}");
            assert_eq!(own(base, "{}"), Ok(None), "{base}");
        }
        let raw = r#"{"layers":[{"block":"stone","height":3}],"biome":"desert"}"#;
        assert_eq!(
            own("flat", raw),
            Ok(generator(raw).map(OwnSettings::Generator))
        );
        assert_eq!(
            own("single_biome_surface", r#"{"biome":"desert"}"#),
            Ok(Some(OwnSettings::BiomeSource(
                json!({"type": "minecraft:fixed", "biome": "minecraft:desert"})
            )))
        );
        for (base, raw, reason) in [
            (
                "flat",
                "minecraft:bedrock,2*minecraft:dirt",
                "not valid JSON",
            ),
            ("flat", "[]", "must be a JSON object"),
            ("flat", r#"{"biome":"desert"}"#, "no layers list"),
            (
                "flat",
                r#"{"layers":[],"biom":"desert"}"#,
                "unknown field \"biom\"",
            ),
            (
                "flat",
                r#"{"layers":[],"biome":"nowhere"}"#,
                "unknown biome \"nowhere\"",
            ),
            ("flat", r#"{"layers":[],"biome":7}"#, "unknown biome 7"),
            (
                "flat",
                r#"{"layers":[],"lakes":"yes"}"#,
                "lakes is not a boolean",
            ),
            (
                "flat",
                r#"{"layers":[],"structure_overrides":["nowhere"]}"#,
                "unknown structure set",
            ),
            (
                "flat",
                r#"{"layers":[{"block":"stone","height":1},{"block":"ston","height":1}]}"#,
                "layer 2: unknown block",
            ),
            (
                "flat",
                r#"{"layers":[{"block":"stone"}]}"#,
                "layer 1: no height",
            ),
            (
                "flat",
                r#"{"layers":[{"block":"stone","height":1,"hight":2}]}"#,
                "layer 1: unknown field \"hight\"",
            ),
            (
                "flat",
                r#"{"layers":[{"block":"stone","height":1.5}]}"#,
                "layer 1: the height 1.5",
            ),
            (
                "flat",
                r#"{"layers":[{"block":"stone","height":true}]}"#,
                "layer 1: the height true",
            ),
            (
                "flat",
                r#"{"layers":[{"block":"stone","height":4064},{"block":"stone","height":1}]}"#,
                "Sum of layer heights",
            ),
            (
                "single_biome_surface",
                r#"{"biome":"nowhere"}"#,
                "unknown biome",
            ),
            ("single_biome_surface", r#"{"layers":[]}"#, "unknown field"),
            ("normal", r#"{"biome":"desert"}"#, "has none"),
        ] {
            let error = own(base, raw).unwrap_err();
            assert!(error.contains(reason), "{base} {raw}: {error}");
        }
    }

    /// Settings from outside are bounded in length, depth and number of layers.
    #[test]
    fn oversized_settings_of_a_plugin_are_refused_with_a_short_reason() {
        let layers = |n: usize| {
            let layer = r#"{"block":"minecraft:stone","height":0}"#;
            format!(r#"{{"layers":[{}]}}"#, vec![layer; n].join(","))
        };
        assert!(own("flat", &layers(4064), None).is_ok());
        for (raw, reason) in [
            (layers(4065), "more than 4064 layers"),
            (layers(40_000), "longer than"),
            ("[".repeat(1 << 19), "not valid JSON"),
            (
                format!(r#"{{"layers":[],"biome":"{}"}}"#, "ä".repeat(1 << 18)),
                "unknown biome",
            ),
        ] {
            let error = own("flat", &raw, None).unwrap_err();
            assert!(error.contains(reason), "{error}");
            assert!(error.chars().count() <= MAX_REASON + 1);
        }
    }

    #[test]
    fn void_world_has_no_layers() {
        let generated = generator(r#"{"layers":[],"biome":"minecraft:the_void"}"#);
        assert_eq!(
            generated,
            Some(json!({"type": "minecraft:flat", "settings": {
                "layers": [], "lakes": false, "features": false, "biome": "minecraft:the_void"
            }}))
        );
    }

    #[test]
    fn custom_layers_keep_their_order_and_drop_bad_ones() {
        let generated = generator(
            r#"{"layers":[{"block":"bedrock","height":1},{"block":"minecraft:stone","height":3},
               {"block":"no_such_block","height":2},{"block":"sand","height":-1},
               {"block":"minecraft:sandstone","height":2.9}],
               "biome":"desert","features":1,"lakes":"yes","structure_overrides":["villages"]}"#,
        );
        assert_eq!(
            generated,
            Some(json!({"type": "minecraft:flat", "settings": {
                "structure_overrides": ["minecraft:villages"],
                "layers": [
                    {"height": 1, "block": "minecraft:bedrock"},
                    {"height": 3, "block": "minecraft:stone"},
                    {"height": 2, "block": "minecraft:sandstone"}
                ],
                "lakes": false, "features": true, "biome": "minecraft:desert"
            }}))
        );
    }

    #[test]
    fn lenient_fields_fall_back() {
        let generated = generator(
            r##"{"layers":[{"block":"stone","height":1}],"biome":"minecraft:nowhere",
                "structure_overrides":"#minecraft:missing"}"##,
        )
        .unwrap();
        assert_eq!(generated["settings"]["biome"], "minecraft:plains");
        assert!(generated["settings"].get("structure_overrides").is_none());
        let tagged = generator(r##"{"layers":[],"structure_overrides":"#test"}"##).unwrap();
        assert_eq!(tagged["settings"]["structure_overrides"], "#minecraft:test");
    }

    #[test]
    fn without_layers_the_preset_stays() {
        assert_eq!(generator("{}"), None);
        assert_eq!(generator(""), None);
        assert_eq!(generator(r#"{"biome":"minecraft:the_void"}"#), None);
        assert_eq!(
            generator(
                r#"{"layers":[{"block":"stone","height":4064},{"block":"stone","height":1}]}"#
            ),
            None
        );
    }

    #[test]
    fn not_an_object_is_an_error() {
        assert!(parse("[]").is_err());
        assert!(parse("{layers").is_err());
    }
}
