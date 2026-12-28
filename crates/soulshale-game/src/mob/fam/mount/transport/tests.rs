//! What a copper golem moves is there once, whatever plugins and hoppers do in the same tick.

use std::sync::{Arc, Mutex};

use super::*;
use crate::hooks::{Event, EventKind, GameHooks, HookWorld};
use crate::level::mob_env::with_mob_env;
use crate::level::tests::flat_level;
use crate::state::Level;
use soulshale_data::block::ids;
use soulshale_world::entity::EntityId;

/// Records the moves; cancels them with `cancel`.
struct OnMove {
    cancel: bool,
    seen: Mutex<Vec<(u128, Option<ItemStack>, i64)>>,
}

impl GameHooks for OnMove {
    fn wants(&self, kind: EventKind) -> bool {
        kind == EventKind::InventoryMoveItem
    }

    fn event(&self, _: HookWorld<'_>, event: &mut Event) {
        let seen = (event.other, event.item.first().cloned(), event.value);
        self.seen.lock().unwrap().push(seen);
        event.cancelled = self.cancel;
    }
}

const CHEST: BlockPos = BlockPos::new(4, -60, 4);
const C: ContainerRef = ContainerRef::Block(CHEST);

fn stone(count: i32) -> ItemStack {
    ItemStack::new(soulshale_data::item::ids::STONE.0, count)
}

fn golem(level: &mut Level) -> EntityId {
    let nbt = "{id:\"minecraft:copper_golem\",Pos:[4.5d,-60d,6.5d],UUID:[I;0,0,0,1]}";
    assert!(level.load_entity(soulshale_nbt::snbt::parse_compound(nbt).unwrap()));
    level.entities.store.by_uuid(1).unwrap()
}

fn held(level: &Level, id: EntityId) -> i32 {
    let m = level.entities.mob(id).unwrap();
    m.equipment.get(EquipmentSlot::MainHand).count
}

/// Runs `f` as the golem's tick, then what the server does after it.
fn tick(level: &mut Level, id: EntityId, f: fn(&mut Tick<'_, '_>, &mut Transport, ContainerRef)) {
    let actions = with_mob_env(level, |level, ents, env, cx| {
        let mut t = Tick {
            level,
            ents,
            env,
            cx,
            id,
        };
        f(&mut t, &mut Transport::default(), C);
        std::mem::take(&mut t.cx.actions)
    });
    let mut cx = crate::mob::MobContext {
        actions,
        ..Default::default()
    };
    let mut ents = std::mem::take(&mut level.entities);
    settle_containers(level, &mut ents, &mut cx, 0);
    level.entities = ents;
    let left = |a: &WorldAction| matches!(a, WorldAction::ContainerSlots(..));
    assert!(
        !cx.actions.iter().any(left),
        "nothing writes the chest later"
    );
}

#[test]
fn a_golem_moves_each_item_once() {
    for cancel in [false, true] {
        let mut level = flat_level();
        level.set_block(CHEST, ids::CHEST.default_state(), crate::update::CLIENTS);
        C.set(&mut level, 3, stone(20));
        let id = golem(&mut level);
        let hooks = Arc::new(OnMove {
            cancel,
            seen: Mutex::default(),
        });
        level.set_hooks(hooks.clone());
        tick(&mut level, id, pick_up_items);
        let (left, taken) = if cancel { (20, 0) } else { (4, 16) };
        assert_eq!((C.get(&level, 3).count, held(&level, id)), (left, taken));
        if cancel {
            level
                .entities
                .mob_mut(id)
                .unwrap()
                .equipment
                .set(EquipmentSlot::MainHand, stone(16));
            C.set(&mut level, 3, stone(4));
        }
        C.set(&mut level, 0, stone(60));
        tick(&mut level, id, put_down_item);
        let total = C.get(&level, 0).count + C.get(&level, 1).count + C.get(&level, 3).count;
        assert_eq!(total + held(&level, id), 80, "none lost, none doubled");
        assert_eq!(held(&level, id), if cancel { 16 } else { 0 });
        let seen = hooks.seen.lock().unwrap().clone();
        assert_eq!(seen, [(1, Some(stone(16)), 0), (1, Some(stone(16)), 1)]);
    }
}
