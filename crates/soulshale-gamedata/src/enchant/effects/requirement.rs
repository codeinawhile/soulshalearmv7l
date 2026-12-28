//! Enchantment effect requirements (`LootItemCondition`s of effect components).

use super::{EnchantContext, EnchantmentSources, FloatRandom, LevelBased, LootTest, Target};
use crate::advancements::predicate::{self as full, LocationPredicate, StateMatcher};
use crate::predicate::{DamageSourcePredicate, EntityPredicate};
use serde_json::{Map, Value};
use soulshale_base::Vec3;
use soulshale_data::names;
use soulshale_data::registry::{HolderSetRef, qualify, qualify_entry};
use soulshale_item::item::ItemStack;

/// What parsing requirements needs of the data packs and tells about them.
#[derive(Clone, Copy)]
pub struct Parsing<'a, 'p> {
    /// Takes every part that is not valid or not supported; such a requirement never holds.
    pub report: &'a dyn Fn(&str),
    /// The JSON of a predicate of the data packs (`data/<ns>/predicate/`) by id.
    pub predicates: &'a dyn Fn(&str) -> Option<&'p Value>,
    /// The rest of the data packs; without it only conditions that need none of it are known.
    pub(super) sources: Option<EnchantmentSources<'a>>,
    /// The predicate being parsed, inside the ones that refer to it.
    pub(super) within: Option<&'a Within<'a>>,
}

pub(super) struct Within<'a> {
    id: &'a str,
    outer: Option<&'a Within<'a>>,
}

impl<'a, 'p> Parsing<'a, 'p> {
    pub fn new(
        report: &'a dyn Fn(&str),
        predicates: &'a dyn Fn(&str) -> Option<&'p Value>,
    ) -> Parsing<'a, 'p> {
        Parsing {
            report,
            predicates,
            sources: None,
            within: None,
        }
    }
}

impl std::fmt::Debug for Parsing<'_, '_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Parsing").finish_non_exhaustive()
    }
}

/// A requirement of an effect (the loot conditions enchantments use). References to predicates
/// of the data packs are resolved when it is parsed.
#[derive(Clone, Debug, PartialEq)]
pub enum Requirement {
    /// The parts of `entity_properties` the facts of the context answer
    /// ([`EntityPredicate::split`]).
    Entity(Target, EntityPredicate),
    /// The other parts, asked of the entity itself ([`super::ContextWorld`]).
    EntityFull(Target, Box<full::EntityPredicate>),
    /// `damage_source_properties` without its entities: those are [`Self::Entity`] and
    /// [`Self::EntityFull`] of the attackers.
    DamageSource(Box<DamageSourcePredicate>),
    AllOf(Vec<Requirement>),
    AnyOf(Vec<Requirement>),
    Inverted(Box<Requirement>),
    RandomChance(LevelBased),
    /// `match_tool` with an `items` holder set (`"ns:id"`, `"#ns:tag"` or a list); holds for
    /// the item of an item effect's context only.
    MatchTool(Vec<String>),
    /// `weather_check`.
    WeatherCheck {
        raining: Option<bool>,
        thundering: Option<bool>,
    },
    /// `location_check`: the predicate at the origin moved by the offset.
    LocationCheck(Option<Box<LocationPredicate>>, [i32; 3]),
    /// `enchantment_active_check` (location based effects only).
    EnchantmentActive(bool),
    /// `match_block` on the hit block (`hit_block` only): the block holder set entries (any
    /// block without) and the property values.
    MatchBlock(Option<Vec<String>>, StateMatcher),
    /// `table_bonus`: a roll against the chance for the tool's level of the enchantment
    /// (level 0 without a tool, outside item contexts).
    TableBonus(String, Vec<f32>),
    /// A condition type loot evaluates (`time_check`, `entity_scores`, …).
    Loot(LootTest),
    /// Never holds.
    Unsupported,
}

/// A test of [`Requirement::world_tests`].
#[derive(Debug)]
pub(super) enum WorldTest<'r> {
    Entity(Target, &'r full::EntityPredicate),
    Loot(&'r LootTest),
}

impl Requirement {
    pub(super) fn parse(v: &Value, cx: Parsing<'_, '_>) -> Requirement {
        let report = cx.report;
        if let Some(id) = v.as_str() {
            return Self::referenced(&qualify(id), cx);
        }
        let Some(o) = v.as_object() else {
            return Requirement::Unsupported;
        };
        let kind = o
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim_start_matches("minecraft:");
        match kind {
            "entity_properties" => {
                let target = o
                    .get("entity")
                    .and_then(Value::as_str)
                    .and_then(Target::parse);
                let Some(target) = target else {
                    let entity = o.get("entity").unwrap_or(&Value::Null);
                    report(&format!("the entity {entity} of entity_properties"));
                    return Requirement::Unsupported;
                };
                // `predicate.isEmpty() || ...`: holds without an entity too.
                o.get("predicate")
                    .map_or(Requirement::AllOf(Vec::new()), |v| {
                        Self::entity(target, v, kind, report)
                    })
            }
            "damage_source_properties" => {
                Self::damage_source(o.get("predicate").unwrap_or(&Value::Null), kind, cx)
            }
            "all_of" => Requirement::AllOf(Self::terms(o, cx)),
            "any_of" => Requirement::AnyOf(Self::terms(o, cx)),
            // The inversion of a term that is not understood does not hold either.
            "inverted" => match o.get("term").map(|r| Requirement::parse(r, cx)) {
                Some(term) if term.is_supported() => Requirement::Inverted(Box::new(term)),
                _ => Requirement::Unsupported,
            },
            // `random_chance` with a number or an `enchantment_level` number provider.
            "random_chance" => {
                o.get("chance")
                    .and_then(|c| {
                        let level_based = c.get("type").and_then(Value::as_str).is_some_and(|t| {
                            t.trim_start_matches("minecraft:") == "enchantment_level"
                        });
                        if level_based {
                            c.get("amount").and_then(LevelBased::parse)
                        } else {
                            LevelBased::parse(c)
                        }
                    })
                    .map_or_else(|| Self::loot(v, kind, cx), Requirement::RandomChance)
            }
            "weather_check" => Requirement::WeatherCheck {
                raining: o.get("raining").and_then(Value::as_bool),
                thundering: o.get("thundering").and_then(Value::as_bool),
            },
            "location_check" => Self::parse_location_check(o, report),
            "enchantment_active_check" => o
                .get("active")
                .and_then(Value::as_bool)
                .map_or(Requirement::Unsupported, Requirement::EnchantmentActive),
            "match_block" => Self::parse_match_block(o),
            "table_bonus" => Self::parse_table_bonus(o),
            "match_tool" => Self::parse_match_tool(o).unwrap_or_else(|| Self::loot(v, kind, cx)),
            "time_check"
            | "entity_scores"
            | "environment_attribute_check"
            | "int_value_check"
            | "float_value_check"
            | "killed_by_player"
            | "survives_explosion" => Self::loot(v, kind, cx),
            _ => {
                report(&format!("the condition `{kind}`"));
                Requirement::Unsupported
            }
        }
    }

    /// The holder set `terms`: a list, one condition or a tag of predicates.
    fn terms(o: &Map<String, Value>, cx: Parsing<'_, '_>) -> Vec<Requirement> {
        let v = o.get("terms").unwrap_or(&Value::Null);
        if let Some(HolderSetRef::Tag(tag)) = v.as_str().map(HolderSetRef::parse) {
            let Some(ids) = cx.sources.and_then(|s| s.loot.predicate_tag(&tag)) else {
                (cx.report)(&format!("the unknown predicate tag `#{tag}`"));
                return vec![Requirement::Unsupported];
            };
            return ids.iter().map(|id| Self::referenced(id, cx)).collect();
        }
        match v {
            Value::Array(list) => list.iter().map(|r| Self::parse(r, cx)).collect(),
            v => vec![Self::parse(v, cx)],
        }
    }

    /// The condition `v` of the type `kind` as loot evaluates it.
    fn loot(v: &Value, kind: &str, cx: Parsing<'_, '_>) -> Requirement {
        match LootTest::parse(v, cx.sources.map(|s| s.loot)) {
            Ok(test) => Requirement::Loot(test),
            Err(parts) => {
                for part in parts {
                    (cx.report)(&format!("the condition `{kind}` ({part})"));
                }
                Requirement::Unsupported
            }
        }
    }

    /// Turns the requirement of the effect component `component` off (with a warning) if it
    /// asks for the level, or with `entity` for the entity, which its effects do not have here.
    pub(super) fn restrict_to_item(
        &mut self,
        component: &str,
        entity: bool,
        report: &dyn Fn(&str),
    ) {
        let missing = self.any(&mut |r| match r {
            Requirement::WeatherCheck { .. } => true,
            Requirement::Loot(l) => l.reads_level(),
            Requirement::Entity(..)
            | Requirement::EntityFull(..)
            | Requirement::LocationCheck(..) => entity,
            _ => false,
        });
        if missing {
            report(&format!(
                "a condition on the level or the entity in `{component}`"
            ));
            *self = Requirement::Unsupported;
        }
    }

    /// The test of the entity `target` against the entity predicate `v` of the condition `of`.
    fn entity(target: Target, v: &Value, of: &str, report: &dyn Fn(&str)) -> Requirement {
        let Some(parts) = v.as_object() else {
            return Self::unsupported(of, v, &[], report);
        };
        let (facts, rest) = EntityPredicate::split(parts);
        let by_facts = Requirement::Entity(target, EntityPredicate::parse(&Value::Object(facts)));
        if rest.is_empty() {
            return by_facts;
        }
        let only_rest = rest.len() == parts.len();
        let rest = Value::Object(rest);
        match full::EntityPredicate::parse(&rest) {
            Ok(p) if p.is_supported() => {
                let full = Requirement::EntityFull(target, Box::new(p));
                if only_rest {
                    full
                } else {
                    Requirement::AllOf(vec![by_facts, full])
                }
            }
            _ => {
                let parts = full::EntityPredicate::unsupported_parts(&rest);
                Self::unsupported(of, v, &parts, report)
            }
        }
    }

    /// `DamageSourcePredicate`: its entities are the attackers of the context
    /// (`Enchantment.damageContext`).
    fn damage_source(v: &Value, of: &str, cx: Parsing<'_, '_>) -> Requirement {
        let report = cx.report;
        let mut own = v.clone();
        let mut terms = Vec::new();
        for (key, target) in [
            ("direct_entity", Target::DirectAttacker),
            ("source_entity", Target::Attacker),
        ] {
            if let Some(p) = own.as_object_mut().and_then(|o| o.remove(key)) {
                terms.push(Self::entity(
                    target,
                    &p,
                    &format!("`{key}` of {of}"),
                    report,
                ));
            }
        }
        let mut p = DamageSourcePredicate::parse(&own);
        if p.unsupported {
            return Self::unsupported(of, &own, &[], report);
        }
        if let Some(s) = cx.sources {
            p.resolve(s.damage_types);
        }
        let source = Requirement::DamageSource(Box::new(p));
        if terms.is_empty() {
            return source;
        }
        terms.insert(0, source);
        Requirement::AllOf(terms)
    }

    /// The requirement of the data pack predicate `id` (a list is `all_of`).
    fn referenced(id: &str, cx: Parsing<'_, '_>) -> Requirement {
        let mut outer = cx.within;
        while let Some(w) = outer {
            if w.id == id {
                (cx.report)(&format!("the predicate `{id}` inside itself"));
                return Requirement::Unsupported;
            }
            outer = w.outer;
        }
        let Some(json) = (cx.predicates)(id) else {
            (cx.report)(&format!("the unknown or invalid predicate `{id}`"));
            return Requirement::Unsupported;
        };
        let within = Within {
            id,
            outer: cx.within,
        };
        let report = |what: &str| (cx.report)(&format!("{what} in the predicate `{id}`"));
        let inner = Parsing {
            report: &report,
            within: Some(&within),
            ..cx
        };
        match json {
            Value::Array(list) => {
                Requirement::AllOf(list.iter().map(|r| Self::parse(r, inner)).collect())
            }
            v => Self::parse(v, inner),
        }
    }

    fn is_supported(&self) -> bool {
        match self {
            Requirement::Unsupported => false,
            Requirement::AllOf(l) | Requirement::AnyOf(l) => l.iter().all(Self::is_supported),
            Requirement::Inverted(r) => r.is_supported(),
            _ => true,
        }
    }

    /// Whether it or a term of it is `f`.
    fn any(&self, f: &mut dyn FnMut(&Requirement) -> bool) -> bool {
        f(self)
            || match self {
                Requirement::AllOf(l) | Requirement::AnyOf(l) => l.iter().any(|r| r.any(f)),
                Requirement::Inverted(r) => r.any(f),
                _ => false,
            }
    }

    /// Whether testing it may read the facts of the entities behind the damage.
    pub(super) fn reads_attacker(&self) -> bool {
        self.any(&mut |r| matches!(r, Requirement::Entity(target, _) if *target != Target::This))
    }

    /// Whether testing it may ask the entities themselves or the level
    /// ([`super::ContextWorld`]).
    pub fn reads_world(&self) -> bool {
        self.any(&mut |r| matches!(r, Requirement::EntityFull(..) | Requirement::Loot(_)))
    }

    /// Its tests of the entities themselves and the level.
    pub(super) fn world_tests<'r>(&'r self, out: &mut Vec<WorldTest<'r>>) {
        match self {
            Requirement::EntityFull(target, p) => out.push(WorldTest::Entity(*target, p)),
            Requirement::Loot(l) => out.push(WorldTest::Loot(l)),
            Requirement::AllOf(l) | Requirement::AnyOf(l) => {
                for r in l {
                    r.world_tests(out);
                }
            }
            Requirement::Inverted(r) => r.world_tests(out),
            _ => {}
        }
    }

    /// `location_check`: the whole `LocationPredicate` and the offset.
    fn parse_location_check(o: &Map<String, Value>, report: &dyn Fn(&str)) -> Requirement {
        let mut offset = [0; 3];
        for (k, axis) in ["offsetX", "offsetY", "offsetZ"]
            .into_iter()
            .zip(&mut offset)
        {
            match o.get(k).map(|v| v.as_i64().map(i32::try_from)) {
                None => {}
                Some(Some(Ok(v))) => *axis = v,
                Some(_) => {
                    report(&format!("`{k}` of location_check"));
                    return Requirement::Unsupported;
                }
            }
        }
        let Some(p) = o.get("predicate") else {
            return Requirement::LocationCheck(None, offset);
        };
        match LocationPredicate::parse(p) {
            Ok(p) if p.is_supported() => Requirement::LocationCheck(Some(Box::new(p)), offset),
            _ => {
                let fields = LocationPredicate::unsupported_fields(p);
                Self::unsupported("location_check", p, &fields, report)
            }
        }
    }

    /// Reports the unsupported `parts` of the predicate `v` of a condition, or the whole.
    fn unsupported(kind: &str, v: &Value, parts: &[String], report: &dyn Fn(&str)) -> Requirement {
        for part in parts {
            report(&format!("{part} of {kind}"));
        }
        if parts.is_empty() {
            report(&format!("the predicate of {kind} ({v})"));
        }
        Requirement::Unsupported
    }

    fn parse_match_block(o: &Map<String, Value>) -> Requirement {
        let known = o
            .keys()
            .all(|k| matches!(k.as_str(), "type" | "blocks" | "state"));
        let blocks = match o.get("blocks") {
            None => Some(None),
            Some(b) => super::super::world::holder_entries(b).map(Some),
        };
        let properties = match o.get("state") {
            None => Some(StateMatcher::default()),
            Some(state) => StateMatcher::parse(state).ok(),
        };
        match (known, blocks, properties) {
            (true, Some(b), Some(p)) => Requirement::MatchBlock(b, p),
            _ => Requirement::Unsupported,
        }
    }

    fn parse_table_bonus(o: &Map<String, Value>) -> Requirement {
        let chances: Option<Vec<f32>> = o.get("chances").and_then(Value::as_array).map(|a| {
            a.iter()
                .filter_map(Value::as_f64)
                .map(|c| c as f32)
                .collect()
        });
        match (o.get("enchantment").and_then(Value::as_str), chances) {
            (Some(e), Some(c)) if !c.is_empty() => {
                Requirement::TableBonus(qualify(e).into_owned(), c)
            }
            _ => Requirement::Unsupported,
        }
    }

    /// `match_tool` with only `items`.
    fn parse_match_tool(o: &Map<String, Value>) -> Option<Requirement> {
        let predicate = o.get("predicate").and_then(Value::as_object);
        let items = predicate
            .filter(|p| p.len() == 1)
            .and_then(|p| p.get("items"));
        Some(match items {
            Some(Value::String(s)) => Requirement::MatchTool(vec![qualify_entry(s).into_owned()]),
            Some(Value::Array(a)) => Requirement::MatchTool(
                a.iter()
                    .filter_map(Value::as_str)
                    .map(|s| qualify(s).into_owned())
                    .collect(),
            ),
            _ => return None,
        })
    }

    pub fn test(
        &self,
        game_data: Option<&crate::GameData>,
        cx: &EnchantContext<'_>,
        level: i32,
        random: &mut dyn FloatRandom,
    ) -> bool {
        match self {
            Requirement::Entity(target, p) => {
                let e = match target {
                    Target::This => cx.this.as_ref(),
                    Target::Attacker => cx.attacker.as_ref(),
                    Target::DirectAttacker => cx.direct_attacker.as_ref(),
                    Target::AttackingPlayer => cx.attacking_player.as_ref(),
                };
                p.test(e, cx.tags, cx.location)
            }
            Requirement::EntityFull(target, p) => cx.entity_matches(*target, p),
            Requirement::DamageSource(p) => cx
                .source
                .as_ref()
                .is_some_and(|s| p.test(s, cx.types, cx.tags, cx.location)),
            Requirement::AllOf(l) => l.iter().all(|r| r.test(game_data, cx, level, random)),
            Requirement::AnyOf(l) => l.iter().any(|r| r.test(game_data, cx, level, random)),
            Requirement::Inverted(r) => !r.test(game_data, cx, level, random),
            Requirement::RandomChance(c) => random.next_float() < c.calculate(level),
            Requirement::WeatherCheck {
                raining,
                thundering,
            } => {
                raining.is_none_or(|r| r == cx.raining)
                    && thundering.is_none_or(|t| t == cx.thundering)
            }
            Requirement::LocationCheck(p, [x, y, z]) => cx.location.is_some_and(|(at, world)| {
                p.as_ref().is_none_or(|p| {
                    let offset = Vec3::new(f64::from(*x), f64::from(*y), f64::from(*z));
                    world.location_matches(p, at + offset)
                })
            }),
            Requirement::EnchantmentActive(active) => cx.enchantment_active == Some(*active),
            Requirement::MatchBlock(blocks, properties) => cx.block_state.is_some_and(|s| {
                blocks.as_ref().is_none_or(|entries| {
                    game_data.is_some_and(|d| {
                        entries.iter().any(|e| {
                            d.holder_set(names::registry::BLOCK, e)
                                .contains(&u32::from(s.block().0))
                        })
                    })
                }) && properties.matches(s)
            }),
            Requirement::Loot(l) => l.test(game_data, cx, level, random),
            // `table_bonus` and `match_tool` need the tool: item contexts only.
            Requirement::TableBonus(..) | Requirement::MatchTool(_) | Requirement::Unsupported => {
                false
            }
        }
    }

    /// `BonusLevelTableCondition.test`: `nextFloat() < chances[min(level, last)]`.
    fn table_bonus(chances: &[f32], level: i32, random: &mut dyn FloatRandom) -> bool {
        let i = usize::try_from(level).unwrap_or(0);
        let chance = chances
            .get(i)
            .or_else(|| chances.last())
            .copied()
            .unwrap_or(0.0);
        random.next_float() < chance
    }

    /// The test in an item context (`Enchantment.itemContext`: only the tool is known).
    pub(super) fn test_item(
        &self,
        data: Option<&crate::GameData>,
        tool: Option<&ItemStack>,
        level: i32,
        random: &mut dyn FloatRandom,
    ) -> bool {
        match self {
            Requirement::MatchTool(items) => tool.is_some_and(|t| {
                !t.is_empty()
                    && items.iter().any(|entry| match HolderSetRef::parse(entry) {
                        HolderSetRef::Tag(tag) => data.is_some_and(|d| d.item_in_tag(t.item, &tag)),
                        HolderSetRef::Id(id) => soulshale_item::item::item_id(t).name() == id,
                    })
            }),
            Requirement::AllOf(l) => l.iter().all(|r| r.test_item(data, tool, level, random)),
            Requirement::AnyOf(l) => l.iter().any(|r| r.test_item(data, tool, level, random)),
            Requirement::Inverted(r) => !r.test_item(data, tool, level, random),
            Requirement::RandomChance(c) => random.next_float() < c.calculate(level),
            Requirement::TableBonus(enchantment, chances) => {
                let tool_level = match (tool, data) {
                    (Some(t), Some(d)) => d.enchantment_level(t, enchantment),
                    _ => 0,
                };
                Self::table_bonus(chances, tool_level, random)
            }
            Requirement::Loot(l) => l.test_item(data, tool, level, random),
            Requirement::Entity(..)
            | Requirement::EntityFull(..)
            | Requirement::DamageSource(_)
            | Requirement::WeatherCheck { .. }
            | Requirement::LocationCheck(..)
            | Requirement::EnchantmentActive(_)
            | Requirement::MatchBlock(..)
            | Requirement::Unsupported => false,
        }
    }
}
