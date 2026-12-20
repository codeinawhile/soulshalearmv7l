//! Read your own writes: what the queued writes of a world changed, per subject and aspect, for
//! the reads of the same world until the writes apply.
//!
//! [`seen!`] tells what a queued `[write]` call changes; the read functions of the same
//! aspects answer from it first ([`entity_prop`] and the others, called by the generated read
//! functions). An aspect no write changed reads the world.

use std::collections::HashMap;

use soulshale_abi::{
    self as abi, BlockPos, Location, Uuid, Vec3, WorldHandle, inventories::Holder,
};

use super::keep::{CallArgs, Keep, KeptData, KeptStack, KeptValue};

use super::WriteBehind;
use crate::api::{self, Error, Result, Subject};

/// A holder of item slots as a key.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct HolderKey {
    kind: u32,
    entity: u128,
    pos: (i32, i32, i32),
    container: u64,
}

impl From<&Holder> for HolderKey {
    fn from(h: &Holder) -> HolderKey {
        HolderKey {
            kind: h.kind,
            entity: h.entity.to_u128(),
            pos: (h.pos.x, h.pos.y, h.pos.z),
            container: h.container,
        }
    }
}

/// A part of a subject one write changes and reads read.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Aspect {
    /// An entity property ([`abi::entities::prop`]).
    Prop(u128, u32),
    /// Where an entity is (`teleport`), or that it is gone (`remove`).
    Location(u128),
    /// An entity's velocity.
    Velocity(u128),
    /// A persistent data entry of an entity.
    Data(u128, String),
    /// A block's state.
    Block(i32, i32, i32),
    /// A persistent data entry of a block entity.
    BlockData((i32, i32, i32), String),
    /// A named inventory slot of an entity.
    Slot(u128, String),
    /// A numbered slot of a holder.
    HolderSlot(HolderKey, u32),
}

impl Aspect {
    /// The aspect of a block.
    pub fn block(pos: BlockPos) -> Aspect {
        Aspect::Block(pos.x, pos.y, pos.z)
    }
}

/// What reads of an aspect see until the queued writes apply.
#[derive(Debug)]
pub enum Seen {
    /// A property value.
    Value(KeptValue),
    /// A location.
    Location(Location),
    /// The entity is removed.
    Removed,
    /// A vector.
    Vec3(Vec3),
    /// A data entry; `None` when removed.
    Data(Option<KeptData>),
    /// A block state.
    Block(abi::BlockState),
    /// An item stack.
    Stack(KeptStack),
    /// A slot's item, count and stack (`slot_contents`).
    Content(u32, i32, KeptStack),
}

/// The overlay of one world's queued writes: what each aspect reads, and the order number of
/// the write that changed it last.
#[derive(Default)]
pub(super) struct Overlay(HashMap<Aspect, (Seen, u64)>);

impl Overlay {
    pub(super) fn set(&mut self, aspect: Aspect, seen: Seen, seq: u64) {
        self.0.insert(aspect, (seen, seq));
    }

    pub(super) fn get(&self, aspect: &Aspect) -> Option<&Seen> {
        self.0.get(aspect).map(|(seen, _)| seen)
    }

    /// Keeps what the writes from order number `first` on changed: the earlier ones applied.
    pub(super) fn retain_from(&mut self, first: u64) {
        self.0.retain(|_, (_, seq)| *seq >= first);
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }
}

/// What a queued write changes, for the overlay: `(aspect, seen)` pairs from its arguments.
pub(crate) fn seen_of_set(
    args: &CallArgs,
    entity: Uuid,
    prop: u32,
    value: &abi::Value,
) -> Result<Vec<(Aspect, Seen)>> {
    if value.tag == abi::value_tag::TEXT {
        // Texts read back in the world's own form; reads after the write read the world.
        return Ok(Vec::new());
    }
    Ok(vec![(
        Aspect::Prop(entity.to_u128(), prop),
        Seen::Value(value.keep(args)?),
    )])
}

/// Tells what the `[write]` call `$f` of trait `$w` with arguments `($p…)` changes, for reads
/// of the same world until it applies (a `Result<Vec<(Aspect, Seen)>>`).
macro_rules! seen {
    ($args:ident, EntitiesWrite set ($entity:ident, $prop:ident, $value:ident)) => {
        $crate::api::write_behind::overlay::seen_of_set(&$args, $entity, $prop, $value)
    };
    ($args:ident, EntitiesWrite teleport ($entity:ident, $to:ident)) => {
        Ok::<_, $crate::api::Error>(vec![(
            $crate::api::write_behind::Aspect::Location($entity.to_u128()),
            $crate::api::write_behind::Seen::Location(*$to),
        )])
    };
    ($args:ident, EntitiesWrite set_velocity ($entity:ident, $v:ident)) => {
        Ok::<_, $crate::api::Error>(vec![(
            $crate::api::write_behind::Aspect::Velocity($entity.to_u128()),
            $crate::api::write_behind::Seen::Vec3($v),
        )])
    };
    ($args:ident, EntitiesWrite remove ($entity:ident)) => {
        Ok::<_, $crate::api::Error>(vec![(
            $crate::api::write_behind::Aspect::Location($entity.to_u128()),
            $crate::api::write_behind::Seen::Removed,
        )])
    };
    ($args:ident, EntitiesWrite set_data ($entity:ident, $key:ident, $value:ident)) => {
        $crate::api::write_behind::keep::Keep::keep($value, &$args).map(|v| {
            vec![(
                $crate::api::write_behind::Aspect::Data($entity.to_u128(), $key.to_owned()),
                $crate::api::write_behind::Seen::Data(Some(v)),
            )]
        })
    };
    ($args:ident, EntitiesWrite remove_data ($entity:ident, $key:ident)) => {
        Ok::<_, $crate::api::Error>(vec![(
            $crate::api::write_behind::Aspect::Data($entity.to_u128(), $key.to_owned()),
            $crate::api::write_behind::Seen::Data(None),
        )])
    };
    ($args:ident, BlocksWrite set_data ($world:ident, $pos:ident, $key:ident, $value:ident)) => {
        $crate::api::write_behind::keep::Keep::keep($value, &$args).map(|v| {
            vec![(
                $crate::api::write_behind::Aspect::BlockData(
                    ($pos.x, $pos.y, $pos.z),
                    $key.to_owned(),
                ),
                $crate::api::write_behind::Seen::Data(Some(v)),
            )]
        })
    };
    ($args:ident, BlocksWrite remove_data ($world:ident, $pos:ident, $key:ident)) => {
        Ok::<_, $crate::api::Error>(vec![(
            $crate::api::write_behind::Aspect::BlockData(($pos.x, $pos.y, $pos.z), $key.to_owned()),
            $crate::api::write_behind::Seen::Data(None),
        )])
    };
    ($args:ident, InventoriesWrite set_slot ($holder:ident, $slot:ident, $stack:ident)) => {
        $args.stack($stack).map(|s| {
            vec![(
                $crate::api::write_behind::Aspect::Slot($holder.to_u128(), $slot.to_owned()),
                $crate::api::write_behind::Seen::Stack(s),
            )]
        })
    };
    ($args:ident, InventoriesWrite set_slots ($holder:ident, $first:ident, $stacks:ident)) => {
        $crate::api::write_behind::overlay::seen_of_slots(&$args, $holder, $first, $stacks)
    };
    ($args:ident, InventoriesWrite set_slot_contents ($holder:ident, $first:ident, $contents:ident)) => {
        $crate::api::write_behind::overlay::seen_of_contents(&$args, $holder, $first, $contents)
    };
    ($args:ident, $w:ident $f:ident $p:tt) => {
        Ok::<
            Vec<(
                $crate::api::write_behind::Aspect,
                $crate::api::write_behind::Seen,
            )>,
            $crate::api::Error,
        >(Vec::new())
    };
}

pub(crate) use seen;

/// What `set_slots` changes.
pub fn seen_of_slots(
    args: &CallArgs,
    holder: &Holder,
    first: u32,
    stacks: &[abi::ItemStack],
) -> Result<Vec<(Aspect, Seen)>> {
    let key = HolderKey::from(holder);
    (first..)
        .zip(stacks)
        .map(|(i, s)| {
            Ok((
                Aspect::HolderSlot(key.clone(), i),
                Seen::Stack(args.stack(*s)?),
            ))
        })
        .collect()
}

/// What `set_slot_contents` changes.
pub fn seen_of_contents(
    args: &CallArgs,
    holder: &Holder,
    first: u32,
    contents: &[abi::inventories::SlotContent],
) -> Result<Vec<(Aspect, Seen)>> {
    let key = HolderKey::from(holder);
    (first..)
        .zip(contents)
        .map(|(i, c)| {
            Ok((
                Aspect::HolderSlot(key.clone(), i),
                Seen::Content(c.item, c.count, args.stack(c.stack)?),
            ))
        })
        .collect()
}

/// Runs `f` with the queued writes of the calling context's world when writes wait there and
/// the world owns `subject`; `None` otherwise (no lookup while nothing waits).
fn with_overlay<R>(
    raw: abi::Ctx,
    subject: Subject,
    f: impl FnOnce(&WriteBehind) -> Option<Result<R>>,
) -> Option<Result<R>> {
    let mut f = Some(f);
    let mut found = None;
    let _ = api::with_context(raw, |ctx| {
        if let Some(world) = ctx.world.as_deref()
            && let Some(behind) = world.write_behind().filter(|b| b.is_pending())
            && world.owns(&subject)
            && let Some(f) = f.take()
        {
            found = f(behind);
        }
        Ok(())
    });
    found
}

/// The answer of a read of one aspect from the queued writes.
fn answer<R>(
    raw: abi::Ctx,
    subject: Subject,
    aspect: &Aspect,
    answer: impl FnOnce(&Seen) -> Result<R>,
) -> Option<Result<R>> {
    with_overlay(raw, subject, |behind| behind.seen(aspect, answer))
}

/// `entities.get`: a queued property write first.
pub(crate) fn entity_prop(raw: abi::Ctx, entity: Uuid, prop: u32) -> Option<Result<abi::Value>> {
    let aspect = Aspect::Prop(entity.to_u128(), prop);
    answer(raw, Subject::Entity(entity), &aspect, |seen| match seen {
        Seen::Value(v) => Ok(abi::Value::lend(v)),
        _ => Err(Error::unsupported()),
    })
}

/// `entities.location`: a queued teleport or removal first.
pub(crate) fn entity_location(raw: abi::Ctx, entity: Uuid) -> Option<Result<Location>> {
    let aspect = Aspect::Location(entity.to_u128());
    answer(raw, Subject::Entity(entity), &aspect, |seen| match seen {
        Seen::Location(l) => Ok(*l),
        _ => Err(Error::not_found("the entity was removed")),
    })
}

/// `entities.velocity`: a queued velocity first.
pub(crate) fn entity_velocity(raw: abi::Ctx, entity: Uuid) -> Option<Result<Vec3>> {
    let aspect = Aspect::Velocity(entity.to_u128());
    answer(raw, Subject::Entity(entity), &aspect, |seen| match seen {
        Seen::Vec3(v) => Ok(*v),
        _ => Err(Error::unsupported()),
    })
}

/// `entities.data` and `blocks.data`: a queued data write first (nothing for a removed entry).
pub(crate) fn data(
    raw: abi::Ctx,
    subject: Subject,
    aspect: &Aspect,
    out: &mut dyn FnMut(&abi::DataValue),
) -> Option<Result<()>> {
    answer(raw, subject, aspect, |seen| match seen {
        Seen::Data(Some(v)) => {
            out(&abi::DataValue::lend(v));
            Ok(())
        }
        Seen::Data(None) => Ok(()),
        _ => Err(Error::unsupported()),
    })
}

/// `blocks.get`: a queued block write first.
pub(crate) fn block(
    raw: abi::Ctx,
    world: WorldHandle,
    pos: BlockPos,
) -> Option<Result<abi::BlockState>> {
    answer(
        raw,
        Subject::Block(world, pos),
        &Aspect::block(pos),
        |seen| match seen {
            Seen::Block(state) => Ok(*state),
            _ => Err(Error::unsupported()),
        },
    )
}

/// `inventories.slot`: a queued slot write first.
pub(crate) fn slot(raw: abi::Ctx, holder: Uuid, name: &str) -> Option<Result<abi::ItemStack>> {
    let aspect = Aspect::Slot(holder.to_u128(), name.to_owned());
    answer(raw, Subject::Entity(holder), &aspect, |seen| match seen {
        Seen::Stack(s) => s.copy_for_reader(),
        _ => Err(Error::unsupported()),
    })
}

/// `inventories.slots` after the world answered: the slots queued writes changed are replaced
/// in `out`, and the handles the world put there released.
pub(crate) fn patch_slots(
    raw: abi::Ctx,
    holder: &Holder,
    first: u32,
    out: &mut [abi::ItemStack],
) -> Result<()> {
    let key = HolderKey::from(holder);
    with_overlay(raw, Subject::from(holder), |behind| {
        for (i, slot) in (first..).zip(out.iter_mut()) {
            let aspect = Aspect::HolderSlot(key.clone(), i);
            let patched = behind.seen(&aspect, |seen| match seen {
                Seen::Stack(s) | Seen::Content(_, _, s) => s.replace_reader(slot),
                _ => Err(Error::unsupported()),
            });
            if let Some(Err(e)) = patched {
                return Some(Err(e));
            }
        }
        Some(Ok(()))
    })
    .unwrap_or(Ok(()))
}

/// `inventories.slot_contents` after the world answered, as [`patch_slots`].
pub(crate) fn patch_contents(
    raw: abi::Ctx,
    holder: &Holder,
    first: u32,
    out: &mut [abi::inventories::SlotContent],
) -> Result<()> {
    let key = HolderKey::from(holder);
    with_overlay(raw, Subject::from(holder), |behind| {
        for (i, slot) in (first..).zip(out.iter_mut()) {
            let aspect = Aspect::HolderSlot(key.clone(), i);
            let patched = behind.seen(&aspect, |seen| match seen {
                Seen::Content(item, count, s) => {
                    s.replace_reader(&mut slot.stack)?;
                    slot.item = *item;
                    slot.count = *count;
                    Ok(())
                }
                Seen::Stack(s) => s.replace_reader(&mut slot.stack),
                _ => Err(Error::unsupported()),
            });
            if let Some(Err(e)) = patched {
                return Some(Err(e));
            }
        }
        Some(Ok(()))
    })
    .unwrap_or(Ok(()))
}
