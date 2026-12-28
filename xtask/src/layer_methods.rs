//! The method part of the layer check ([`crate::layer_check`]): inside `soulshale-game` no module
//! calls a method that only a module above it defines.
//!
//! A method can stand far above its type (`impl Level` in `menu`), and a call names no path, so
//! the paths alone do not show it. Rust's types are not known here: a call counts by its name,
//! and only when every definition of that name in the game stands above the caller. A name that a
//! trait of the game, a crate below the game or [`FOREIGN`] has too is left out, so this misses
//! calls but hardly ever names a wrong one. Calls through the traits of `actions` are the way up.
//!
//! [`ACCEPTED`] holds the calls from before this check. It may only shrink.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use syn::visit::Visit;

use crate::Result;
use crate::platform_check::{is_test, item_attrs};

/// Methods of `std` that a module of the game has too.
const FOREIGN: &[&str] = &["get_or_insert", "is_none"];

/// The module whose methods do not count yet: `Entities` lives in `state`, but the methods all
/// modules use stand in `entities`, above them.
const NOT_YET: &str = "entities";

/// The methods above its layer a module still calls.
const ACCEPTED: &[(&str, &[&str])] = &[
    ("bed_rules", &["attribute_at", "is_dark_outside"]),
    (
        "block",
        &[
            "affects_spawning",
            "award_experience_by",
            "incendiary",
            "paper",
        ],
    ),
    ("carried", &["maps", "maps_shared"]),
    ("effect", &["max_air"]),
    ("entity_fields", &["boat", "boat_mut", "minecart_mut"]),
    ("entity_fire", &["is_raining_at"]),
    ("entity_nbt", &["boat", "save_spawn_info"]),
    ("equip", &["first_tick", "play_seeded_sound"]),
    ("experience_orb", &["record_orb"]),
    ("firework", &["lives"]),
    (
        "fishing",
        &[
            "bite_time",
            "fish_angle",
            "hook_mods",
            "wait_time",
            "with_orb_cause",
        ],
    ),
    ("gameplay_events", &["add_exhaustion"]),
    ("hook_events", &["selected_item"]),
    ("inventory", &["slot_of_inventory"]),
    (
        "level",
        &["record_spawn", "save_spawn_info", "with_orb_cause"],
    ),
    ("level_view", &["has_moving_pistons", "lid_epoch"]),
    ("locate", &["structure_refs"]),
    (
        "map",
        &[
            "heightmap_y",
            "maps",
            "maps_shared",
            "skip_known",
            "structure_refs",
        ],
    ),
    ("menu", &["award_experience_by", "with_orb_cause"]),
    ("minecart", &["cart_mods", "incendiary"]),
    (
        "mob",
        &[
            "affects_spawning",
            "aware",
            "friction",
            "incendiary",
            "lives",
            "max_air",
            "max_temper",
            "mob_pickup_blocked",
            "no_physics",
            "paper",
            "retain_collidable",
            "set_phantom_spawner",
            "with_orb_cause",
        ],
    ),
    ("particles", &["push_nearby", "sends_live"]),
    ("physics", &["collision_box", "is_inside_close_to_border"]),
    (
        "place_area",
        &[
            "block_loading",
            "load_block_entity_nbt",
            "place_entity",
            "shape_from_neighbours",
        ],
    ),
    ("player", &["plugin_riptide", "with_orb_cause"]),
    ("portal", &["paper"]),
    ("state", &["in_water"]),
    ("survival", &["flying_spares_falls"]),
    ("trident", &["change_paper", "plugin_riptide"]),
];

/// What the production code of one file defines and calls.
#[derive(Default)]
struct Methods {
    /// Methods of `impl Type` blocks.
    own: BTreeSet<String>,
    /// Methods of traits.
    traits: BTreeSet<String>,
    /// Called methods with their line.
    calls: Vec<(String, usize)>,
}

impl Methods {
    fn of(text: &str) -> Result<Methods> {
        let mut found = Methods::default();
        found.visit_file(&syn::parse_file(text).map_err(|e| e.to_string())?);
        Ok(found)
    }

    /// The calls in the arguments of a macro: `.name(`.
    fn tokens(&mut self, tokens: TokenStream) {
        let mut before = [None, None];
        for token in tokens {
            if let TokenTree::Group(group) = &token {
                if let [Some(TokenTree::Punct(dot)), Some(TokenTree::Ident(name))] = &before
                    && dot.as_char() == '.'
                    && group.delimiter() == Delimiter::Parenthesis
                {
                    self.calls
                        .push((name.to_string(), name.span().start().line));
                }
                self.tokens(group.stream());
            }
            let [_, last] = before;
            before = [last, Some(token)];
        }
    }
}

impl<'ast> Visit<'ast> for Methods {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        if !is_test(item_attrs(item)) {
            syn::visit::visit_item(self, item);
        }
    }

    fn visit_item_impl(&mut self, block: &'ast syn::ItemImpl) {
        for item in &block.items {
            if let syn::ImplItem::Fn(f) = item
                && !is_test(&f.attrs)
            {
                if block.trait_.is_none() && f.sig.receiver().is_some() {
                    self.own.insert(f.sig.ident.to_string());
                }
                syn::visit::visit_impl_item_fn(self, f);
            }
        }
    }

    fn visit_trait_item_fn(&mut self, f: &'ast syn::TraitItemFn) {
        self.traits.insert(f.sig.ident.to_string());
        syn::visit::visit_trait_item_fn(self, f);
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        self.calls
            .push((call.method.to_string(), call.method.span().start().line));
        syn::visit::visit_expr_method_call(self, call);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        self.tokens(mac.tokens.clone());
    }
}

/// The names of the functions in `text`.
fn functions(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split("fn ").skip(1).map(|rest| {
        rest.chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect()
    })
}

/// The calls upwards in `files` (top-level module, place, source); `layer_of` ranks the modules,
/// `below` are the functions of the crates below the game.
fn upward_calls(
    files: &[(String, String, String)],
    layer_of: impl Fn(&str) -> Option<usize>,
    below: &BTreeSet<String>,
) -> Result<BTreeMap<(String, String), String>> {
    let mut defined: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    let mut traits = BTreeSet::new();
    let mut calls = Vec::new();
    for (module, place, text) in files {
        let found = Methods::of(text).map_err(|e| format!("{place}: {e}"))?;
        for name in found.own {
            defined.entry(name).or_default().insert(module);
        }
        traits.extend(found.traits);
        calls.extend(found.calls.into_iter().map(|call| (module, place, call)));
    }
    let mut upward = BTreeMap::new();
    for (module, place, (name, line)) in calls {
        let (Some(layer), Some(by)) = (layer_of(module), defined.get(&name)) else {
            continue;
        };
        if by.contains(NOT_YET)
            || by.iter().any(|m| layer_of(m).is_none_or(|l| l <= layer))
            || traits.contains(&name)
            || below.contains(&name)
            || FOREIGN.contains(&name.as_str())
        {
            continue;
        }
        let by = by.iter().copied().collect::<Vec<_>>().join("`, `");
        upward
            .entry((module.clone(), name.clone()))
            .or_insert_with(|| {
                format!(
                    "{place}:{line}: `{module}` calls `{name}`, which only `{by}` above it defines"
                )
            });
    }
    Ok(upward)
}

/// The problems of the game in `files`; `lower` are the source folders of the crates below it.
pub(crate) fn problems(
    files: &[(String, String, String)],
    layer_of: impl Fn(&str) -> Option<usize>,
    lower: &[std::path::PathBuf],
) -> Result<Vec<String>> {
    let mut below = BTreeSet::new();
    for path in lower {
        let mut sources = Vec::new();
        crate::layer_check::collect(path, &mut sources)?;
        for file in sources {
            below.extend(functions(&read(&file)?));
        }
    }
    let mut upward = upward_calls(files, layer_of, &below)?;
    let mut problems = Vec::new();
    for &(module, names) in ACCEPTED {
        for &name in names {
            if upward
                .remove(&(module.to_owned(), name.to_owned()))
                .is_none()
            {
                problems.push(format!(
                    "`{module}` calls no `{name}` above it any more: remove it from ACCEPTED in xtask/src/layer_methods.rs"
                ));
            }
        }
    }
    problems.extend(upward.into_values().map(|p| {
        format!("{p}: move the method down or call it through a trait of `actions` (a method of std: FOREIGN in xtask/src/layer_methods.rs)")
    }));
    Ok(problems)
}

pub(crate) fn read(file: &Path) -> Result<String> {
    std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_method_calls_upwards() {
        let file =
            |module: &str, text: &str| (module.to_owned(), format!("{module}.rs"), text.to_owned());
        let files = [
            file(
                "state",
                "pub struct Level;\nimpl Level { fn low(&self) {} }",
            ),
            file(
                "slots",
                "fn f(l: &Level) {\n l.low();\n l.open();\n assert!(l.shut(1));\n l.offered();\n l.known();\n}\n\
                 #[cfg(test)]\nmod tests { fn t(l: &Level) { l.tested(); } }",
            ),
            file("actions", "trait Menus { fn offered(&self); }"),
            file(
                "menu",
                "impl Level { fn open(&self) { self.low(); } fn shut(&self, n: i32) -> bool { true }\n\
                 fn offered(&self) {} fn known(&self) {} fn tested(&self) {} }",
            ),
        ];
        let layer = |m: &str| {
            ["state", "slots", "actions", "menu"]
                .iter()
                .position(|x| *x == m)
        };
        let below = functions("pub fn known() {}").collect();
        let found = upward_calls(&files, layer, &below).expect("parses");
        let found: Vec<&str> = found.values().map(String::as_str).collect();
        assert_eq!(
            found,
            [
                "slots.rs:3: `slots` calls `open`, which only `menu` above it defines",
                "slots.rs:4: `slots` calls `shut`, which only `menu` above it defines",
            ]
        );
    }
}
