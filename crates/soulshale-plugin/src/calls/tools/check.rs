//! Whether agents can read a description.

use std::collections::BTreeSet;

use super::{ASK, Bound, DESCRIBE, HAPPENED, ORDER, REFUSED, Tool};
use crate::calls::Data;
use crate::data;
use crate::error::{Error, ErrorCode, Result};

const MAX_TOOLS: usize = 128;
const MAX_BYTES: usize = 64 * 1024;
const MAX_NAME: usize = 40;
const MAX_TITLE: usize = 64;
const MAX_TEXT: usize = 600;
const MAX_GUIDE: usize = 4000;
/// How many schemas may lie in each other.
const MAX_LEVELS: usize = 16;

/// The types of JSON.
const TYPES: [&str; 7] = [
    "object", "array", "string", "integer", "number", "boolean", "null",
];

/// Words of a JSON Schema that choose between schemas or point to another one.
const UNREADABLE: [&str; 16] = [
    "$ref",
    "$dynamicRef",
    "allOf",
    "anyOf",
    "oneOf",
    "not",
    "if",
    "then",
    "else",
    "const",
    "contains",
    "prefixItems",
    "propertyNames",
    "patternProperties",
    "dependentSchemas",
    "dependentRequired",
];

/// A mistake, and the field it is in.
struct Wrong {
    field: String,
    why: String,
}

type Checked = std::result::Result<(), Wrong>;

fn wrong(field: &str, why: impl Into<String>) -> Wrong {
    Wrong {
        field: field.to_owned(),
        why: why.into(),
    }
}

impl Wrong {
    /// The mistake as one inside `outer`.
    fn within(mut self, outer: &str) -> Wrong {
        self.field = if self.field.is_empty() {
            outer.to_owned()
        } else {
            format!("{outer}.{}", self.field)
        };
        self
    }
}

fn check(ok: bool, field: &str, why: &str) -> Checked {
    if ok { Ok(()) } else { Err(wrong(field, why)) }
}

fn invalid(message: String) -> Error {
    Error::new(ErrorCode::InvalidArgument, message)
}

/// The answer of `describe`; [`ErrorCode::InvalidArgument`] names the first mistake.
pub(super) fn description(tools: &[Tool], guide: Option<&str>, orders: bool) -> Result<Data> {
    let mut names = BTreeSet::new();
    for tool in tools {
        // For agents these are the same.
        let is_new = names.insert(tool.name.replace(['.', '-'], "_"));
        let twice = "another tool has this name (`.`, `-` and `_` count as the same)";
        this_tool(tool, orders)
            .and_then(|()| check(is_new, "name", twice))
            .map_err(|e| invalid(format!("the tool {:?}, {}: {}", tool.name, e.field, e.why)))?;
    }
    if tools.len() > MAX_TOOLS {
        let count = tools.len();
        return Err(invalid(format!(
            "{count} tools are too many: at most {MAX_TOOLS}"
        )));
    }
    let mut all = data!({ "tools": tools.iter().map(Tool::describe).collect::<Vec<_>>() });
    if let (Some(guide), Data::Fields(fields)) = (guide, &mut all) {
        text("guide", guide, MAX_GUIDE)
            .map_err(|e| invalid(format!("the {}: {}", e.field, e.why)))?;
        fields.insert("guide".to_owned(), guide.into());
    }
    let bytes = all.encode()?.len();
    if bytes > MAX_BYTES {
        return Err(invalid(format!(
            "the description of all tools has {bytes} bytes, at most {MAX_BYTES}"
        )));
    }
    Ok(all)
}

fn this_tool(tool: &Tool, orders: bool) -> Checked {
    let name = tool.name.as_str();
    check(
        name.len() <= MAX_NAME
            && name.starts_with(|c: char| c.is_ascii_lowercase())
            && name
                .bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' | b'_')),
        "name",
        "it has at most 40 of a-z, 0-9, `.`, `-` and `_` and begins with a letter",
    )?;
    check(
        ![DESCRIBE, ORDER, HAPPENED].contains(&name),
        "name",
        "`describe`, `order` and `happened` are taken",
    )?;
    text("text", &tool.text, MAX_TEXT)?;
    if let Some(title) = &tool.title {
        text("title", title, MAX_TITLE)?;
    }
    check(
        orders || !tool.orders,
        "gives_orders",
        "`ToolOffer::orders` is missing, which tells how far an order is",
    )?;
    let for_players = tool.heeds.contains(&Bound::Player);
    let taken = |name: &str| match name {
        "for" if for_players => Some("`for` and other names of the plugin that calls"),
        name => name.starts_with('_').then_some("names with `_` in front"),
    };
    top("input", tool.input.as_ref(), taken)?;
    if let Some(input) = &tool.input {
        worlds(input).map_err(|e| e.within("input"))?;
    }
    let answers = |name: &str| {
        [REFUSED, ASK, ORDER]
            .contains(&name)
            .then_some("`refused`, `ask` and `order`")
    };
    top("output", tool.output.as_ref(), answers)
}

fn text(field: &str, text: &str, max: usize) -> Checked {
    check(!text.trim().is_empty(), field, "it is empty")?;
    let letters = text.chars().count();
    let why = format!("it has {letters} letters, at most {max}");
    check(letters <= max, field, &why)
}

/// Checks the schema of a request or an answer; `taken` says which names are not for the author.
fn top(field: &str, of: Option<&Data>, taken: impl Fn(&str) -> Option<&'static str>) -> Checked {
    let Some(of) = of else {
        return Ok(());
    };
    let is_object = matches!(of.field("type"), Some(Data::Text(kind)) if kind == "object");
    check(is_object, "type", "it has to be \"object\"").map_err(|e| e.within(field))?;
    schema(of, 1).map_err(|e| e.within(field))?;
    let Some(Data::Fields(properties)) = of.field("properties") else {
        return Ok(());
    };
    match properties
        .keys()
        .find_map(|name| Some((name, taken(name)?)))
    {
        Some((name, names)) => Err(wrong(name, format!("{names} are taken"))
            .within("properties")
            .within(field)),
        None => Ok(()),
    }
}

fn schema(of: &Data, level: usize) -> Checked {
    let Data::Fields(words) = of else {
        return Err(wrong("", "it is no JSON Schema: it has no fields"));
    };
    check(level <= MAX_LEVELS, "", "it lies deeper than 16 levels")?;
    for (word, value) in words {
        check(
            !UNREADABLE.contains(&word.as_str()),
            word,
            "some agents cannot read this word",
        )?;
        this_word(of, word, value, level).map_err(|e| e.within(word))?;
    }
    Ok(())
}

fn this_word(of: &Data, word: &str, value: &Data, level: usize) -> Checked {
    let is_type = |v: &Data| matches!(v, Data::Text(v) if TYPES.contains(&v.as_str()));
    match word {
        "type" => {
            let known = match value {
                Data::List(all) => !all.is_empty() && all.iter().all(is_type),
                one => is_type(one),
            };
            check(known, "", "there is no such type")
        }
        "properties" => {
            let Data::Fields(all) = value else {
                return Err(wrong("", "it has to be fields with a JSON Schema each"));
            };
            for (name, one) in all {
                let valid = (1..=64).contains(&name.len())
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b));
                check(
                    valid,
                    name,
                    "a name has 1 to 64 letters, digits, `_`, `.` and `-`",
                )?;
                schema(one, level + 1).map_err(|e| e.within(name))?;
            }
            Ok(())
        }
        "required" => {
            let properties = of.field("properties");
            let there = |v: &Data| matches!(v, Data::Text(name) if properties.is_some_and(|p| p.field(name).is_some()));
            let good = matches!(value, Data::List(all) if all.iter().all(there));
            check(good, "", "it has to be a list of names from `properties`")
        }
        "items" => schema(value, level + 1),
        "additionalProperties" if !matches!(value, Data::Bool(_)) => schema(value, level + 1),
        "enum" => check(
            matches!(value, Data::List(all) if !all.is_empty()),
            "",
            "it has to be a list of values",
        ),
        "minimum" | "maximum" | "minItems" | "maxItems" | "minLength" | "maxLength" => check(
            matches!(value, Data::Int(_) | Data::Float(_)),
            "",
            "it has to be a number",
        ),
        "contentEncoding" => check(
            *value == Data::from("base64"),
            "",
            "it has to be \"base64\"",
        ),
        _ => Ok(()),
    }
}

/// Checks that fields that name a world are where the plugin that calls looks for them.
fn worlds(input: &Data) -> Checked {
    let Some(Data::Fields(properties)) = input.field("properties") else {
        return Ok(());
    };
    for (name, one) in properties {
        let is_text = one.field("type") == Some(&Data::from("string"));
        let good = if is_world(one) {
            is_text
        } else {
            !hides_world(one)
        };
        check(
            good,
            name,
            "a world is a text at the top of `input`; anywhere else its limits are not seen",
        )
        .map_err(|e| e.within("properties"))?;
    }
    Ok(())
}

fn is_world(schema: &Data) -> bool {
    schema.field("format") == Some(&Data::from("world"))
}

/// Whether a schema inside of this one names a world.
fn hides_world(schema: &Data) -> bool {
    let inner = ["items", "additionalProperties"]
        .into_iter()
        .filter_map(|word| schema.field(word));
    let properties = match schema.field("properties") {
        Some(Data::Fields(all)) => Some(all.values()),
        _ => None,
    };
    inner
        .chain(properties.into_iter().flatten())
        .any(|one| is_world(one) || hides_world(one))
}
