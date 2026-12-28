//! `Entity.ignoreExplosion` of block-like entities: an explosion they ignore neither hurts nor
//! pushes them, with and without plugins that listen.

use super::*;
use crate::hooks::{EventKind, GameHooks};
use crate::level::explosion::BlockInteraction;
use soulshale_base::Vec3;

/// Listens to the damage of entities.
struct Listens;

impl GameHooks for Listens {
    fn wants(&self, kind: EventKind) -> bool {
        kind == EventKind::EntityDamage
    }
}

const COW: u128 = 2;
const STAND: u128 = 3;
const INVISIBLE_STAND: u128 = 4;
const PAINTING: u128 = 5;
const KNOT: u128 = 6;

/// The entities an explosion of a TNT hurts and those it pushes.
fn exploded(heard: bool, wet: bool, griefing: bool) -> (Vec<u128>, Vec<u128>) {
    let mut level = flat_level();
    level.settings.mob_griefing = griefing;
    if wet {
        let water = ids::WATER.default_state();
        level.set_block(BlockPos::new(8, -60, 8), water, crate::update::CLIENTS);
    }
    for (uuid, x, data) in [
        (1, 8.5, "id:\"minecraft:tnt\""),
        (COW, 10.5, "id:\"minecraft:cow\",NoAI:1b"),
        (STAND, 10.5, "id:\"minecraft:armor_stand\""),
        (
            INVISIBLE_STAND,
            10.5,
            "id:\"minecraft:armor_stand\",Invisible:1b",
        ),
        (
            PAINTING,
            6.5,
            "id:\"minecraft:painting\",block_pos:[I;6,-60,8],facing:3b,variant:\"minecraft:kebab\"",
        ),
    ] {
        let nbt = format!("{{{data},Pos:[{x}d,-60.0d,8.5d],UUID:[I;0,0,0,{uuid}]}}");
        let nbt = soulshale_nbt::snbt::parse_compound(&nbt).expect("snbt");
        assert!(level.load_entity(nbt), "{data}");
    }
    let knot = BlockPos::new(6, -60, 8);
    crate::mob::tame::new_knot(&mut level.entities, &level.network_ids, knot, KNOT);
    if heard {
        level.set_hooks(Arc::new(Listens));
    }
    let tnt = level.entities.store.by_uuid(1);
    let interaction = if griefing {
        BlockInteraction::Destroy
    } else {
        BlockInteraction::Keep
    };
    level.explode(tnt, None, Vec3::new(8.5, -59.9, 8.5), 4.0, interaction);
    assert_eq!(level.explosion_walks(), heard);
    while level.explosion_walks() {
        level.next_explosion_hurt();
    }
    let store = &level.entities.store;
    let uuid = |id| store.get(id).expect("there").uuid();
    let hurts = level.output.explosion_hurts.iter();
    let mut hurt: Vec<u128> = hurts.map(|h| uuid(h.target)).collect();
    hurt.sort_unstable();
    let moves = |uuid: &u128| {
        let id = store.by_uuid(*uuid).expect("there");
        store.get(id).expect("there").velocity() != Vec3::ZERO
    };
    (hurt, (COW..=KNOT).filter(moves).collect())
}

#[test]
fn an_ignored_explosion_neither_hurts_nor_pushes() {
    for heard in [false, true] {
        assert_eq!(
            exploded(heard, false, true),
            (vec![COW, STAND, PAINTING, KNOT], vec![COW, STAND]),
            "an invisible armor stand ignores all explosions"
        );
        assert_eq!(
            exploded(heard, true, true),
            (vec![COW, STAND], vec![COW, STAND]),
            "attached entities ignore a source in water"
        );
        assert_eq!(
            exploded(heard, false, false),
            (vec![COW], vec![COW]),
            "all ignore an explosion that spares blocks"
        );
    }
}
