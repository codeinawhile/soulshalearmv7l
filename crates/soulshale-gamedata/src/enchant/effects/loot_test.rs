//! Requirements that are loot conditions as loot evaluates them, for the condition types that
//! read the level (`time_check`, `entity_scores`, `environment_attribute_check`, …).

use std::sync::Arc;

use serde_json::Value;
use soulshale_base::{BlockPos, Vec3};
use soulshale_data::block::BlockState;
use soulshale_item::item::ItemStack;
use soulshale_world::entity::EntityId;

use super::{EnchantContext, FloatRandom, Target};
use crate::GameData;
use crate::advancements::predicate::{self as full, World};
use crate::loot::{
    EntityLootContext, LootCondition, LootContext, LootEntities, LootEval, LootRandom, LootTables,
    LootWorld,
};

/// A loot condition of a requirement. Named providers in it are of the [`GameData`] the
/// enchantment belongs to.
#[derive(Clone, Debug)]
pub struct LootTest {
    condition: Arc<LootCondition>,
    reads_level: bool,
}

impl PartialEq for LootTest {
    fn eq(&self, other: &LootTest) -> bool {
        Arc::ptr_eq(&self.condition, &other.condition)
    }
}

/// The random of the effects as loot draws from it.
struct Rolls<'a>(&'a mut dyn FloatRandom);

impl LootRandom for Rolls<'_> {
    fn next_int(&mut self, bound: i32) -> i32 {
        self.0.next_below(bound)
    }

    fn next_float(&mut self) -> f32 {
        self.0.next_float()
    }
}

/// Whether a condition or number provider in `v` is of a type that reads the level.
fn reads_level(v: &Value) -> bool {
    match v {
        Value::Object(o) => {
            let kind = o.get("type").and_then(Value::as_str).unwrap_or_default();
            matches!(
                kind.trim_start_matches("minecraft:"),
                "time_check"
                    | "weather_check"
                    | "environment_attribute_check"
                    | "environment_attribute"
                    | "score"
                    | "storage"
            ) || o.values().any(reads_level)
        }
        Value::Array(list) => list.iter().any(reads_level),
        _ => false,
    }
}

impl LootTest {
    /// Parses a condition; the parts that are not valid or not supported otherwise.
    pub(super) fn parse(v: &Value, tables: Option<&LootTables>) -> Result<LootTest, Vec<String>> {
        Ok(LootTest {
            condition: Arc::new(LootCondition::parse_whole(v, tables)?),
            reads_level: reads_level(v),
        })
    }

    pub(super) fn condition(&self) -> &LootCondition {
        &self.condition
    }

    /// Whether it reads the level besides the entities and the item.
    pub(super) fn reads_level(&self) -> bool {
        self.reads_level
    }

    /// The test in the context `cx` of an enchantment of `level`.
    pub(super) fn test(
        &self,
        data: Option<&GameData>,
        cx: &EnchantContext<'_>,
        level: i32,
        random: &mut dyn FloatRandom,
    ) -> bool {
        let ids = LootEntities {
            attacker: cx.entity_of(Target::Attacker),
            direct_attacker: cx.entity_of(Target::DirectAttacker),
            attacking_player: cx.entity_of(Target::AttackingPlayer),
            attacking_player_luck: 0.0,
        };
        let entity = cx.this.map(|this| EntityLootContext {
            this,
            attacker: cx.attacker,
            direct_attacker: cx.direct_attacker,
            last_damage_player: cx.attacking_player,
            source: cx.source,
            types: cx.types,
            tags: cx.tags,
            attacker_enchantment_level: &|_| 0,
            ids,
        });
        let ctx = LootContext {
            origin: cx.location.map(|(at, _)| at),
            this_entity: cx.entity_of(Target::This),
            block_state: cx.block_state,
            entity: entity.as_ref(),
            weather: Some((cx.raining, cx.thundering)),
            enchantment_param: Some(level),
            attacker: ids.attacker,
            direct_attacker: ids.direct_attacker,
            attacking_player: ids.attacking_player,
            ..LootContext::empty()
        };
        self.eval(data, &ctx, random, |condition, eval| {
            match cx.entities.world {
                Some(world) => world.loot_matches(data, condition, eval),
                None => condition.test(data, eval),
            }
        })
    }

    /// The test in an item context (`Enchantment.itemContext`), without the level.
    pub(super) fn test_item(
        &self,
        data: Option<&GameData>,
        tool: Option<&ItemStack>,
        level: i32,
        random: &mut dyn FloatRandom,
    ) -> bool {
        let world = data.map(ItemWorld);
        let tool_level = |name: &str| {
            tool.zip(data)
                .map_or(0, |(t, d)| d.enchantment_level(t, name))
        };
        let ctx = LootContext {
            tool,
            enchantment_level: &tool_level,
            enchantment_param: Some(level),
            world: world.as_ref().map(|w| -> &dyn LootWorld { w }),
            ..LootContext::empty()
        };
        self.eval(data, &ctx, random, |condition, eval| {
            condition.test(data, eval)
        })
    }

    fn eval(
        &self,
        data: Option<&GameData>,
        ctx: &LootContext<'_>,
        random: &mut dyn FloatRandom,
        test: impl FnOnce(&LootCondition, &mut LootEval<'_>) -> bool,
    ) -> bool {
        let Some(data) = data else {
            return false;
        };
        let item_in_tag = |item: u16, tag: &str| data.item_in_tag(item, tag);
        let holder_set = |registry: &str, entry: &str| data.holder_set(registry, entry);
        test(
            &self.condition,
            &mut LootEval {
                tables: &data.loot,
                ctx: &LootContext {
                    item_in_tag: &item_in_tag,
                    holder_set: &holder_set,
                    enchanting: Some(&data.enchanting),
                    ..*ctx
                },
                rng: &mut Rolls(random),
                additional_cost_allowed: false,
            },
        )
    }
}

/// The world of an item context: the data packs for the full item predicate, no level.
pub(super) struct ItemWorld<'a>(pub(super) &'a GameData);

impl World for ItemWorld<'_> {
    fn dimension(&self) -> &'static str {
        ""
    }

    fn block(&self, _pos: BlockPos) -> Option<BlockState> {
        None
    }

    fn biome(&self, _pos: BlockPos) -> Option<String> {
        None
    }

    fn in_tag(&self, registry: &str, tag: &str, id: &str) -> bool {
        let members = self.0.holder_set(registry, &format!("#{tag}"));
        let of = self.0.holder_set(registry, id);
        of.first().is_some_and(|id| members.contains(id))
    }
}

impl LootWorld for ItemWorld<'_> {
    fn entity_matches(
        &self,
        _entity: EntityId,
        _predicate: &full::EntityPredicate,
        _origin: Option<Vec3>,
    ) -> bool {
        false
    }

    fn location_matches(&self, _predicate: &full::LocationPredicate, _at: Vec3) -> bool {
        false
    }

    fn item_matches(&self, predicate: &full::ItemPredicate, stack: &ItemStack) -> bool {
        predicate.test(Some(self.0), stack, self)
    }

    fn clock_ticks(&self, _clock: &str) -> Option<i64> {
        None
    }

    fn profile(&self, _entity: EntityId) -> Option<soulshale_nbt::Tag> {
        None
    }
}
