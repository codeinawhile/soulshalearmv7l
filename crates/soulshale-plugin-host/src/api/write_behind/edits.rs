//! Read your own writes to an entity whose reads show more than one write at a time: its name,
//! its data (NBT), its attributes and its effects. The queued writes of an entity are kept in
//! their order ([`EntityEdit`]) and a read makes them on what the world answers.

use rustc_hash::FxHashMap;
use soulshale_abi::entities::{
    ActiveEffect, AttributeModifier, AttributeValue, EffectSpec, attribute_op, effect_flag, prop,
};
use soulshale_abi::{self as abi, Key, Location, Str, Uuid, Vec3, value_tag};
use soulshale_nbt::{Budget, Compound, List, Tag};

use super::keep::KeptText;
use super::overlay::{Aspect, Overlay, Seen, with_overlay};
use super::places::Slot;
use crate::api::{EntitiesRead, Error, Result, Subject, WorldRead, keys, persistent};

/// A queued write to an entity.
#[derive(Debug)]
pub enum EntityEdit {
    /// `set_name`: the name as JSON text, `None` to remove it.
    Name(Option<String>),
    /// `merge_nbt` and `merge_nbt_bytes`.
    Merge(Compound),
    /// `load_nbt_bytes`: the whole data.
    Load(Compound),
    /// `set_attribute_base` of an attribute.
    Base(Key, f64),
    /// `add_modifier` and `add_transient_modifier`: the modifier's full id, amount and operation.
    AddModifier(Key, String, f64, u32),
    /// `remove_modifier` by its full id.
    RemoveModifier(Key, String),
    /// `add_effect`.
    AddEffect(EffectSpec),
    /// `remove_effect` ([`abi::key::NONE`]: all).
    RemoveEffect(Key),
}

/// The stamp of the stack the item entity `entity` holds; `None` for another entity.
pub(super) fn lying_stack(read: &dyn WorldRead, entity: Uuid) -> Option<u64> {
    let kind = EntitiesRead::kind(read, entity).ok()?;
    if keys::name(kind) != Some("minecraft:item") {
        return None;
    }
    let data = read_nbt(&EntitiesRead::nbt_bytes(read, entity).ok()?).ok()?;
    let item = data.get("Item").cloned();
    let item = Compound::new().with("Item", item.unwrap_or_else(|| Compound::new().into()));
    let mut stack = Vec::new();
    soulshale_nbt::write::write_named("", &item, &mut stack).ok()?;
    Some(crate::stamp::keyed(stack))
}

/// The queued edits of each entity in their order, with the order numbers of their writes.
#[derive(Default)]
pub(super) struct Edits(FxHashMap<u128, Vec<(EntityEdit, u64)>>);

impl Edits {
    pub(super) fn push(&mut self, entity: u128, edit: EntityEdit, seq: u64) {
        self.0.entry(entity).or_default().push((edit, seq));
    }

    pub(super) fn retain(&mut self, waits: impl Fn(u64) -> bool) {
        self.0.retain(|_, edits| {
            edits.retain(|(_, seq)| waits(*seq));
            !edits.is_empty()
        });
    }

    /// Takes the edits of the write of order number `seq`.
    pub(super) fn of(&mut self, seq: u64) -> Vec<(Aspect, Seen)> {
        let mut taken = Vec::new();
        self.0.retain(|entity, edits| {
            let own = edits.extract_if(.., |(_, s)| *s == seq);
            taken.extend(own.map(|(edit, _)| (Aspect::Edits(*entity), Seen::Edit(edit))));
            !edits.is_empty()
        });
        taken
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    fn get(&self, entity: u128) -> &[(EntityEdit, u64)] {
        self.0.get(&entity).map_or(&[], Vec::as_slice)
    }
}

/// What a queued edit changes, for the overlay.
pub fn seen_of_edit(entity: Uuid, edit: EntityEdit) -> Vec<(Aspect, Seen)> {
    vec![(Aspect::Edits(entity.to_u128()), Seen::Edit(edit))]
}

/// What `set_name` changes.
pub fn seen_of_name(entity: Uuid, name: &crate::Text<'_>) -> Vec<(Aspect, Seen)> {
    let json = match KeptText::of(name) {
        KeptText::Plain(text) if text.is_empty() => None,
        KeptText::Json(text) if text.is_empty() => None,
        KeptText::Plain(text) => Some(serde_json::Value::String(text).to_string()),
        KeptText::Json(text) => Some(text),
    };
    seen_of_edit(entity, EntityEdit::Name(json))
}

/// What `merge_nbt` changes.
pub fn seen_of_merge(entity: Uuid, snbt: &str) -> Result<Vec<(Aspect, Seen)>> {
    let nbt = soulshale_nbt::snbt::parse_compound(snbt)
        .map_err(|e| Error::invalid(format!("SNBT: {e}")))?;
    Ok(seen_of_edit(entity, EntityEdit::Merge(nbt)))
}

/// What `merge_nbt_bytes` (or, with `whole`, `load_nbt_bytes`) changes.
pub fn seen_of_bytes(entity: Uuid, nbt: &[u8], whole: bool) -> Result<Vec<(Aspect, Seen)>> {
    let nbt = read_nbt(nbt)?;
    let edit = if whole {
        EntityEdit::Load(nbt)
    } else {
        EntityEdit::Merge(nbt)
    };
    Ok(seen_of_edit(entity, edit))
}

/// What `add_modifier` and `add_transient_modifier` change.
pub fn seen_of_modifier(
    entity: Uuid,
    attribute: Key,
    modifier: &AttributeModifier,
    args: &super::keep::CallArgs,
) -> Result<Vec<(Aspect, Seen)>> {
    let id = persistent::key(&args.str(modifier.id)?)?;
    let edit = EntityEdit::AddModifier(attribute, id, modifier.amount, modifier.operation);
    Ok(seen_of_edit(entity, edit))
}

/// What `remove_modifier` changes.
pub fn seen_of_removed_modifier(
    entity: Uuid,
    attribute: Key,
    id: &str,
) -> Result<Vec<(Aspect, Seen)>> {
    let edit = EntityEdit::RemoveModifier(attribute, persistent::key(id)?);
    Ok(seen_of_edit(entity, edit))
}

pub(super) fn read_nbt(nbt: &[u8]) -> Result<Compound> {
    let mut input = nbt;
    let mut budget = Budget::input(nbt.len());
    soulshale_nbt::read::read_named(&mut input, &mut budget)
        .map_err(|e| Error::invalid(format!("NBT: {e}")))
}

/// `entities.name`: a queued name first.
pub(crate) fn entity_name(view: &dyn WorldRead, entity: Uuid) -> Option<Result<String>> {
    with_overlay(view, Subject::Entity(entity), |behind| {
        behind.overlay(|overlay| {
            let edits = overlay.edits.get(entity.to_u128()).iter().rev();
            let name = edits.filter_map(|(edit, _)| match edit {
                EntityEdit::Name(name) => Some(name.clone()),
                EntityEdit::Load(nbt) => nbt.get("CustomName").is_none().then_some(None),
                _ => None,
            });
            let name = { name }.next()?;
            Some(name.ok_or_else(|| Error::has_none("the entity has no custom name")))
        })
    })
}

/// `entities.nbt_bytes`: the world's data with the queued writes made on it.
pub(crate) fn entity_nbt_bytes(view: &dyn WorldRead, entity: Uuid) -> Option<Result<Vec<u8>>> {
    entity_data(view, entity).map(|data| {
        let mut out = Vec::new();
        soulshale_nbt::write::write_named("", &data?, &mut out)
            .map_err(|e| Error::new(abi::status::ERROR, format!("NBT: {e}")))?;
        Ok(out)
    })
}

/// `entities.nbt`: the world's data with the queued writes made on it.
pub(crate) fn entity_nbt(view: &dyn WorldRead, entity: Uuid) -> Option<Result<String>> {
    entity_data(view, entity).map(|data| Ok(soulshale_nbt::snbt::to_string(&Tag::Compound(data?))))
}

/// The world's data of `entity` with the queued writes made on it in their order; `None` when
/// none waits that its data shows. A plugin that writes back what it read (`load_nbt_bytes`)
/// keeps what it wrote before.
fn entity_data(view: &dyn WorldRead, entity: Uuid) -> Option<Result<Compound>> {
    let uuid = entity.to_u128();
    with_overlay(view, Subject::Entity(entity), |behind| {
        if !behind.overlay(|overlay| changes_data(overlay, uuid)) {
            return None;
        }
        let read = EntitiesRead::nbt_bytes(view, entity).and_then(|nbt| read_nbt(&nbt));
        Some(read.map(|mut data| {
            behind.overlay(|overlay| {
                let edits = overlay.edits.get(uuid).iter();
                let edits = edits.map(|(edit, seq)| (*seq, Change::Edit(edit)));
                let values = overlay.of_entity(uuid);
                let values = values.map(|(aspect, seen, seq)| (seq, Change::Value(aspect, seen)));
                let mut changes: Vec<_> = edits.chain(values).collect();
                changes.sort_by_key(|(seq, _)| *seq);
                for (_, change) in changes {
                    match change {
                        Change::Edit(edit) => edit.make(&mut data),
                        Change::Value(aspect, seen) => set_value(&mut data, aspect, seen),
                    }
                }
            });
            data
        }))
    })
}

enum Change<'a> {
    Edit(&'a EntityEdit),
    Value(&'a Aspect, &'a Seen),
}

fn changes_data(overlay: &Overlay, entity: u128) -> bool {
    !overlay.edits.get(entity).is_empty() || overlay.of_entity(entity).next().is_some()
}

/// Puts a stack a queued write sets where the entity saves its equipment.
fn set_equipment(data: &mut Compound, slot: &Slot, stack: &super::keep::KeptStack) {
    // A player saves what it holds in its inventory.
    let Some(key) = slot
        .equipment()
        .filter(|key| *key != "mainhand" || data.get("SelectedItemSlot").is_none())
    else {
        return;
    };
    let Ok(stack) = stack.saved() else {
        return;
    };
    if !matches!(data.get("equipment"), Some(Tag::Compound(_))) {
        data.insert("equipment", Compound::new());
    }
    let Some(Tag::Compound(saved)) = data.get_mut("equipment") else {
        return;
    };
    match stack {
        Some(stack) => saved.insert(key, stack),
        None => {
            saved.remove(key);
        }
    }
    if saved.is_empty() {
        data.remove("equipment");
    }
}

/// Puts the value a queued property, velocity, place or equipment write sets where the entity
/// saves it.
fn set_value(data: &mut Compound, aspect: &Aspect, seen: &Seen) {
    match (aspect, seen) {
        (Aspect::Prop(_, p), Seen::Value(kept)) => {
            set_property(data, *p, &super::keep::Keep::lend(kept));
        }
        (Aspect::Slot(slot), Seen::Stack(stack)) => set_equipment(data, slot, stack),
        (Aspect::Velocity(_), Seen::Vec3(v)) => data.insert("Motion", doubles(*v)),
        (Aspect::Location(_), Seen::Location(l)) => {
            data.insert("Pos", doubles(l.pos));
            data.insert(
                "Rotation",
                List(vec![Tag::Float(l.yaw), Tag::Float(l.pitch)]),
            );
        }
        _ => {}
    }
}

fn doubles(v: Vec3) -> List {
    List([v.x, v.y, v.z].map(Tag::Double).into())
}

#[allow(
    clippy::cast_precision_loss,
    reason = "integer properties are far inside f64's exact integers"
)]
fn number(value: &abi::Value) -> Option<f64> {
    match value.tag {
        value_tag::BOOL | value_tag::INT => Some(value.i as f64),
        value_tag::FLOAT => Some(value.f),
        _ => None,
    }
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "the property's own range, which its write checks, is the saved type's"
)]
fn set_property(data: &mut Compound, p: u32, value: &abi::Value) {
    let Some(number) = number(value) else {
        return;
    };
    let rotation = |data: &mut Compound, i: usize| {
        if let Some(Tag::List(rotation)) = data.get_mut("Rotation")
            && let Some(angle) = rotation.0.get_mut(i)
        {
            *angle = Tag::Float(number as f32);
        }
    };
    let flag = |data: &mut Compound, name: &str| data.insert(name, number != 0.0);
    match p {
        prop::HEALTH => data.insert("Health", number as f32),
        prop::ABSORPTION => data.insert("AbsorptionAmount", number as f32),
        prop::FIRE_TICKS => data.insert("Fire", number.clamp(-32768.0, 32767.0) as i16),
        prop::AIR => data.insert("Air", number as i16),
        prop::FALL_DISTANCE => data.insert("fall_distance", number),
        prop::FREEZE_TICKS => data.insert("TicksFrozen", number as i32),
        prop::PORTAL_COOLDOWN => data.insert("PortalCooldown", number as i32),
        prop::AGE => data.insert("Age", number as i32),
        prop::NO_AI => flag(data, "NoAI"),
        prop::SILENT => flag(data, "Silent"),
        prop::NO_GRAVITY => flag(data, "NoGravity"),
        prop::GLOWING => flag(data, "Glowing"),
        prop::INVULNERABLE => flag(data, "Invulnerable"),
        prop::PERSISTENT => flag(data, "PersistenceRequired"),
        prop::CUSTOM_NAME_VISIBLE => flag(data, "CustomNameVisible"),
        prop::YAW => rotation(data, 0),
        prop::PITCH => rotation(data, 1),
        _ => {}
    }
}

impl EntityEdit {
    /// Whether it may change the entity's effects.
    fn changes_effects(&self) -> bool {
        match self {
            EntityEdit::AddEffect(_) | EntityEdit::RemoveEffect(_) | EntityEdit::Load(_) => true,
            EntityEdit::Merge(nbt) => nbt.get("active_effects").is_some(),
            _ => false,
        }
    }

    /// Whether it replaces the stack of an item entity.
    pub(super) fn sets_item(&self) -> bool {
        match self {
            EntityEdit::Load(_) => true,
            EntityEdit::Merge(nbt) => nbt.get("Item").is_some(),
            _ => false,
        }
    }

    /// Makes the edit on the entity's data.
    fn make(&self, data: &mut Compound) {
        match self {
            EntityEdit::Name(None) => {
                data.remove("CustomName");
            }
            EntityEdit::Name(Some(json)) => {
                if let Ok(json) = serde_json::from_str(json) {
                    data.insert("CustomName", soulshale_nbt::json::to_nbt(&json));
                }
            }
            EntityEdit::Merge(nbt) => {
                data.merge(nbt);
                // A merge takes a key away by writing an empty text over it.
                for (key, value) in nbt.iter() {
                    if value.as_str() == Some("") {
                        data.remove(key);
                    }
                }
            }
            EntityEdit::Load(nbt) => *data = nbt.clone(),
            EntityEdit::Base(attribute, base) => {
                saved_attribute(data, *attribute, |a| a.insert("base", *base));
            }
            EntityEdit::AddModifier(attribute, id, amount, operation) => {
                let operation = match *operation {
                    attribute_op::ADD_VALUE => "add_value",
                    attribute_op::ADD_MULTIPLIED_BASE => "add_multiplied_base",
                    _ => "add_multiplied_total",
                };
                let modifier = Compound::new()
                    .with("id", id.as_str())
                    .with("amount", *amount)
                    .with("operation", operation);
                saved_attribute(data, *attribute, |a| {
                    push(a, "modifiers", Tag::Compound(modifier));
                });
            }
            EntityEdit::RemoveModifier(attribute, id) => saved_attribute(data, *attribute, |a| {
                without(a, "modifiers", |m| {
                    m.get("id").and_then(Tag::as_str) == Some(id)
                });
            }),
            EntityEdit::AddEffect(effect) => add_effect(data, effect),
            EntityEdit::RemoveEffect(abi::key::NONE) => {
                data.remove("active_effects");
            }
            EntityEdit::RemoveEffect(effect) => {
                without(data, "active_effects", |e| is(e, *effect));
            }
        }
    }
}

fn push(data: &mut Compound, list: &str, value: Tag) {
    match data.get_mut(list) {
        Some(Tag::List(l)) => l.0.push(value),
        _ => data.insert(list, List(vec![value])),
    }
}

fn without(data: &mut Compound, list: &str, gone: impl Fn(&Compound) -> bool) {
    if let Some(Tag::List(l)) = data.get_mut(list) {
        l.0.retain(|t| !t.as_compound().is_some_and(&gone));
    }
}

/// Whether the saved attribute or effect `entry` is the one of `key`.
fn is(entry: &Compound, key: Key) -> bool {
    let id = entry.get("id").and_then(Tag::as_str);
    id.is_some() && id == keys::name(key)
}

/// Changes what `data` saves of `attribute`, with a new entry where it has none.
fn saved_attribute(data: &mut Compound, attribute: Key, change: impl FnOnce(&mut Compound)) {
    if !matches!(data.get("attributes"), Some(Tag::List(_))) {
        data.insert("attributes", List::new());
    }
    let (Some(Tag::List(list)), Some(name)) = (data.get_mut("attributes"), keys::name(attribute))
    else {
        return;
    };
    let mut saved = list.0.iter_mut().filter_map(|t| match t {
        Tag::Compound(c) if is(c, attribute) => Some(c),
        _ => None,
    });
    if let Some(saved) = saved.next() {
        change(saved);
        return;
    }
    let mut new = Compound::new().with("id", name);
    change(&mut new);
    // Without its base the entry would set the attribute to 0.
    if new.get("base").is_some() {
        list.0.push(Tag::Compound(new));
    }
}

/// An effect as an entity saves it; `None` for an unknown key.
fn saved_effect(effect: &EffectSpec) -> Option<Compound> {
    let flag = |bit: u32| effect.flags & bit != 0;
    let entry = Compound::new()
        .with("id", keys::name(effect.effect)?)
        .with("amplifier", effect.amplifier.clamp(0, 255) as i8)
        .with("duration", effect.duration_ticks)
        .with("ambient", flag(effect_flag::AMBIENT))
        .with("show_particles", !flag(effect_flag::HIDE_PARTICLES))
        .with("show_icon", !flag(effect_flag::HIDE_ICON));
    Some(entry)
}

/// `LivingEntity.addEffect` on the saved effects: a stronger or longer one takes the place of
/// the one there (`MobEffectInstance.update`).
fn add_effect(data: &mut Compound, new: &EffectSpec) {
    let Some(entry) = saved_effect(new) else {
        return;
    };
    let Some(Tag::List(list)) = data.get_mut("active_effects") else {
        data.insert("active_effects", List(vec![Tag::Compound(entry)]));
        return;
    };
    let old = list.0.iter_mut().find_map(|t| match t {
        Tag::Compound(c) if is(c, new.effect) => Some(c),
        _ => None,
    });
    let Some(old) = old else {
        list.0.push(Tag::Compound(entry));
        return;
    };
    let number = |key: &str| old.get(key).and_then(Tag::as_i64).unwrap_or(0);
    let (amplifier, duration) = (number("amplifier") & 0xff, number("duration"));
    let added = i64::from(new.amplifier.clamp(0, 255));
    let longer = |a: i64, b: i64| b != -1 && (a == -1 || a > b);
    if added > amplifier || (added == amplifier && longer(i64::from(new.duration_ticks), duration))
    {
        *old = entry;
    }
}

/// `entities.modifiers` with the queued writes: the attribute's modifiers, each id once.
type Modifiers = Vec<(String, f64, u32)>;

/// The base and modifiers of an attribute with the queued writes; `None` when none changes it.
fn attribute(
    view: &dyn WorldRead,
    entity: Uuid,
    attribute: Key,
) -> Option<Result<(f64, Modifiers)>> {
    let uuid = entity.to_u128();
    let ours = |edit: &EntityEdit| matches!(edit, EntityEdit::Base(a, _) | EntityEdit::AddModifier(a, ..) | EntityEdit::RemoveModifier(a, _) if *a == attribute);
    with_overlay(view, Subject::Entity(entity), |behind| {
        if !behind.overlay(|o| o.edits.get(uuid).iter().any(|(edit, _)| ours(edit))) {
            return None;
        }
        let read = || -> Result<(f64, Modifiers)> {
            let mut base = EntitiesRead::attribute(view, entity, attribute)?.base;
            let mut modifiers = Modifiers::new();
            EntitiesRead::modifiers(view, entity, attribute, &mut |m| {
                // SAFETY: the world lends the modifier's id for the call.
                if let Ok(id) = unsafe { crate::api::record_str(m.id) } {
                    modifiers.push((id.to_owned(), m.amount, m.operation));
                }
            })?;
            behind.overlay(|overlay| {
                let edits = overlay.edits.get(uuid).iter().map(|(edit, _)| edit);
                for edit in edits.filter(|edit| ours(edit)) {
                    match edit {
                        EntityEdit::Base(_, new) => base = *new,
                        EntityEdit::AddModifier(_, id, amount, operation) => {
                            modifiers.retain(|(old, ..)| old != id);
                            modifiers.push((id.clone(), *amount, *operation));
                        }
                        EntityEdit::RemoveModifier(_, id) => {
                            modifiers.retain(|(old, ..)| old != id);
                        }
                        _ => {}
                    }
                }
            });
            Ok((base, modifiers))
        };
        Some(read())
    })
}

/// `entities.attribute` with the queued writes: its value as `AttributeInstance.calculateValue`.
pub(crate) fn entity_attribute(
    view: &dyn WorldRead,
    entity: Uuid,
    key: Key,
) -> Option<Result<AttributeValue>> {
    let read = attribute(view, entity, key)?;
    Some(read.map(|(base, modifiers)| {
        let of = |operation| {
            let of = modifiers.iter().filter(move |(.., op)| *op == operation);
            of.map(|(_, amount, _)| *amount)
        };
        let sum = base + of(attribute_op::ADD_VALUE).sum::<f64>();
        let value = sum
            + of(attribute_op::ADD_MULTIPLIED_BASE)
                .map(|m| sum * m)
                .sum::<f64>();
        let value = of(attribute_op::ADD_MULTIPLIED_TOTAL).fold(value, |v, m| v * (1.0 + m));
        AttributeValue {
            base,
            value: view.attribute_value(key, value),
        }
    }))
}

/// `entities.modifiers` with the queued writes.
pub(crate) fn entity_modifiers(
    view: &dyn WorldRead,
    entity: Uuid,
    key: Key,
    out: &mut dyn FnMut(&AttributeModifier),
) -> Option<Result<()>> {
    let read = attribute(view, entity, key)?;
    Some(read.map(|(_, modifiers)| {
        for (id, amount, operation) in &modifiers {
            out(&AttributeModifier {
                id: Str::new(id),
                amount: *amount,
                operation: *operation,
            });
        }
    }))
}

/// `entities.effects` with the queued writes, as the entity's data shows them ([`entity_nbt`]);
/// `None` when none changes its effects.
pub(crate) fn entity_effects(
    view: &dyn WorldRead,
    entity: Uuid,
    out: &mut dyn FnMut(&ActiveEffect),
) -> Option<Result<()>> {
    let uuid = entity.to_u128();
    let read = with_overlay(view, Subject::Entity(entity), |behind| {
        let waits = |edits: &[(EntityEdit, u64)]| edits.iter().any(|(e, _)| e.changes_effects());
        if !behind.overlay(|overlay| waits(overlay.edits.get(uuid))) {
            return None;
        }
        let mut active = Vec::new();
        let read = EntitiesRead::effects(view, entity, &mut |e| active.push(*e));
        Some(read.map(|()| {
            let mut data = Compound::new().with("active_effects", saved_effects(&active));
            behind.overlay(|overlay| {
                let edits = overlay.edits.get(uuid).iter().map(|(edit, _)| edit);
                edits
                    .filter(|edit| edit.changes_effects())
                    .for_each(|edit| edit.make(&mut data));
            });
            data
        }))
    })?;
    Some(read.and_then(|data| active_effects(&data, out)))
}

/// Effects as an entity saves them, each with the ones hidden behind it.
fn saved_effects(active: &[ActiveEffect]) -> List {
    let mut saved = Vec::new();
    let mut hidden: Option<Compound> = None;
    for e in active.iter().rev() {
        let spec = EffectSpec {
            size: soulshale_abi::size_of::<EffectSpec>(),
            effect: e.effect,
            duration_ticks: e.duration_ticks,
            amplifier: e.amplifier,
            flags: e.flags,
        };
        let Some(mut entry) = saved_effect(&spec) else {
            continue;
        };
        if let Some(hidden) = hidden.take() {
            entry.insert("hidden_effect", hidden);
        }
        if e.hidden == 0 {
            saved.push(Tag::Compound(entry));
        } else {
            hidden = Some(entry);
        }
    }
    saved.reverse();
    List(saved)
}

/// Calls `out` for each effect `data` saves, the hidden ones after the one that hides them.
fn active_effects(data: &Compound, out: &mut dyn FnMut(&ActiveEffect)) -> Result<()> {
    let Some(Tag::List(list)) = data.get("active_effects") else {
        return Ok(());
    };
    for shown in list.0.iter().filter_map(Tag::as_compound) {
        let Some(id) = shown.get("id").and_then(Tag::as_str) else {
            continue;
        };
        let effect = keys::intern(id)?;
        let chain = std::iter::successors(Some(shown), |e| {
            e.get("hidden_effect").and_then(Tag::as_compound)
        });
        for (hidden, e) in (0..).zip(chain) {
            let number = |key: &str| e.get(key).and_then(Tag::as_i64);
            let bit = |key: &str, unset: bool, on: bool, flag: u32| {
                let is = number(key).map_or(unset, |v| v != 0);
                if is == on { flag } else { 0 }
            };
            out(&ActiveEffect {
                size: soulshale_abi::size_of::<ActiveEffect>(),
                effect,
                duration_ticks: number("duration")
                    .and_then(|d| i32::try_from(d).ok())
                    .unwrap_or(0),
                amplifier: number("amplifier").map_or(0, |a| i32::from(a.to_le_bytes()[0])),
                flags: bit("ambient", false, true, effect_flag::AMBIENT)
                    | bit("show_particles", true, false, effect_flag::HIDE_PARTICLES)
                    | bit("show_icon", true, false, effect_flag::HIDE_ICON),
                hidden,
            });
        }
    }
    Ok(())
}

/// Refuses a queued write the world would refuse for what the entity has: a modifier whose id
/// its attribute has.
pub(super) fn check(world: &dyn crate::api::World, seen: &[(Aspect, Seen)]) -> Result<()> {
    for (aspect, seen) in seen {
        let (Aspect::Edits(entity), Seen::Edit(EntityEdit::AddModifier(key, id, ..))) =
            (aspect, seen)
        else {
            continue;
        };
        let (entity, mut there) = (Uuid::from_u128(*entity), false);
        let out = &mut |m: &AttributeModifier| {
            // SAFETY: the world lends the modifier's id for the call.
            there |= unsafe { crate::api::record_str(m.id) }.is_ok_and(|old| old == id);
        };
        // What the world cannot read here it checks as the write applies.
        let _ = entity_modifiers(world, entity, *key, out)
            .unwrap_or_else(|| EntitiesRead::modifiers(world, entity, *key, out));
        if there {
            return Err(Error::invalid("the attribute has a modifier with this id"));
        }
    }
    Ok(())
}

/// `getMaxHealth` with the queued writes to its attribute.
pub(super) fn max_health(view: &dyn WorldRead, entity: Uuid) -> Option<Result<abi::Value>> {
    let key = keys::intern("minecraft:max_health").ok()?;
    let read = entity_attribute(view, entity, key)?;
    Some(read.map(|a| abi::Value {
        tag: value_tag::FLOAT,
        i: 0,
        f: a.value,
        v: Vec3 {
            x: 0.0,
            y: 0.0,
            z: 0.0,
        },
        uuid: Uuid::NIL,
        key: abi::key::NONE,
        text: Str::new(""),
    }))
}

/// `location` turned as the queued rotation writes made after the write `since` that gave it.
#[allow(
    clippy::cast_possible_truncation,
    reason = "an angle in degrees, a float in the game"
)]
pub(super) fn turned(
    overlay: &Overlay,
    entity: u128,
    mut location: Location,
    since: Option<u64>,
) -> Location {
    let angle = |p: u32| match overlay.newer(&Aspect::Prop(entity, p), since) {
        Some(Seen::Value(kept)) => number(&super::keep::Keep::lend(kept)).map(|v| v as f32),
        _ => None,
    };
    location.yaw = angle(prop::YAW).unwrap_or(location.yaw);
    location.pitch = angle(prop::PITCH).unwrap_or(location.pitch);
    location
}
