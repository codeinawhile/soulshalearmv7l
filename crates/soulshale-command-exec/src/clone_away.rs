//! `/clone` with a world that is not at hand (the dimensions side by side, from a function or a
//! command block).
//!
//! Only the destination's world knows whether its chunks are loaded, and the next command may
//! change the source. So `move` takes the blocks out at once without any effect on their
//! surroundings ([`Taken`]) and holds the source's chunks. Placed, the source gets the updates of
//! the clearing; refused, or when the destination's world goes before, each block is put back as it
//! was. Whatever becomes of the command, the blocks are in one of the two worlds.

use soulshale_base::{BlockPos, ChunkPos};
use soulshale_command::error::CommandError;
use soulshale_data::block::ids;
use soulshale_game::level::{Level, update};
use soulshale_world::chunks::{FULL_LEVEL, TicketId};

use crate::blocks_cmd::{
    CloneBlocks, ClonePlan, clone_clear, clone_collect, clone_now, clone_place, clone_result,
    has_chunks_at, not_loaded, place_flags,
};
use crate::engine::handle_error;
use crate::handover::{at_or_in, in_world};
use crate::source::CommandSource;
use crate::syntax::CloneMode;
use crate::{Env, WorldId};

/// A world and two opposite corners of an area in it.
type Area = (WorldId, [BlockPos; 2]);

/// A clone whose areas are checked where they are.
pub(crate) struct CloneTrip {
    pub(crate) from: Area,
    pub(crate) to: Area,
    pub(crate) plan: ClonePlan,
    pub(crate) source: CommandSource,
}

/// The checks of an area in its own world: the first `named` corners are arguments
/// (`BlockPosArgument.getLoadedBlockPos`), all of it is loaded (`hasChunksAt`).
fn check(level: &Level, corners: [BlockPos; 2], named: usize) -> Result<(), CommandError> {
    for pos in corners.iter().take(named) {
        if !level.in_height(pos.y) {
            return Err(CommandError::new("argument.pos.outofworld", vec![]));
        }
        if !level.is_loaded(*pos) {
            return Err(not_loaded());
        }
    }
    let [a, b] = corners;
    if has_chunks_at(level, a, b) {
        Ok(())
    } else {
        Err(not_loaded())
    }
}

impl CloneTrip {
    pub(crate) fn start(self, env: &mut Env<'_>) {
        at_or_in(env, self.from.0, move |env| self.take(env));
    }

    /// In the source's world.
    fn take(self, env: &mut Env<'_>) {
        let CloneTrip {
            from: (from, corners),
            to: (to, target),
            plan,
            source,
        } = self;
        let checked = check(env.level, corners, 2);
        if from == to {
            let done = checked
                .and_then(|()| check(env.level, target, 1))
                .and_then(|()| clone_now(env, &plan, (from, to), &source));
            if let Err(e) = done {
                handle_error(&source, env, &e, false);
            }
            return;
        }
        if let Err(e) = checked {
            return handle_error(&source, env, &e, false);
        }
        let blocks = clone_collect(env, &plan, false);
        let mut taken = Taken {
            blocks: Some(blocks),
            left: None,
            source,
        };
        if plan.mode == CloneMode::Move {
            taken.clear(env, &plan);
        }
        at_or_in(env, to, move |env| taken.place(env, target, plan.strict));
    }
}

/// The blocks of a clone on their way. Dropped, it settles the source of a `move`.
struct Taken {
    /// The blocks, until they are placed.
    blocks: Option<CloneBlocks>,
    /// What `move` left behind; none for a copy.
    left: Option<Left>,
    source: CommandSource,
}

/// The source of a `move` whose blocks are on their way.
struct Left {
    world: WorldId,
    clear: std::collections::VecDeque<BlockPos>,
    offset: BlockPos,
    strict: bool,
    /// Keep its chunks loaded.
    tickets: Vec<TicketId>,
}

impl Taken {
    fn clear(&mut self, env: &mut Env<'_>, plan: &ClonePlan) {
        let Some(blocks) = &mut self.blocks else {
            return;
        };
        let clear = std::mem::take(&mut blocks.clear);
        clone_clear(env.level, &clear, place_flags(true));
        let (min, max) = (plan.min, plan.max);
        let chunks = &mut env.level.chunks;
        let tickets = (min.z >> 4..=max.z >> 4)
            .flat_map(|z| (min.x >> 4..=max.x >> 4).map(move |x| ChunkPos::new(x, z)))
            .map(|pos| chunks.add_ticket_deferred(pos, FULL_LEVEL))
            .collect();
        self.left = Some(Left {
            world: env.world,
            clear,
            offset: plan.offset,
            strict: plan.strict,
            tickets,
        });
    }

    /// In the destination's world.
    fn place(mut self, env: &mut Env<'_>, target: [BlockPos; 2], strict: bool) {
        let done = check(env.level, target, 1).and_then(|()| {
            let count = self
                .blocks
                .take()
                .map_or(0, |blocks| clone_place(env.level, blocks, strict, false));
            clone_result(count, &self.source, env)
        });
        if let Err(e) = done {
            handle_error(&self.source, env, &e, false);
        }
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        let Some(left) = self.left.take() else {
            return;
        };
        let back = self.blocks.take();
        let (world, lost) = (left.world, back.is_some());
        let sent = in_world(&*self.source.frame, world, move |env| {
            left.settle(back, env);
        });
        if !sent && lost {
            log::error!("The blocks of a /clone could not go back: their world is gone");
        }
    }
}

impl Left {
    /// In the source's world: the blocks went (`None`), or come back.
    fn settle(self, back: Option<CloneBlocks>, env: &mut Env<'_>) {
        let level = &mut *env.level;
        if let Some(back) = back {
            self.put_back(&back, level);
        } else if !self.strict {
            let mut clear = self.clear;
            clear.retain(|&pos| level.block(pos).is_air());
            clone_clear(level, &clear, update::ALL);
        }
        for ticket in self.tickets {
            level.chunks.remove_ticket(ticket);
        }
    }

    /// A block a later command set meanwhile stays: after a refused clone it replaces the old one
    /// in Vanilla too.
    fn put_back(&self, back: &CloneBlocks, level: &mut Level) {
        let flags = place_flags(true);
        level.block_batch(|level| {
            for info in back.solid.iter().chain(&back.entities).chain(&back.other) {
                let pos = BlockPos::new(
                    info.pos.x.saturating_sub(self.offset.x),
                    info.pos.y.saturating_sub(self.offset.y),
                    info.pos.z.saturating_sub(self.offset.z),
                );
                let now = level.block(pos);
                if !now.is_air() && ![ids::WATER, ids::LAVA].contains(&now.block()) {
                    continue;
                }
                level.set_block(pos, info.state, flags);
                if let Some(nbt) = &info.entity {
                    level.load_block_entity_nbt(pos, nbt);
                }
            }
        });
    }
}
