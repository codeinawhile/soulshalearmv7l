//! Read your own writes: what the queued writes of a world changed, per subject and aspect, for
//! the reads of the same world, from any thread, until the writes apply.
//!
//! [`seen!`] tells what a queued `[write]` call changes; the read functions of the same
//! aspects answer from it first ([`entity_prop`] and the others, called by the generated read
//! functions). An aspect no write changed reads the world.

use rustc_hash::FxHashMap;
use soulshale_abi::{
    self as abi, BlockPos, Location, Uuid, Vec3, WorldHandle, inventories::Holder,
};

use super::keep::{CallArgs, Keep, KeptData, KeptStack, KeptValue};

use super::WriteBehind;
use super::edits::{self, EntityEdit};
pub(crate) use super::edits::{
    entity_attribute, entity_effects, entity_modifiers, entity_name, entity_nbt, entity_nbt_bytes,
};
use super::places::{HolderKey, Slot};
use crate::api::{self, Error, Result, Subject, WorldRead};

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
    /// A slot of an entity or another holder ([`Aspect::named`], [`Aspect::numbered`]).
    Slot(Slot),
    /// What a mob targets.
    Target(u128),
    /// The edits of an entity's name, data, attributes and effects ([`super::edits`]): each
    /// queued one counts, not only the last.
    Edits(u128),
    /// The stack of an item entity, which an edit of its data replaces: only a guard.
    LyingStack(u128),
}

impl Aspect {
    /// The slot of the world `world` it is; `None` for anything else.
    pub(super) fn slot(&self, world: WorldHandle) -> Option<super::Take> {
        match self {
            Aspect::Slot(slot) => Some(slot.take(world)),
            _ => None,
        }
    }

    /// The entity whose slot it is; `None` for a slot of a block or a menu's own.
    pub(super) fn slot_owner(&self) -> Option<u128> {
        match self {
            Aspect::Slot(slot) => slot.owner(),
            _ => None,
        }
    }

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
    /// A mob's target, [`Uuid::NIL`] for none.
    Target(Uuid),
    /// An edit of [`Aspect::Edits`].
    Edit(EntityEdit),
}

/// The overlay of one world's queued writes: what each aspect reads, and the order number of
/// the write that changed it last.
#[derive(Default)]
pub(super) struct Overlay {
    values: FxHashMap<Aspect, (Seen, u64)>,
    /// The aspects [`Aspect::Edits`].
    pub(super) edits: edits::Edits,
}

impl Overlay {
    pub(super) fn set(&mut self, aspect: Aspect, seen: Seen, seq: u64) {
        match (aspect, seen) {
            (Aspect::Edits(entity), Seen::Edit(edit)) => self.edits.push(entity, edit, seq),
            (aspect, seen) => {
                self.values.insert(aspect, (seen, seq));
            }
        }
    }

    pub(super) fn get(&self, aspect: &Aspect) -> Option<&Seen> {
        self.values.get(aspect).map(|(seen, _)| seen)
    }

    /// What a write after the one of order number `since` changed `aspect` to.
    pub(super) fn newer(&self, aspect: &Aspect, since: Option<u64>) -> Option<&Seen> {
        let (seen, seq) = self.values.get(aspect)?;
        since.is_none_or(|since| *seq > since).then_some(seen)
    }

    /// The properties, the place, the motion and the equipment of `entity` that queued writes
    /// changed, with their order numbers.
    pub(super) fn of_entity(&self, entity: u128) -> impl Iterator<Item = (&Aspect, &Seen, u64)> {
        self.values.iter().filter_map(move |(aspect, (seen, seq))| {
            let ours = match aspect {
                Aspect::Prop(e, _) | Aspect::Location(e) | Aspect::Velocity(e) => *e == entity,
                Aspect::Slot(slot) => slot.owner() == Some(entity) && slot.equipment().is_some(),
                _ => false,
            };
            ours.then_some((aspect, seen, *seq))
        })
    }

    /// Keeps what the writes whose order numbers still wait changed: the others applied.
    pub(super) fn retain(&mut self, waits: impl Fn(u64) -> bool) {
        self.values.retain(|_, (_, seq)| waits(*seq));
        self.edits.retain(waits);
    }

    /// Takes what the write of order number `seq` changed.
    pub(super) fn of(&mut self, seq: u64) -> Vec<(Aspect, Seen)> {
        let values = self.values.extract_if(|_, (_, s)| *s == seq);
        let mut taken: Vec<_> = values.map(|(aspect, (seen, _))| (aspect, seen)).collect();
        taken.append(&mut self.edits.of(seq));
        taken
    }

    pub(super) fn clear(&mut self) {
        self.values.clear();
        self.edits.clear();
    }
}

/// What a queued write changes, for the overlay: `(aspect, seen)` pairs from its arguments.
pub fn seen_of_set(entity: Uuid, prop: u32, value: &abi::Value) -> Vec<(Aspect, Seen)> {
    // Texts read back in the world's own form; reads after the write read the world.
    KeptValue::plain(value).map_or_else(Vec::new, |kept| {
        vec![(Aspect::Prop(entity.to_u128(), prop), Seen::Value(kept))]
    })
}

/// Tells what the `[write]` call `$f` of trait `$w` with arguments `($p…)` changes, for reads
/// of the same world until it applies (a `Result<Vec<(Aspect, Seen)>>`).
macro_rules! seen {
    ($args:ident, EntitiesWrite set ($entity:ident, $prop:ident, $value:ident)) => {
        Ok::<_, $crate::api::Error>($crate::api::write_behind::overlay::seen_of_set(
            $entity, $prop, $value,
        ))
    };
    ($args:ident, EntitiesWrite teleport ($entity:ident, $to:ident)) => {
        Ok::<_, $crate::api::Error>(vec![(
            $crate::api::write_behind::Aspect::Location($entity.to_u128()),
            $crate::api::write_behind::Seen::Location(*$to),
        )])
    };
    ($args:ident, EntitiesWrite teleport_with ($entity:ident, $to:ident, $flags:ident)) => {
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
                $crate::api::write_behind::Aspect::named($holder.to_u128(), $slot),
                $crate::api::write_behind::Seen::Stack(s),
            )]
        })
    };
    ($args:ident, InventoriesWrite change_slot $p:tt) => {
        $crate::api::write_behind::overlay::seen!($args, InventoriesWrite set_slot $p)
    };
    ($args:ident, InventoriesWrite set_menu_cursor ($player:ident, $stack:ident)) => {{
        let cursor = $crate::api::write_behind::CURSOR;
        $crate::api::write_behind::overlay::seen!($args, InventoriesWrite set_slot ($player, cursor, $stack))
    }};
    ($args:ident, InventoriesWrite set_menu_slot ($player:ident, $slot:ident, $stack:ident)) => {
        $args.stack($stack).map(|s| {
            vec![(
                $crate::api::write_behind::Aspect::numbered(
                    &$crate::api::write_behind::menu_of($player),
                    $slot,
                ),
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
    ($args:ident, EntitiesWrite set_name ($entity:ident, $name:ident)) => {
        Ok::<_, $crate::api::Error>($crate::api::write_behind::edits::seen_of_name(
            $entity, &$name,
        ))
    };
    ($args:ident, EntitiesWrite merge_nbt ($entity:ident, $nbt:ident)) => {
        $crate::api::write_behind::edits::seen_of_merge($entity, $nbt)
    };
    ($args:ident, EntitiesWrite merge_nbt_bytes ($entity:ident, $nbt:ident)) => {
        $crate::api::write_behind::edits::seen_of_bytes($entity, $nbt, false)
    };
    ($args:ident, EntitiesWrite load_nbt_bytes ($entity:ident, $nbt:ident)) => {
        $crate::api::write_behind::edits::seen_of_bytes($entity, $nbt, true)
    };
    ($args:ident, EntitiesWrite set_attribute_base ($entity:ident, $attribute:ident, $base:ident)) => {
        Ok::<_, $crate::api::Error>($crate::api::write_behind::edits::seen_of_edit(
            $entity,
            $crate::api::write_behind::edits::EntityEdit::Base($attribute, $base),
        ))
    };
    ($args:ident, EntitiesWrite add_modifier ($entity:ident, $attribute:ident, $modifier:ident)) => {
        $crate::api::write_behind::edits::seen_of_modifier($entity, $attribute, $modifier, &$args)
    };
    ($args:ident, EntitiesWrite add_transient_modifier ($entity:ident, $attribute:ident, $modifier:ident)) => {
        $crate::api::write_behind::edits::seen_of_modifier($entity, $attribute, $modifier, &$args)
    };
    ($args:ident, EntitiesWrite remove_modifier ($entity:ident, $attribute:ident, $id:ident)) => {
        $crate::api::write_behind::edits::seen_of_removed_modifier($entity, $attribute, $id)
    };
    ($args:ident, EntitiesWrite add_effect ($entity:ident, $effect:ident)) => {
        Ok::<_, $crate::api::Error>($crate::api::write_behind::edits::seen_of_edit(
            $entity,
            $crate::api::write_behind::edits::EntityEdit::AddEffect(*$effect),
        ))
    };
    ($args:ident, EntitiesWrite remove_effect ($entity:ident, $effect:ident)) => {
        Ok::<_, $crate::api::Error>($crate::api::write_behind::edits::seen_of_edit(
            $entity,
            $crate::api::write_behind::edits::EntityEdit::RemoveEffect($effect),
        ))
    };
    ($args:ident, AiWrite set_target ($mob:ident, $target:ident)) => {
        Ok::<_, $crate::api::Error>(vec![(
            $crate::api::write_behind::Aspect::Target($mob.to_u128()),
            $crate::api::write_behind::Seen::Target($target),
        )])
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
                Aspect::numbered(key.clone(), i),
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
                Aspect::numbered(key.clone(), i),
                Seen::Content(c.item, c.count, args.stack(c.stack)?),
            ))
        })
        .collect()
}

/// Runs `f` with the queued writes of `world`, the world that answers a read, when writes wait
/// there and it owns `subject`; `None` otherwise (no lookup while nothing waits). Another world's
/// view answers with the writes that wait there too.
pub(super) fn with_overlay<R>(
    world: &dyn WorldRead,
    subject: Subject,
    f: impl FnOnce(&WriteBehind) -> Option<Result<R>>,
) -> Option<Result<R>> {
    let behind = world.writes_to(&subject).filter(|b| b.is_pending())?;
    world.owns(&subject).then(|| f(behind)).flatten()
}

/// The answer of a read of one aspect from the queued writes.
fn answer<R>(
    view: &dyn WorldRead,
    subject: Subject,
    aspect: impl FnOnce() -> Aspect,
    answer: impl FnOnce(&Seen) -> Result<R>,
) -> Option<Result<R>> {
    with_overlay(view, subject, |behind| behind.seen(&aspect(), answer))
}

/// `entities.get`: a queued property write first.
pub(crate) fn entity_prop(
    view: &dyn WorldRead,
    entity: Uuid,
    prop: u32,
) -> Option<Result<abi::Value>> {
    if prop == abi::entities::prop::MAX_HEALTH {
        return edits::max_health(view, entity);
    }
    let aspect = || Aspect::Prop(entity.to_u128(), prop);
    answer(view, Subject::Entity(entity), aspect, |seen| match seen {
        Seen::Value(v) => Ok(abi::Value::lend(v)),
        _ => Err(Error::unsupported()),
    })
}

/// `entities.get_many` after the world answered: the properties queued writes changed are
/// replaced in `out`.
pub(crate) fn patch_props(
    view: &dyn WorldRead,
    entity: Uuid,
    props: &[u32],
    out: &mut [abi::Value],
) -> Result<()> {
    for (prop, value) in props.iter().zip(out) {
        if let Some(seen) = entity_prop(view, entity, *prop) {
            *value = seen?;
        }
    }
    Ok(())
}

/// `entities.location`: a queued teleport or removal first, turned as a queued rotation.
pub(crate) fn entity_location(view: &dyn WorldRead, entity: Uuid) -> Option<Result<Location>> {
    use abi::entities::prop::{PITCH, YAW};
    let uuid = entity.to_u128();
    with_overlay(view, Subject::Entity(entity), |behind| {
        let moved = behind.overlay(|overlay| {
            let (seen, seq) = overlay.values.get(&Aspect::Location(uuid))?;
            Some(match seen {
                Seen::Location(l) => Ok((*l, *seq)),
                _ => Err(Error::not_found("the entity was removed")),
            })
        });
        let (at, since) = match moved {
            Some(Ok((at, seq))) => (at, Some(seq)),
            Some(Err(e)) => return Some(Err(e)),
            None => {
                let turns = [YAW, PITCH].map(|p| behind.changed(&Aspect::Prop(uuid, p)));
                if turns == [false; 2] {
                    return None;
                }
                match api::EntitiesRead::location(view, entity) {
                    Ok(at) => (at, None),
                    Err(e) => return Some(Err(e)),
                }
            }
        };
        Some(Ok(
            behind.overlay(|overlay| edits::turned(overlay, uuid, at, since))
        ))
    })
}

/// `ai.target`: a queued target first.
pub(crate) fn target(view: &dyn WorldRead, mob: Uuid) -> Option<Result<Uuid>> {
    let aspect = || Aspect::Target(mob.to_u128());
    answer(view, Subject::Entity(mob), aspect, |seen| match seen {
        Seen::Target(target) if target.to_u128() != 0 => Ok(*target),
        _ => Err(Error::has_none("the mob targets nothing")),
    })
}

/// `entities.velocity`: a queued velocity first.
pub(crate) fn entity_velocity(view: &dyn WorldRead, entity: Uuid) -> Option<Result<Vec3>> {
    let aspect = || Aspect::Velocity(entity.to_u128());
    answer(view, Subject::Entity(entity), aspect, |seen| match seen {
        Seen::Vec3(v) => Ok(*v),
        _ => Err(Error::unsupported()),
    })
}

/// `entities.data` and `blocks.data`: a queued data write first (none for a removed entry).
pub(crate) fn data(
    view: &dyn WorldRead,
    subject: Subject,
    aspect: &Aspect,
    out: &mut dyn FnMut(&abi::DataValue),
) -> Option<Result<()>> {
    let queued = |seen: &Seen| match seen {
        Seen::Data(Some(v)) => Ok(v.clone()),
        Seen::Data(None) => Err(Error::has_none("no such data")),
        _ => Err(Error::unsupported()),
    };
    // `out` is the plugin's code: it gets a copy after the queue is unlocked.
    let queued = with_overlay(view, subject, |behind| behind.seen(aspect, queued))?;
    Some(queued.map(|value| out(&abi::DataValue::lend(&value))))
}

/// What a listing of data keys is told each key by.
type Keys<'a> = &'a mut dyn FnMut(&abi::Str);

/// `entities.data_keys` and `blocks.data_keys`: the keys the world has (`read`) without those
/// queued writes removed, and those they added.
pub(crate) fn data_keys(
    view: &dyn WorldRead,
    subject: Subject,
    read: &mut dyn FnMut(Keys<'_>) -> Result<()>,
    out: Keys<'_>,
) -> Result<()> {
    let queued = with_overlay(view, subject, |behind| {
        let queued: Vec<(String, bool)> = behind.overlay(|overlay| {
            let values = overlay.values.iter();
            let changed = values.filter_map(|(aspect, (seen, _))| {
                let key = match (aspect, &subject) {
                    (Aspect::Data(e, key), Subject::Entity(uuid)) if *e == uuid.to_u128() => key,
                    (Aspect::BlockData(at, key), Subject::Block(_, p))
                        if *at == (p.x, p.y, p.z) =>
                    {
                        key
                    }
                    _ => return None,
                };
                let key = crate::api::persistent::key(key).ok()?;
                Some((key, matches!(seen, Seen::Data(Some(_)))))
            });
            changed.collect()
        });
        (!queued.is_empty()).then_some(Ok(queued))
    });
    let Some(queued) = queued.transpose()? else {
        return read(out);
    };
    read(&mut |key| {
        // SAFETY: the world lends the key for the call.
        let name = unsafe { crate::api::record_str(*key) }.unwrap_or_default();
        if !queued.iter().any(|(changed, _)| changed == name) {
            out(key);
        }
    })?;
    for (key, _) in queued.iter().filter(|(_, set)| *set) {
        out(&abi::Str::new(key));
    }
    Ok(())
}

/// `blocks.get`: a queued block write first.
pub(crate) fn block(
    view: &dyn WorldRead,
    world: WorldHandle,
    pos: BlockPos,
) -> Option<Result<abi::BlockState>> {
    answer(
        view,
        Subject::Block(world, pos),
        || Aspect::block(pos),
        |seen| match seen {
            Seen::Block(state) => Ok(*state),
            _ => Err(Error::unsupported()),
        },
    )
}

/// `inventories.slot`: a queued slot write first.
pub(crate) fn slot(
    view: &dyn WorldRead,
    holder: Uuid,
    name: &str,
) -> Option<Result<abi::ItemStack>> {
    let aspect = || Aspect::named(holder.to_u128(), name).resolved(view);
    answer(view, Subject::Entity(holder), aspect, |seen| {
        reader_stack(view, seen)
    })
}

/// `inventories.menu_cursor`: a queued write of the cursor first.
pub(crate) fn cursor(view: &dyn WorldRead, player: Uuid) -> Option<Result<abi::ItemStack>> {
    slot(view, player, super::CURSOR)
}

/// `inventories.menu_slot`: a queued write of the slot first.
pub(crate) fn menu_slot(
    view: &dyn WorldRead,
    player: Uuid,
    slot: u32,
) -> Option<Result<abi::ItemStack>> {
    let aspect = || Aspect::numbered(&super::menu_of(player), slot).resolved(view);
    answer(view, Subject::Entity(player), aspect, |seen| {
        reader_stack(view, seen)
    })
}

/// The stack of a slot a queued write changes, for a reader, who releases it.
fn reader_stack(view: &dyn WorldRead, seen: &Seen) -> Result<abi::ItemStack> {
    match seen {
        Seen::Stack(s) => s.copy_for_reader(),
        Seen::Content(item, count, s)
            if s.handle() == abi::item_stack::EMPTY && *item != 0 && *count > 0 =>
        {
            view.content_stack(*item, *count)
        }
        Seen::Content(_, _, s) => s.copy_for_reader(),
        _ => Err(Error::unsupported()),
    }
}

/// The slots of `holder` from `first` on that queued writes change, by their place in `out`:
/// `patch` gets what the write puts there.
fn patch_holder<T>(
    view: &dyn WorldRead,
    holder: &Holder,
    first: u32,
    out: &mut [T],
    patch: impl Fn(&Seen, &mut T) -> Result<()>,
) -> Result<()> {
    let key = HolderKey::from(holder);
    with_overlay(view, Subject::from(holder), |behind| {
        for (i, slot) in (first..).zip(out.iter_mut()) {
            let aspect = Aspect::numbered(key.clone(), i).resolved(view);
            if let Some(Err(e)) = behind.seen(&aspect, |seen| patch(seen, slot)) {
                return Some(Err(e));
            }
        }
        Some(Ok(()))
    })
    .unwrap_or(Ok(()))
}

/// `inventories.slots` after the world answered: the slots queued writes changed are replaced
/// in `out`, and the handles the world put there released.
pub(crate) fn patch_slots(
    view: &dyn WorldRead,
    holder: &Holder,
    first: u32,
    out: &mut [abi::ItemStack],
) -> Result<()> {
    patch_holder(view, holder, first, out, |seen, slot| match seen {
        Seen::Stack(s) => s.replace_reader(slot),
        Seen::Content(_, _, s) => {
            let new = reader_stack(view, seen)?;
            s.release_reader(slot);
            *slot = new;
            Ok(())
        }
        _ => Err(Error::unsupported()),
    })
}

/// `inventories.slot_contents` after the world answered, as [`patch_slots`].
pub(crate) fn patch_contents(
    view: &dyn WorldRead,
    holder: &Holder,
    first: u32,
    out: &mut [abi::inventories::SlotContent],
) -> Result<()> {
    patch_holder(view, holder, first, out, |seen, slot| {
        let (item, count, s) = match seen {
            Seen::Content(item, count, s) if s.handle() == abi::item_stack::EMPTY => {
                (*item, *count, s)
            }
            Seen::Content(_, _, s) | Seen::Stack(s) => {
                let (item, count) = match s.handle() {
                    abi::item_stack::EMPTY => (0, 0),
                    stack => view.stack_content(stack).unwrap_or((slot.item, slot.count)),
                };
                (item, count, s)
            }
            _ => return Err(Error::unsupported()),
        };
        s.replace_reader(&mut slot.stack)?;
        slot.item = item;
        slot.count = count;
        Ok(())
    })
}

/// `inventories.player_stamps` after the world answered: 0 for the slots queued writes changed.
pub(crate) fn patch_stamps(view: &dyn WorldRead, player: Uuid, out: &mut [u64]) -> Result<()> {
    let key = HolderKey::player(player);
    with_overlay(view, Subject::Entity(player), |behind| {
        for (i, stamp) in (0u32..).zip(out.iter_mut()) {
            if behind.changed(&Aspect::numbered(key.clone(), i)) {
                *stamp = 0;
            }
        }
        Some(Ok(()))
    })
    .unwrap_or(Ok(()))
}

/// The stamp of what `aspect` is now in `world`: a hash of the value its read answers; `None`
/// when the world cannot tell (and for persistent data entries).
pub(crate) fn aspect_stamp(world: &dyn api::World, aspect: &Aspect) -> Option<u64> {
    use api::{BlocksRead, EntitiesRead, WorldRead};
    let read: &dyn WorldRead = world;
    match aspect {
        Aspect::Prop(entity, prop) => EntitiesRead::get(read, Uuid::from_u128(*entity), *prop)
            .ok()
            .and_then(|v| value_stamp(&v)),
        Aspect::Location(entity) => EntitiesRead::location(read, Uuid::from_u128(*entity))
            .ok()
            .map(|l| location_stamp(&l)),
        Aspect::Velocity(entity) => EntitiesRead::velocity(read, Uuid::from_u128(*entity))
            .ok()
            .map(|v| vec3_stamp(&v)),
        Aspect::Block(x, y, z) => {
            let pos = BlockPos {
                x: *x,
                y: *y,
                z: *z,
            };
            BlocksRead::get(read, world.handle(), pos)
                .ok()
                .map(u64::from)
        }
        Aspect::Slot(_) => world.stamp(&aspect.slot(world.handle())?),
        Aspect::Target(mob) => {
            let target = api::AiRead::target(read, Uuid::from_u128(*mob));
            Some(hash(target.map_or(0, Uuid::to_u128)))
        }
        Aspect::LyingStack(entity) => super::edits::lying_stack(read, Uuid::from_u128(*entity)),
        Aspect::Data(..) | Aspect::BlockData(..) | Aspect::Edits(_) => None,
    }
}

/// The stamp [`aspect_stamp`] gives an aspect whose value is `seen`; `None` when `world` cannot
/// tell.
pub(crate) fn seen_stamp(world: &dyn api::World, seen: &Seen) -> Option<u64> {
    match seen {
        Seen::Value(kept) => value_stamp(&abi::Value::lend(kept)),
        Seen::Location(location) => Some(location_stamp(location)),
        Seen::Vec3(v) => Some(vec3_stamp(v)),
        Seen::Block(state) => Some(u64::from(*state)),
        Seen::Stack(stack) => world.stack_stamp(stack.handle()),
        // An empty slot; others have no stamp without making the stack.
        Seen::Content(item, count, stack)
            if stack.handle() == abi::item_stack::EMPTY && (*item == 0 || *count <= 0) =>
        {
            world.stack_stamp(abi::item_stack::EMPTY)
        }
        Seen::Target(target) => Some(hash(target.to_u128())),
        Seen::Removed | Seen::Data(_) | Seen::Content(..) | Seen::Edit(_) => None,
    }
}

pub(super) fn hash(value: impl std::hash::Hash) -> u64 {
    use std::hash::BuildHasher;
    rustc_hash::FxBuildHasher.hash_one(value)
}

/// A property value by its kind; texts have none (they read back in the world's form). Numbers and
/// flags are stamped by their value: a plugin may write as a float what reads back as an integer.
#[allow(
    clippy::cast_precision_loss,
    reason = "integer properties are far inside f64's exact integers"
)]
fn value_stamp(value: &abi::Value) -> Option<u64> {
    use abi::value_tag;
    let v = value.v;
    match value.tag {
        value_tag::NONE => Some(hash((value.tag, 0u64))),
        value_tag::BOOL | value_tag::INT => Some(number_stamp(value.i as f64)),
        value_tag::FLOAT => Some(number_stamp(value.f)),
        value_tag::VEC3 => Some(hash((
            value.tag,
            v.x.to_bits(),
            v.y.to_bits(),
            v.z.to_bits(),
        ))),
        value_tag::UUID => Some(hash((value.tag, value.uuid.to_u128()))),
        value_tag::KEY => Some(hash((value.tag, value.key))),
        _ => None,
    }
}

fn number_stamp(v: f64) -> u64 {
    hash((abi::value_tag::FLOAT, v.to_bits()))
}

fn location_stamp(l: &Location) -> u64 {
    hash((
        l.world.index,
        l.pos.x.to_bits(),
        l.pos.y.to_bits(),
        l.pos.z.to_bits(),
        l.yaw.to_bits(),
        l.pitch.to_bits(),
    ))
}

fn vec3_stamp(v: &Vec3) -> u64 {
    hash((v.x.to_bits(), v.y.to_bits(), v.z.to_bits()))
}
