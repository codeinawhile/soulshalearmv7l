//! What plugins hear of a player's spear, and what they can refuse.

use std::sync::{Arc, Mutex};

use soulshale_base::Vec3;
use soulshale_world::entity::{EntityId, Rotation};

use super::flat_level;
use crate::gameplay_actions::action;
use crate::hooks::{Event, EventKind, GameHooks, HookWorld};
use crate::item::{EquipmentSlot, ItemStack};
use crate::level::mob_env::with_mob_env;
use crate::level::{Entities, Level};

/// The attacked entities with whether the attack hits them, and how often a jab was asked for.
#[derive(Default)]
struct Guard {
    no_jab: bool,
    spared: Option<u128>,
    asked: Mutex<Vec<(u128, u32)>>,
    jabs: Mutex<u32>,
}

impl GameHooks for Guard {
    fn wants(&self, kind: EventKind) -> bool {
        matches!(
            kind,
            EventKind::PlayerAttackEntity | EventKind::GameplayAction
        )
    }

    fn event(&self, _: HookWorld<'_>, event: &mut Event) {
        if event.kind == EventKind::PlayerAttackEntity {
            self.asked.lock().unwrap().push((event.other, event.flags));
            event.cancelled = Some(event.other) == self.spared;
        } else if event.flags >> 24 == action::PIERCING_ATTACK {
            assert!(
                crate::item::item_id(&event.item[0])
                    .name()
                    .contains("iron_spear"),
                "{:?}",
                event.item
            );
            *self.jabs.lock().unwrap() += 1;
            event.cancelled = self.no_jab;
        }
    }
}

const COWS: [u128; 2] = [1, 2];
const FRAME: u128 = 3;

/// A charged player with an iron spear with Lunge, looking at two cows and an item frame in a row.
fn scene(guard: &Arc<Guard>) -> (Level, EntityId) {
    let mut level = flat_level();
    let lunge = serde_json::json!({"slots": ["hand"], "effects": {"minecraft:post_piercing_attack": [
        {"effect": {"type": "minecraft:apply_impulse", "coordinate_scale": [1.0, 0.0, 1.0],
            "direction": [0.0, 0.0, 1.0], "magnitude": 0.5}}]}});
    let lunge =
        soulshale_gamedata::enchant::Enchantment::parse("minecraft:lunge", &lunge, &|_| None);
    level.set_game_data(Some(Arc::new(soulshale_gamedata::GameData {
        enchants: soulshale_gamedata::enchant::Enchantments::new(vec![lunge]),
        ..Default::default()
    })));
    let at = Vec3::new(4.5, -60.0, 0.5);
    let mode = soulshale_config::GameMode::Survival;
    let player = crate::block::spawner_tests::add_player(&mut level, at, mode);
    let mut stack = ItemStack::new(soulshale_data::item::ids::IRON_SPEAR.0, 1);
    soulshale_gamedata::enchant::set_crafting_enchantments(&mut stack, &[(0, 1)]);
    let p = level.entities.player_mut(player).expect("player");
    p.inventory.set(p.inventory.selected, stack);
    p.survival.attack_ticker = 100;
    let mut e = level.entities.store.get_mut(player).expect("player");
    e.set_rot(Rotation {
        x_rot: 15.0,
        ..Rotation::default()
    });
    for nbt in [
        "{id:cow,NoAI:1b,Pos:[4.5d,-60d,3.0d],UUID:[I;0,0,0,1]}",
        "{id:cow,NoAI:1b,Pos:[4.5d,-60d,3.4d],UUID:[I;0,0,0,2]}",
        "{id:item_frame,Fixed:1b,Facing:2b,block_pos:[I;4,-60,3],Pos:[4.5d,-59.5d,3.9d],\
         UUID:[I;0,0,0,3]}",
    ] {
        let nbt = soulshale_nbt::snbt::parse_compound(nbt).expect("snbt");
        assert!(level.load_entity(nbt));
    }
    level.set_hooks(guard.clone());
    (level, player)
}

fn spear(ents: &Entities, player: EntityId) -> ItemStack {
    let p = ents.player(player).expect("player");
    p.inventory.selected_item().clone()
}

fn health(level: &Level) -> [f32; 2] {
    COWS.map(|c| {
        let id = level.entities.store.by_uuid(c).expect("cow");
        level.entities.mob(id).expect("cow").health
    })
}

#[test]
fn each_target_of_a_jab_and_a_charge_asks_first() {
    for charge in [false, true] {
        let guard = Arc::new(Guard {
            spared: Some(COWS[0]),
            ..Guard::default()
        });
        let (mut level, player) = scene(&guard);
        with_mob_env(&mut level, |level, ents, env, cx| {
            if !charge {
                return crate::spear::player_stab(level, ents, env, cx, player);
            }
            let p = ents.player_mut(player).expect("player");
            p.connection.movement.known_movement = Vec3::new(0.0, 0.0, 1.0);
            let weapon = spear(ents, player);
            let kinetic = crate::spear::kinetic_weapon(&weapon).expect("a spear");
            let (slot, ticks) = (EquipmentSlot::MainHand, kinetic.delay_ticks);
            crate::spear::damage_entities(
                level, ents, env, cx, player, &weapon, slot, &kinetic, ticks,
            );
        });
        let mut asked = guard.asked.lock().unwrap().clone();
        asked.sort_unstable();
        // The frame reacts to the attack itself (`Player.cannotAttack`).
        assert_eq!(asked, [(COWS[0], 1), (COWS[1], 1), (FRAME, 0)], "{charge}");
        let [spared, hit] = health(&level);
        assert!(spared == 10.0 && hit < 10.0, "{charge}: {spared} {hit}");
        assert_eq!(*guard.jabs.lock().unwrap(), u32::from(!charge));
    }
}

#[test]
fn a_refused_jab_does_nothing() {
    for no_jab in [false, true] {
        let guard = Arc::new(Guard {
            no_jab,
            ..Guard::default()
        });
        let (mut level, player) = scene(&guard);
        let before = spear(&level.entities, player);
        let sent = with_mob_env(&mut level, |level, ents, env, cx| {
            crate::spear::player_stab(level, ents, env, cx, player);
            env.out.len()
        });
        let ents = &level.entities;
        let velocity = ents.store.get(player).expect("player").velocity();
        let ticker = ents.player(player).expect("player").survival.attack_ticker;
        assert_eq!(*guard.jabs.lock().unwrap(), 1);
        assert_eq!(guard.asked.lock().unwrap().is_empty(), no_jab);
        assert_eq!(health(&level) == [10.0; 2], no_jab);
        assert_eq!(spear(ents, player) == before, no_jab, "durability");
        assert_eq!(velocity == Vec3::ZERO, no_jab, "Lunge: {velocity:?}");
        assert_eq!((ticker == 100, sent == 0), (no_jab, no_jab));
    }
}
