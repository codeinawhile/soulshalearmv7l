//! `soulshale.blocks`: the host side of [`soulshale_abi::blocks`].

#[allow(
    unused_imports,
    clippy::wildcard_imports,
    reason = "the generated code names the definition's types"
)]
use soulshale_abi::blocks::*;
#[allow(
    unused_imports,
    clippy::wildcard_imports,
    reason = "the generated code names the definition's types"
)]
use soulshale_abi::{
    Aabb, BlockBox, BlockPos, BlockState, Bool, Bytes, Ctx, DataValue, Each, In, InOut, ItemStack,
    Items, ItemsMut, Key, Location, Opt, Owner, PluginId, Ptr, Str, Text, Uuid, Value, Vec3,
    WorldHandle,
};

soulshale_abi::soulshale_blocks!(crate::api::generate::host_interface {
    global BlocksGlobal, read BlocksRead, write BlocksWrite, host BlocksHost;
});

/// `blocks.set`. On a view that queues it ([`super::write_behind`]), the change answers at once
/// whether the block changes: whether the state it has after the writes queued before differs.
pub(crate) fn set_or_queue(
    raw: Ctx,
    world: WorldHandle,
    pos: BlockPos,
    state: BlockState,
    mode: u32,
) -> super::Result<bool> {
    use super::write_behind::{Aspect, QueuedWrite, Seen};
    let mut changed = false;
    super::write_or_queue(
        raw,
        super::Subject::Block(world, pos),
        |w| BlocksWrite::set(w, world, pos, state, mode),
        |_, w| {
            let aspect = Aspect::block(pos);
            let queued = w.write_behind().and_then(|b| {
                b.seen(&aspect, |seen| match seen {
                    Seen::Block(state) => Some(*state),
                    _ => None,
                })
            });
            let now = match queued.flatten() {
                Some(state) => state,
                None => BlocksRead::get(w, world, pos)?,
            };
            let write: QueuedWrite = Box::new(move |w: &mut dyn super::World| {
                BlocksWrite::set(w, world, pos, state, mode).map(drop)
            });
            Ok((
                now != state,
                (None, vec![(aspect, Seen::Block(state))], write),
            ))
        },
        |answer| {
            changed = answer;
            Ok(())
        },
    )?;
    Ok(changed)
}
