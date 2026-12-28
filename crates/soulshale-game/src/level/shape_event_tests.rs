//! `BLOCK_SHAPE`: a plugin keeps a single block while the others follow the block that changed.

#![allow(clippy::unwrap_used, reason = "a test: a failed step fails it")]

use std::sync::{Arc, Mutex};

use soulshale_base::{BlockMask, BlockPos, Direction};
use soulshale_data::block::property::{DOUBLE_BLOCK_HALF, FACING};
use soulshale_data::block::values::DoubleBlockHalf;
use soulshale_data::block::{BlockState, ids};

use super::existing_blocks_tests::{items, level_with};
use super::{Level, update};
use crate::block::hook_events::state_text;
use crate::hooks::{Event, EventKind, GameHooks, LentLevel};

const STONE: BlockPos = BlockPos::new(8, -50, 8);
const PORTAL: BlockPos = BlockPos::new(7, -50, 8);
const FENCE: BlockPos = BlockPos::new(9, -50, 8);

type Heard = (EventKind, BlockPos, Option<BlockState>, Option<BlockState>);

/// Hears `BLOCK_PHYSICS` and with `shapes` also `BLOCK_SHAPE`, which it cancels at `keep`.
struct Keeper {
    shapes: bool,
    keep: Option<BlockPos>,
    heard: Mutex<Vec<Heard>>,
}

impl Keeper {
    fn of(&self, kind: EventKind) -> Vec<Heard> {
        let heard = self.heard.lock().unwrap();
        heard.iter().filter(|h| h.0 == kind).copied().collect()
    }
}

impl GameHooks for Keeper {
    fn wants(&self, kind: EventKind) -> bool {
        kind == EventKind::BlockPhysics || self.shapes && kind == EventKind::BlockShape
    }

    fn event_level(&self, lent: &mut LentLevel<'_>, event: &mut Event) {
        let heard = (event.kind, event.pos, event.key_state, event.state);
        self.heard.lock().unwrap().push(heard);
        if event.kind == EventKind::BlockShape {
            assert_eq!(Some(lent.level.block(event.pos)), event.key_state);
            event.cancelled = self.keep == Some(event.pos);
        }
    }
}

fn keeper(level: &mut Level, shapes: bool, keep: Option<BlockPos>) -> Arc<Keeper> {
    let hooks = Arc::new(Keeper {
        shapes,
        keep,
        heard: Mutex::new(Vec::new()),
    });
    level.set_hooks(hooks.clone());
    hooks
}

/// A portal without a frame, a gap and a fence.
fn beside_a_portal() -> Level {
    level_with(&[
        (PORTAL, ids::NETHER_PORTAL.default_state()),
        (FENCE, ids::OAK_FENCE.default_state()),
    ])
}

#[test]
fn a_kept_portal_stays_while_the_fence_follows() {
    let portal = ids::NETHER_PORTAL.default_state();
    let connects = |level: &Level| state_text(level.block(FENCE)).contains("west=true");
    let mut level = beside_a_portal();
    let hooks = keeper(&mut level, true, Some(PORTAL));
    for block in [ids::STONE, ids::AIR] {
        assert!(level.set_block(STONE, block.default_state(), update::ALL));
        assert_eq!(level.block(PORTAL), portal, "{block:?}");
        assert_eq!(connects(&level), block == ids::STONE);
    }
    let asked = hooks.of(EventKind::BlockShape);
    let at: Vec<_> = asked.iter().map(|h| h.1).collect();
    assert_eq!(at, [PORTAL, FENCE, PORTAL, FENCE]);
    assert_eq!(
        (asked[0].2, asked[0].3),
        (Some(portal), Some(BlockState::AIR))
    );
    // The same for an editor's update of the portal itself.
    let mut mask = BlockMask::EMPTY;
    mask.insert(BlockMask::index(PORTAL));
    assert_eq!(level.update_marked_shapes(PORTAL.section(), &mask), 0);
    assert_eq!(level.block(PORTAL), portal);
}

/// Without a plugin that asks for it, and with one that only listens, all is as before: the
/// same blocks and the same `BLOCK_PHYSICS`.
#[test]
fn listening_changes_nothing() {
    let run = |shapes| {
        let mut level = beside_a_portal();
        let hooks = keeper(&mut level, shapes, None);
        assert!(level.set_block(STONE, ids::STONE.default_state(), update::ALL));
        assert_eq!(
            hooks.of(EventKind::BlockShape).len(),
            if shapes { 2 } else { 0 }
        );
        let blocks = [PORTAL, STONE, FENCE].map(|pos| level.block(pos));
        assert_eq!(blocks[0], BlockState::AIR);
        (blocks, hooks.of(EventKind::BlockPhysics))
    };
    assert_eq!(run(false), run(true));
}

/// Either half of a door that is kept stands alone; both together drop one door.
#[test]
fn a_kept_door_half_gives_no_second_door() {
    let half = |half| {
        let door = ids::OAK_DOOR.default_state().set(FACING, Direction::North);
        door.set(DOUBLE_BLOCK_HALF, half)
    };
    let upper = STONE.offset(0, 1, 0);
    for (broken, kept) in [(STONE, upper), (upper, STONE)] {
        let mut level = level_with(&[
            (STONE.offset(0, -1, 0), ids::STONE.default_state()),
            (STONE, half(DoubleBlockHalf::Lower)),
            (upper, half(DoubleBlockHalf::Upper)),
        ]);
        let state = level.block(kept);
        keeper(&mut level, true, Some(kept));
        assert!(level.destroy_block(broken, true, None));
        assert_eq!(level.block(kept), state);
        assert_eq!(items(&level), i32::from(broken == STONE));
        assert!(level.destroy_block(kept, true, None));
        assert_eq!(items(&level), 1);
    }
}
