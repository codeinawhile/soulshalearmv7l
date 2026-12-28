//! What plugins change of an item entity in the events of its own tick (its damage, a block it is
//! in) counts before the tick goes on, as on Paper: before the merge with its neighbours and
//! before a destroyed item drops its contents.

use super::*;
use soulshale_base::{BlockPos, Vec3};
use soulshale_data::item::ids::{DIAMOND, SHULKER_BOX};
use soulshale_game::hooks::{
    DamageReductions, DamageWorld, DamagedBy, Event, EventKind, GameHooks, HookWorld,
};
use soulshale_game::item::ItemStack;
use soulshale_game::level::Level;
use soulshale_plugin_host::GlobalWorlds as _;
use soulshale_world::entity::EntityId;

#[path = "explosion_turns.rs"]
mod explosion_turns;

/// The item of the events, which holds 10; its neighbour holds 5.
const HURT: u128 = 0xA1;
const NEIGHBOUR: u128 = 0xA2;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Answer {
    /// Takes one item off the stack.
    TakeOne,
    Empty,
    Remove,
}

struct Listener(EventKind, Answer, Mutex<u32>);

impl Listener {
    fn answer(&self, entities: &mut soulshale_game::entities::Entities, uuid: u128) {
        if uuid != HURT || *self.2.lock().unwrap() > 0 {
            return;
        }
        *self.2.lock().unwrap() += 1;
        let id = entities.store.by_uuid(uuid).expect("the item");
        let stack = &mut entities.item_mut(id).unwrap().stack;
        match self.1 {
            Answer::TakeOne => stack.count -= 1,
            Answer::Empty => **stack = ItemStack::new(stack.item, 1),
            Answer::Remove => assert!(entities.remove_by_plugin(id)),
        }
    }
}

impl GameHooks for Listener {
    fn wants(&self, kind: EventKind) -> bool {
        kind == self.0
    }

    fn event(&self, _: HookWorld<'_>, event: &mut Event) {
        assert_ne!(event.entity, HURT, "the item's tick lends the entities");
    }

    fn event_entities(
        &self,
        _: Option<&Level>,
        entities: &mut soulshale_game::entities::Entities,
        event: &mut Event,
    ) {
        self.answer(entities, event.entity);
    }

    fn entity_damage(
        &self,
        world: DamageWorld<'_>,
        entity: u128,
        _: &str,
        _: &str,
        amount: f32,
        _: &DamageReductions,
        _: &DamagedBy,
    ) -> Option<f32> {
        let DamageWorld::Split(_, entities) = world else {
            panic!("the item's tick lends the entities");
        };
        self.answer(entities, entity);
        Some(amount)
    }
}

/// Adds an item one tick before its merge.
fn item(level: &mut Level, uuid: u128, at: Vec3, stack: &str) -> EntityId {
    let data = format!(
        "{{id:\"minecraft:item\",NoGravity:1b,PickupDelay:1000s,Pos:[{}d,{}d,{}d],Item:{stack}}}",
        at.x, at.y, at.z
    );
    let data = soulshale_nbt::snbt::parse_compound(&data).unwrap();
    assert!(level.load_entity(data.with("UUID", soulshale_nbt::Tag::uuid(uuid))));
    let id = level.entities.store.by_uuid(uuid).unwrap();
    level.entities.item_mut(id).unwrap().tick_count = 39;
    id
}

/// The diamonds lying around, by stack.
fn diamonds(level: &Level) -> Vec<i32> {
    let ents = &level.entities;
    let items = ents.store.ids().filter_map(|id| ents.item(id));
    let diamonds = items.filter(|d| d.stack.item == DIAMOND.0);
    let mut counts: Vec<i32> = diamonds.map(|d| d.stack.count).collect();
    counts.sort_unstable();
    counts
}

#[test]
fn changes_in_the_events_of_an_items_tick_count_at_once() {
    let (dir, mut server) = start("item-tick-events", "");
    let uuid = 0x52;
    let _inbound = server.join_unread("Watcher", uuid, None, 2);
    server.step_until_held(WorldId(0), uuid);
    let inside = soulshale_game::gameplay_actions::kind_of(
        soulshale_game::gameplay_actions::action::INSIDE_BLOCK,
    );
    let one = r#"{id:"minecraft:diamond",count:10}"#;
    let boxed = r#"{id:"minecraft:shulker_box",count:1,components:{"minecraft:container":[{slot:0,item:{id:"minecraft:diamond",count:10}}]}}"#;
    for (kind, answer, stack, left) in [
        (EventKind::EntityDamage, Answer::TakeOne, one, vec![14]),
        (EventKind::EntityDamage, Answer::Remove, one, vec![5]),
        (inside, Answer::TakeOne, one, vec![14]),
        (inside, Answer::Remove, one, vec![5]),
        // Destroyed by the damage: what the handler took out does not drop as well.
        (EventKind::EntityDamage, Answer::Empty, boxed, vec![5]),
    ] {
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        let level = worlds.world(0).unwrap().level_mut();
        let player = level.entities.player_by_uuid(uuid).unwrap();
        let at = level.entities.store.get(player).unwrap().pos();
        let block = BlockPos::containing(at.x, at.y + 20.0, at.z);
        let at = Vec3::new(
            f64::from(block.x) + 0.5,
            f64::from(block.y) + 0.4,
            f64::from(block.z) + 0.5,
        );
        let hurt = item(level, HURT, at, stack);
        item(level, NEIGHBOUR, at, r#"{id:"minecraft:diamond",count:5}"#);
        if kind == inside {
            level.set_block_and_update(block, soulshale_data::block::ids::COBWEB.default_state());
            let mut entity = level.entities.store.get_mut(hurt).unwrap();
            entity.set_velocity(Vec3::new(0.01, 0.0, 0.0));
        } else {
            let data = level.entities.item_mut(hurt).unwrap();
            data.fire_ticks = 20;
            data.health = if data.stack.item == SHULKER_BOX.0 {
                1
            } else {
                5
            };
        }
        let listener = Arc::new(Listener(kind, answer, Mutex::new(0)));
        level.set_hooks(listener.clone());
        drop(worlds);
        server.step_once();
        let mut worlds = lent::LentWorlds::new(&mut server);
        worlds.lend();
        let level = worlds.world(0).unwrap().level_mut();
        let what = format!("{kind:?} {answer:?}");
        assert_eq!(*listener.2.lock().unwrap(), 1, "{what}");
        assert_eq!(diamonds(level), left, "{what}");
        level.set_block_and_update(block, soulshale_data::block::BlockState::AIR);
        let ids: Vec<_> = level.entities.store.ids().collect();
        for id in ids {
            if level.entities.item(id).is_some() {
                assert!(level.entities.remove_by_plugin(id));
            }
        }
    }
    server.shutdown();
    let _ = fs::remove_dir_all(&dir);
}
