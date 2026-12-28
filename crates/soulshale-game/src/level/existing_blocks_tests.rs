//! Updates of blocks an editor wrote without any (`Level::update_marked_shapes`,
//! `Level::update_marked_neighbors`).

#![allow(clippy::unwrap_used, reason = "a test: a failed step fails it")]

use std::sync::{Arc, Mutex, OnceLock};

use soulshale_base::{BlockMask, BlockPos, Direction};
use soulshale_block::{PosExt, StateExt};
use soulshale_data::block::property::{
    CHEST_TYPE, DOUBLE_BLOCK_HALF, EXTENDED, FACING, LIT, POWERED,
};
use soulshale_data::block::values::{ChestType, DoubleBlockHalf};
use soulshale_data::block::{BlockId, BlockState, ids};
use soulshale_gamedata::GameData;
use soulshale_gamedata::loot::LootTables;

use super::tests::{flat_level, tick};
use super::{Level, update};
use crate::block::hook_events::state_text;
use crate::hooks::{Event, EventKind, GameHooks, HookWorld, LentLevel};
use crate::map::search::tests::vanilla_packs;

/// In the air, at the west side of the border between the chunks 0, 0 and 1, 0.
const WEST: BlockPos = BlockPos::new(15, -50, 8);
const EAST: BlockPos = BlockPos::new(16, -50, 8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pass {
    Shapes,
    Neighbors,
}

type Blocks = Vec<(BlockPos, BlockState)>;

/// The game's data with its loot tables.
fn game_data() -> Arc<GameData> {
    static DATA: OnceLock<Arc<GameData>> = OnceLock::new();
    let data = DATA.get_or_init(|| {
        let loot = Arc::new(LootTables::load(vanilla_packs().roots()));
        let data = (*soulshale_gamedata::test_support::vanilla_data()).clone();
        Arc::new(GameData { loot, ..data })
    });
    data.clone()
}

/// A level with loot, and `blocks` written as an editor does, without updates.
pub(super) fn level_with(blocks: &[(BlockPos, BlockState)]) -> Level {
    let mut level = flat_level();
    level.set_game_data(Some(game_data()));
    for &(pos, state) in blocks {
        let index = BlockMask::index(pos);
        let write = |i| (i == index).then_some(state.0);
        let wrote = level.set_section_blocks(pos.chunk(), pos.section().y, write);
        assert_eq!(wrote, Some(1));
    }
    level
}

/// Runs a pass for each block in turn; the marked blocks that changed.
fn run(level: &mut Level, pass: Pass, blocks: &[BlockPos]) -> usize {
    let mut changed = 0;
    for &pos in blocks {
        let mut mask = BlockMask::EMPTY;
        mask.insert(BlockMask::index(pos));
        match pass {
            Pass::Shapes => changed += level.update_marked_shapes(pos.section(), &mask),
            Pass::Neighbors => level.update_marked_neighbors(pos.section(), &mask),
        }
    }
    changed
}

/// The items lying around.
pub(super) fn items(level: &Level) -> i32 {
    let ids = level.entities.store.ids();
    let items = ids.filter_map(|id| level.entities.item(id));
    items.map(|item| item.stack.count).sum()
}

#[test]
fn blocks_take_their_shape_across_a_chunk_border() {
    for (block, west, east) in [
        (ids::OAK_FENCE, "east=true", "west=true"),
        (ids::COBBLESTONE_WALL, "east=low", "west=low"),
    ] {
        let mut level = level_with(&[(WEST, block.default_state()), (EAST, block.default_state())]);
        assert!(run(&mut level, Pass::Shapes, &[WEST, EAST]) >= 1);
        assert!(state_text(level.block(WEST)).contains(west), "{block:?}");
        assert!(state_text(level.block(EAST)).contains(east), "{block:?}");
        // Nothing is left to change.
        assert_eq!(run(&mut level, Pass::Shapes, &[WEST, EAST]), 0);
    }
    let stairs = |facing| ids::OAK_STAIRS.default_state().set(FACING, facing);
    let blocks = [
        (WEST, stairs(Direction::East)),
        (EAST, stairs(Direction::North)),
    ];
    let mut level = level_with(&blocks);
    assert_eq!(run(&mut level, Pass::Shapes, &[WEST, EAST]), 1);
    assert!(state_text(level.block(WEST)).contains("shape=outer_left"));
    assert_eq!(items(&level), 0);
}

/// The data of a chest at x with three of `item`.
fn filled(x: i32, item: &str) -> soulshale_nbt::Compound {
    let nbt = format!(
        "{{id:\"minecraft:chest\",x:{x},y:-50,z:8,Items:[{{id:\"{item}\",count:3,Slot:0b}}]}}"
    );
    soulshale_nbt::snbt::parse_compound(&nbt).unwrap()
}

#[test]
fn chest_halves_join_across_a_chunk_border_and_keep_their_items() {
    let half = |kind| ids::CHEST.default_state().set(CHEST_TYPE, kind);
    let mut level = level_with(&[
        (WEST, half(ChestType::Left)),
        (EAST, half(ChestType::Single)),
    ]);
    let contents = [
        (WEST, filled(15, "minecraft:diamond")),
        (EAST, filled(16, "minecraft:emerald")),
    ];
    for (pos, nbt) in &contents {
        assert!(level.load_block_entity_nbt(*pos, nbt));
    }
    assert_eq!(run(&mut level, Pass::Shapes, &[WEST, EAST]), 1);
    run(&mut level, Pass::Neighbors, &[WEST, EAST]);
    assert_eq!(level.block(WEST), half(ChestType::Left));
    assert_eq!(level.block(EAST), half(ChestType::Right));
    for (pos, nbt) in &contents {
        let saved = level.block_entity_nbt(*pos).unwrap();
        assert_eq!(saved.get("Items"), nbt.get("Items"));
    }
    assert_eq!(items(&level), 0);
}

#[test]
fn a_block_that_cannot_stay_drops_once() {
    let above = WEST.above();
    let door = |half| ids::OAK_DOOR.default_state().set(DOUBLE_BLOCK_HALF, half);
    let cases: [(&str, Blocks, Pass, i32); 5] = [
        (
            "torch",
            vec![(WEST, ids::TORCH.default_state())],
            Pass::Shapes,
            1,
        ),
        (
            "rail",
            vec![(WEST, ids::RAIL.default_state())],
            Pass::Neighbors,
            1,
        ),
        (
            "lower half",
            vec![(WEST, door(DoubleBlockHalf::Lower))],
            Pass::Shapes,
            1,
        ),
        (
            "upper half",
            vec![(WEST, door(DoubleBlockHalf::Upper))],
            Pass::Shapes,
            0,
        ),
        (
            "whole door",
            vec![
                (WEST, door(DoubleBlockHalf::Lower)),
                (above, door(DoubleBlockHalf::Upper)),
            ],
            Pass::Shapes,
            1,
        ),
    ];
    for (name, blocks, pass, drops) in cases {
        let mut level = level_with(&blocks);
        let marked = [WEST, above];
        let changed = run(&mut level, pass, &marked);
        // The upper half goes with the lower one.
        assert_eq!(changed, usize::from(pass == Pass::Shapes), "{name}");
        for pass in [Pass::Shapes, Pass::Neighbors] {
            assert_eq!(run(&mut level, pass, &marked), 0, "{name}");
        }
        assert!(
            level.block(WEST).is_air() && level.block(above).is_air(),
            "{name}"
        );
        assert_eq!(items(&level), drops, "{name}");
    }
}

#[test]
fn blocks_start_to_react() {
    let side = WEST.relative(Direction::North);
    let power = (EAST, ids::REDSTONE_BLOCK.default_state());
    let piston = ids::PISTON.default_state().set(FACING, Direction::North);
    let reacts = |block: BlockState, pass, done: &dyn Fn(&Level) -> bool| {
        let mut level = level_with(&[(WEST, block), power]);
        for _ in 0..12 {
            tick(&mut level);
        }
        assert_eq!(level.block(WEST), block, "nothing moves by itself");
        run(&mut level, pass, &[WEST]);
        for _ in 0..12 {
            tick(&mut level);
        }
        assert!(done(&level), "{block:?} {:?}", level.block(WEST));
    };
    let falls = |level: &Level| level.block(WEST).is_air();
    reacts(ids::SAND.default_state(), Pass::Shapes, &falls);
    let flows = |level: &Level| level.block(WEST.below()).is(ids::WATER);
    reacts(ids::WATER.default_state(), Pass::Shapes, &flows);
    reacts(ids::WATER.default_state(), Pass::Neighbors, &flows);
    let extends =
        |level: &Level| level.block(WEST).flag(EXTENDED) && level.block(side).is(ids::PISTON_HEAD);
    reacts(piston, Pass::Neighbors, &extends);
    let lights = |level: &Level| level.block(WEST).flag(LIT);
    reacts(ids::REDSTONE_LAMP.default_state(), Pass::Neighbors, &lights);
}

#[test]
fn a_marked_observer_pulses_once() {
    let observer = ids::OBSERVER.default_state();
    let mut level = level_with(&[(WEST, observer)]);
    run(&mut level, Pass::Neighbors, &[WEST]);
    assert!(!soulshale_block::BlockLevel::has_block_tick(
        &level,
        WEST,
        ids::OBSERVER
    ));
    assert_eq!(run(&mut level, Pass::Shapes, &[WEST]), 0);
    let powered: Vec<_> = (0..12)
        .map(|_| {
            tick(&mut level);
            level.block(WEST).flag(POWERED)
        })
        .collect();
    assert_eq!(powered.iter().filter(|&&on| on).count(), 2, "{powered:?}");
    assert_eq!(level.block(WEST), observer);
}

/// Through a solid block only the comparator update reaches it, no neighbour update.
#[test]
fn a_comparator_reads_a_marked_container() {
    let at = WEST.relative(Direction::West);
    let comparator = ids::COMPARATOR.default_state().set(FACING, Direction::East);
    let mut level = level_with(&[
        (at.below(), ids::STONE.default_state()),
        (at, comparator),
        (WEST, ids::STONE.default_state()),
        (EAST, ids::CHEST.default_state()),
    ]);
    assert!(level.load_block_entity_nbt(EAST, &filled(16, "minecraft:diamond")));
    for on in [false, true] {
        if on {
            run(&mut level, Pass::Neighbors, &[EAST]);
        }
        for _ in 0..4 {
            tick(&mut level);
        }
        assert_eq!(level.block(at).flag(POWERED), on);
    }
}

/// Replaces [`WEST`] in its first physics event, or breaks it with its drops.
struct Writer {
    new: Option<BlockId>,
    done: Mutex<bool>,
}

impl GameHooks for Writer {
    fn wants(&self, kind: EventKind) -> bool {
        kind == EventKind::BlockPhysics
    }

    fn event(&self, _: HookWorld<'_>, event: &mut Event) {
        panic!("the level is not lent: {event:?}");
    }

    fn event_level(&self, lent: &mut LentLevel<'_>, event: &mut Event) {
        if event.pos != WEST || std::mem::replace(&mut *self.done.lock().unwrap(), true) {
            return;
        }
        let level = &mut *lent.level;
        level.note_plugin_write();
        if let Some(new) = self.new {
            assert!(level.set_block(WEST, new.default_state(), update::ALL));
        } else {
            let tool = crate::item::ItemStack::EMPTY;
            assert!(crate::block::break_naturally(
                level, WEST, &tool, None, true, false, false
            ));
        }
    }
}

/// A handler that breaks or replaces the block in the middle of its update: the block is not
/// written back and drops no second time.
#[test]
fn a_block_its_handler_takes_is_neither_copied_nor_lost() {
    let fence = ids::OAK_FENCE;
    for (block, pass) in [
        // Has to go, asked before; connects, told after.
        (ids::DANDELION, Pass::Shapes),
        (fence, Pass::Shapes),
        (fence, Pass::Neighbors),
        (ids::RAIL, Pass::Neighbors),
    ] {
        for new in [None, Some(ids::STONE)] {
            let mut level =
                level_with(&[(WEST, block.default_state()), (EAST, fence.default_state())]);
            let hooks = Arc::new(Writer {
                new,
                done: Mutex::new(false),
            });
            level.set_hooks(hooks.clone());
            run(&mut level, pass, &[WEST]);
            assert!(*hooks.done.lock().unwrap(), "{block:?} {pass:?}");
            let expected = new.map_or(BlockState::AIR, BlockId::default_state);
            assert_eq!(level.block(WEST), expected, "{block:?} {pass:?}");
            let dropped = i32::from(new.is_none());
            assert_eq!(items(&level), dropped, "{block:?} {pass:?} {new:?}");
        }
    }
}

/// The same with a filled chest half that joins: its contents drop once.
#[test]
fn a_chest_its_handler_takes_drops_its_items_once() {
    let half = |kind| ids::CHEST.default_state().set(CHEST_TYPE, kind);
    for (new, drops) in [(None, 4), (Some(ids::STONE), 3)] {
        let mut level = level_with(&[
            (WEST, half(ChestType::Single)),
            (EAST, half(ChestType::Right)),
        ]);
        assert!(level.load_block_entity_nbt(WEST, &filled(15, "minecraft:diamond")));
        let hooks = Arc::new(Writer {
            new,
            done: Mutex::new(false),
        });
        level.set_hooks(hooks.clone());
        run(&mut level, Pass::Shapes, &[WEST, EAST]);
        run(&mut level, Pass::Neighbors, &[WEST, EAST]);
        assert!(*hooks.done.lock().unwrap());
        let expected = new.map_or(BlockState::AIR, BlockId::default_state);
        assert_eq!(level.block(WEST), expected);
        assert!(level.block_entity_nbt(WEST).is_none());
        assert_eq!(items(&level), drops, "{new:?}");
    }
}

/// Takes every physics event, in batches or one by one, and does nothing.
struct Listener {
    batches: bool,
}

impl GameHooks for Listener {
    fn wants(&self, kind: EventKind) -> bool {
        kind == EventKind::BlockPhysics
    }

    fn event_level(&self, _: &mut LentLevel<'_>, _: &mut Event) {}

    fn physics_batch(
        &self,
        _: &mut Level,
        _: bool,
        _: BlockState,
        entries: &mut [crate::hooks::PhysicsEntry],
    ) -> Option<usize> {
        self.batches.then_some(entries.len())
    }
}

/// The time of both passes for a whole section. Run with
/// `cargo test --release -p soulshale-game section_updates_bench -- --ignored --nocapture`.
#[test]
#[ignore = "benchmark"]
fn section_updates_bench() {
    type Fill = fn(usize) -> BlockId;
    let cases: [(&str, Fill); 5] = [
        ("stone", |_| ids::STONE),
        ("oak fences", |_| ids::OAK_FENCE),
        ("redstone wire on stone, in turns", |i| {
            if i >> 8 & 1 == 0 {
                ids::STONE
            } else {
                ids::REDSTONE_WIRE
            }
        }),
        ("redstone wire, all breaks", |_| ids::REDSTONE_WIRE),
        ("a quarter of that", |i| {
            if i < 1024 {
                ids::REDSTONE_WIRE
            } else {
                ids::AIR
            }
        }),
    ];
    let section = soulshale_base::SectionPos::new(0, -2, 0);
    let all = BlockMask::from_words([u64::MAX; 64]);
    for (name, fill) in cases {
        for (listener, batches) in [
            ("none", None),
            ("single", Some(false)),
            ("batches", Some(true)),
        ] {
            let mut best = [f64::MAX; 2];
            let mut changed = 0;
            for _ in 0..10 {
                let mut level = level_with(&[]);
                level.set_section_blocks(section.chunk(), section.y, |i| {
                    Some(fill(i).default_state().0)
                });
                if let Some(batches) = batches {
                    level.set_hooks(Arc::new(Listener { batches }));
                }
                let started = std::time::Instant::now();
                changed = level.update_marked_shapes(section, &all);
                let shaped = std::time::Instant::now();
                level.update_marked_neighbors(section, &all);
                let times = [shaped - started, shaped.elapsed()];
                for (best, time) in best.iter_mut().zip(times) {
                    *best = best.min(time.as_secs_f64() * 1000.0);
                }
            }
            println!(
                "{name}, listener {listener}: shapes {:.3} ms ({changed} changed), neighbors {:.3} ms",
                best[0], best[1]
            );
        }
    }
}
