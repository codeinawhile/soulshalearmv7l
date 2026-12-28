//! The whole command tree for every supported older version: each argument arrives with a parser
//! that version has, and none that the server has suggestions for is left without a way to get
//! them.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::arithmetic_side_effects,
    reason = "tests may unwrap, index and do unchecked arithmetic on the values they build"
)]

use std::collections::BTreeMap;

use serde_json::Value;
use soulshale_multiversion::{Accepted, State, data_paths};
use soulshale_protocol::codec::{Encode, Reader, write_varint};

struct Op;

impl soulshale_command::Source for Op {
    fn permission_level(&self) -> u8 {
        4
    }

    fn online_player_names(&self) -> Vec<String> {
        Vec::new()
    }
}

fn json(path: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(data_paths::file(path)).unwrap()).unwrap()
}

fn names(list: &Value) -> Vec<String> {
    let list = list.as_array().unwrap().iter();
    list.map(|e| e.as_str().unwrap().to_owned()).collect()
}

fn packet_id(packets: &Value) -> i32 {
    let ids = names(&packets["play"]["clientbound"]);
    let id = ids.iter().position(|n| n == "minecraft:commands").unwrap();
    i32::try_from(id).unwrap()
}

fn string(r: &mut Reader<'_>) -> String {
    let n = usize::try_from(r.varint().unwrap()).unwrap();
    (0..n).map(|_| char::from(r.u8().unwrap())).collect()
}

/// An argument as a client reads it.
#[derive(Debug, Clone, PartialEq)]
struct Argument {
    parser: String,
    /// The registry, or the kind of a string.
    detail: String,
    suggestions: Option<String>,
}

/// The arguments of a commands packet before 26.4, by their place in the tree (`None`: another
/// kind of node).
fn read(body: &[u8], parsers: &[String]) -> Vec<(Vec<usize>, String, Option<Argument>)> {
    let mut r = Reader::new(body);
    r.varint().unwrap();
    let n = r.varint().unwrap();
    let mut nodes = Vec::new();
    for _ in 0..n {
        let flags = r.u8().unwrap();
        let children = r.varint().unwrap();
        let children = (0..children)
            .map(|_| usize::try_from(r.varint().unwrap()).unwrap())
            .collect();
        if flags & 8 != 0 {
            r.varint().unwrap();
        }
        let kind = flags & 3;
        let name = if kind == 0 {
            String::new()
        } else {
            string(&mut r)
        };
        let argument = (kind == 2).then(|| {
            let parser = parsers[usize::try_from(r.varint().unwrap()).unwrap()].clone();
            let mut detail = String::new();
            let number = match parser.as_str() {
                "brigadier:float" | "brigadier:integer" => 4,
                "brigadier:double" | "brigadier:long" => 8,
                _ => 0,
            };
            if number > 0 {
                let bounds = r.u8().unwrap();
                for _ in 0..number * (bounds & 3).count_ones() {
                    r.u8().unwrap();
                }
            }
            match parser.as_str() {
                "brigadier:string" => detail = r.varint().unwrap().to_string(),
                "minecraft:entity" | "minecraft:score_holder" => {
                    r.u8().unwrap();
                }
                "minecraft:time" => {
                    r.i32().unwrap();
                }
                name if name.starts_with("minecraft:resource")
                    && name != "minecraft:resource_location" =>
                {
                    detail = string(&mut r);
                }
                _ => {}
            }
            Argument {
                parser,
                detail,
                suggestions: (flags & 0x10 != 0).then(|| string(&mut r)),
            }
        });
        nodes.push((children, name, argument));
    }
    r.varint().unwrap();
    assert_eq!(r.remaining(), 0, "bytes left");
    nodes
}

/// The argument at `path` of a tree.
fn at(nodes: &[(Vec<usize>, String, Option<Argument>)], path: &str) -> Argument {
    let mut node = &nodes[0];
    for word in path.split(' ') {
        let next = node.0.iter().find(|c| nodes[**c].1 == word);
        node = &nodes[*next.unwrap_or_else(|| panic!("{path}: no {word}"))];
    }
    node.2.clone().unwrap()
}

#[test]
fn every_version_can_ask_for_suggestions() {
    let tree = soulshale_command_exec::syntax::dispatcher().to_tree(&Op);
    let sent: Vec<Option<&str>> = tree
        .nodes
        .iter()
        .map(|n| match &n.kind {
            soulshale_protocol::commands::NodeKind::Argument { parser, .. } => Some(parser.name),
            _ => None,
        })
        .collect();
    let mut packet = Vec::new();
    write_varint(&mut packet, packet_id(&json("data/vanilla/packets.json")));
    tree.encode(&mut packet);

    let mut trees = BTreeMap::new();
    for version in [
        "1.20.1", "1.20.2", "1.20.4", "1.20.6", "1.21.1", "1.21.3", "1.21.4", "1.21.5", "1.21.6",
        "1.21.8", "1.21.10", "1.21.11", "26.1.2", "26.2", "26.3",
    ] {
        let dir = format!("data/multiversion/{version}");
        let facts = std::fs::read_to_string(data_paths::file(&format!("{dir}/version.toml")));
        let protocol = facts
            .unwrap()
            .lines()
            .find_map(|l| l.strip_prefix("protocol = ")?.parse().ok())
            .unwrap();
        let registries = json(&format!("{dir}/registries.json"));
        let synchronized = json(&format!("{dir}/synchronized.json"));
        let parsers = names(&registries["minecraft:command_argument_type"]["entries"]);
        let (_, mut half) = Accepted::all()
            .adapter(protocol, State::Play)
            .expect("supported")
            .split();
        let body = half.translate(&packet).unwrap().unwrap().to_vec();
        let nodes = read(&body, &parsers);
        assert_eq!(nodes.len(), sent.len());
        for ((_, name, argument), sent) in nodes.iter().zip(&sent) {
            let (Some(a), Some(sent)) = (argument, *sent) else {
                assert!(argument.is_none() && sent.is_none());
                continue;
            };
            let what = format!("{version}: <{name}> {sent} arrives as {a:?}");
            match a.parser.as_str() {
                // Fails the whole tree of a client without the registry.
                "minecraft:resource"
                | "minecraft:resource_or_tag"
                | "minecraft:resource_selector" => assert!(
                    registries.get(&a.detail).is_some() || synchronized.get(&a.detail).is_some(),
                    "{what}"
                ),
                // A greedy string takes the arguments after it too.
                "brigadier:string" => assert!(
                    matches!(
                        (sent, a.detail.as_str()),
                        ("minecraft:word", "0")
                            | ("minecraft:quoted_string", "1")
                            | ("minecraft:greedy_string", "2")
                    ),
                    "{what}"
                ),
                // These complete nothing, or something else.
                "minecraft:resource_location" | "minecraft:score_holder" if a.parser != sent => {
                    assert_eq!(
                        a.suggestions.as_deref(),
                        Some("minecraft:ask_server"),
                        "{what}"
                    );
                }
                "minecraft:loot_table" | "minecraft:loot_predicate" | "minecraft:loot_modifier"
                    if version != "26.3" =>
                {
                    assert_eq!(
                        a.suggestions.as_deref(),
                        Some("minecraft:ask_server"),
                        "{what}"
                    );
                }
                _ => {}
            }
        }
        trees.insert(version, nodes);
    }

    // What Mojang's servers of these versions send.
    let key = |registry: &str| {
        (
            "minecraft:resource_key".to_owned(),
            format!("minecraft:{registry}"),
        )
    };
    for (version, nodes) in &trees {
        let parser = |path: &str| {
            let a = at(nodes, path);
            (a.parser, a.detail)
        };
        assert_eq!(
            parser("locate structure structure"),
            (
                "minecraft:resource_or_tag_key".to_owned(),
                "minecraft:worldgen/structure".to_owned()
            ),
            "{version}"
        );
        assert_eq!(
            parser("place structure structure"),
            key("worldgen/structure")
        );
        assert_eq!(parser("place jigsaw pool"), key("worldgen/template_pool"));
        assert_eq!(parser("recipe give targets recipe"), key("recipe"));
        if *version != "26.3" {
            assert_eq!(
                parser("place feature feature"),
                key("worldgen/configured_feature")
            );
        }
    }
    let color = |version: &str| at(&trees[version], "team modify team color value").parser;
    assert_eq!(color("26.1.2"), "minecraft:color");
    let table = |version: &str| at(&trees[version], "loot give players loot loot_table").parser;
    assert_eq!(table("1.20.6"), "minecraft:loot_table");
    assert_eq!(table("1.20.4"), "minecraft:resource_location");
}
