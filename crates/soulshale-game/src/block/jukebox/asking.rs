//! How a jukebox in playlist mode asks plugins about swapping its disc with the chest above
//! (`INVENTORY_MOVE_ITEM`): one event per disc, the jukebox being the side that acts.

use soulshale_base::BlockPos;
use soulshale_block::PosExt;

use super::{is_in_playlist_mode, jukebox};
use crate::block::container::ContainerRef;
use crate::block::hopper::{ask_move, unchanged_by_plugins};
use crate::state::level::Level;
use crate::state::level::block_entity::BlockEntity;

/// Ticks after a refused swap in which plugins are not asked again: an empty jukebox looks for a
/// disc in every tick.
const ASK_AGAIN: i64 = 8;

/// What comes of a swap plugins were asked about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Answer {
    /// Nobody refused it, and both discs are where they were.
    Swap,
    /// A plugin cancelled one of the two moves, now or less than [`ASK_AGAIN`] ticks ago.
    Refused,
    /// Plugins changed the chest or the jukebox meanwhile: nothing moves this time.
    Changed,
}

/// Asks plugins about swapping the disc of the jukebox at `pos` with the one in `slot` of the
/// container above: first about the disc that goes into the jukebox, then about the one that
/// goes into the container, if there is one. The level is lent writable to the handlers, so both
/// places are compared with what they held after each event. What a handler makes of the event's
/// stack or of `takes_own` has no effect.
pub(super) fn ask_swap(level: &mut Level, pos: BlockPos, slot: usize) -> Answer {
    let (chest, me) = (ContainerRef::Block(pos.above()), ContainerRef::Block(pos));
    let Some(j) = jukebox(level, pos) else {
        return Answer::Changed;
    };
    let now = level.game_time();
    if j.refused_at
        .is_some_and(|at| (0..ASK_AGAIN).contains(&(now - at)))
    {
        return Answer::Refused;
    }
    let current = j.item.clone();
    let record = chest.get(level, slot);
    let writes = level.plugin_writes();
    let moves = [(chest, me, &record, false), (me, chest, &current, true)];
    for (from, to, disc, pushes) in moves {
        if disc.is_empty() {
            continue;
        }
        let asked = ask_move(level, from, to, disc.clone(), None, pushes);
        if asked.cancelled {
            if let Some(BlockEntity::Jukebox(j)) = level.block_entities.get_mut_unchanged(pos) {
                j.refused_at = Some(now);
            }
            return Answer::Refused;
        }
        // A write to the slots that still waits (of an event inside another one) would come after
        // the swap, over a disc that is not the one the plugin saw.
        if !unchanged_by_plugins(level, writes, (chest, slot, &record), me)
            || !unchanged_by_plugins(level, writes, (me, 0, &current), chest)
            // Another container, or a chest that became half of a double one, is no playlist.
            || (writes != level.plugin_writes() && !is_in_playlist_mode(level, pos))
            || level.slots_wait(pos)
            || level.slots_wait(pos.above())
        {
            return Answer::Changed;
        }
    }
    Answer::Swap
}
