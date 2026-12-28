//! `soulshale.entities` for plugins: where entities are, spawning and removing them,
//! typed properties, names, passengers, attributes, effects and persistent data. The world
//! a call runs on owns the entity (the host checked it); the logic lives in
//! [`super::world_api`] and [`super::entity_api`].

use soulshale_data::names;
use std::sync::OnceLock;

use soulshale_abi::entities::{
    ActionSpec, ActiveEffect, AttributeModifier, AttributeValue, DamageSpec, EffectSpec,
    EntityInfo, SpawnSpec, SpawnedEntity, entity_limits, prop,
};
use soulshale_abi::{
    Aabb, BlockPos, DataValue, Key, Location, Str, Uuid, Value, Vec3, WorldHandle, data_limits,
    key, value_tag,
};
use soulshale_data::entity::ENTITY_TYPES;
use soulshale_nbt::{Compound, List, Tag};
use soulshale_plugin_host::api::write_behind;
use soulshale_plugin_host::api::{
    EntitiesRead, EntitiesWrite, Error, Owned, Result, keys, persistent,
};
use soulshale_plugin_host::{Location as HostLocation, Text};

use super::attribute_writes::{self, AttributeWrite, ModifierChange};
use super::{
    LevelView, PluginWorld, ReadWorld, entity_actions, entity_effects, entity_lists,
    entity_objects, entity_ops, entity_props, player_props,
};
use soulshale_game::entities::Entities;

use super::prop_tags::tagged;

/// The largest radius of `near` in blocks.
const MAX_RADIUS: f64 = 1024.0;

/// A string of a plugin.
///
/// # Safety
/// `s` points to `len` readable bytes or `len` is 0.
pub(super) unsafe fn str_of<'a>(s: Str) -> Result<&'a str> {
    // SAFETY: guaranteed by the caller.
    unsafe { s.to_str() }.ok_or_else(|| Error::invalid("a string is not UTF-8"))
}

/// A `status` code as an error.
fn err(code: i32) -> Error {
    Error::code(code)
}

/// Whether a position is finite and inside the world's coordinate limits.
pub(super) fn valid_pos(p: [f64; 3]) -> bool {
    super::bounds::valid_position(p)
}

pub(super) fn vec3(v: Vec3) -> [f64; 3] {
    [v.x, v.y, v.z]
}

fn to_vec3([x, y, z]: [f64; 3]) -> Vec3 {
    Vec3 { x, y, z }
}

/// The key of an entity type by its registry index.
pub fn type_key(kind: u32) -> Key {
    static KEYS: OnceLock<Box<[Key]>> = OnceLock::new();
    let all = KEYS.get_or_init(|| {
        ENTITY_TYPES
            .iter()
            .map(|t| keys::intern(t.name).unwrap_or(key::NONE))
            .collect()
    });
    usize::try_from(kind)
        .ok()
        .and_then(|k| all.get(k).copied())
        .unwrap_or(key::NONE)
}

/// The name of an optional key ([`key::NONE`]: none).
fn opt_name(kind: Key) -> Result<Option<&'static str>> {
    if kind == key::NONE {
        return Ok(None);
    }
    keys::require(kind).map(Some)
}

/// Parses SNBT of a plugin as a compound (empty text: an empty compound).
pub(super) fn parse_snbt(text: &str) -> Result<Compound> {
    super::items::snbt_compound(text)
}

/// Whether a property is one of the player-only ones `player_props` handles.
fn player_prop(p: u32) -> bool {
    (prop::PLAYER_FOOD..=prop::PLAYER_WEATHER).contains(&p)
}

/// A tagged value as the number properties take, also Infinity or NaN.
#[allow(
    clippy::cast_precision_loss,
    reason = "property values are far inside f64's exact integers"
)]
fn any_number(value: &Value) -> Result<f64> {
    Ok(match value.tag {
        value_tag::BOOL | value_tag::INT => value.i as f64,
        value_tag::FLOAT => value.f,
        _ => return Err(Error::invalid("a property takes a bool or a number")),
    })
}

/// [`any_number`], finite.
fn number(value: &Value) -> Result<f64> {
    let v = any_number(value)?;
    if v.is_finite() {
        Ok(v)
    } else {
        Err(Error::invalid("the value is not finite"))
    }
}

/// The persistent data of entities of a world.
pub(super) trait PersistentData {
    /// The data of an entity; `None` when it has none.
    fn persistent(&self, entity: u128) -> Result<Option<&Compound>>;
    /// The data of an entity to change.
    fn persistent_mut(&mut self, entity: u128) -> Result<&mut Compound>;
}

fn persistent_mut(entities: &mut Entities, entity: u128) -> Result<&mut Compound> {
    let id = entities
        .store
        .by_uuid(entity)
        .ok_or_else(|| Error::not_found("no such entity"))?;
    entities
        .persistent_data_mut(id)
        .ok_or_else(|| Error::not_found("the entity keeps no persistent data"))
}

impl PersistentData for PluginWorld<'_> {
    fn persistent(&self, entity: u128) -> Result<Option<&Compound>> {
        let entities = self.0.entities();
        let id = entities
            .store
            .by_uuid(entity)
            .ok_or_else(|| Error::not_found("no such entity"))?;
        Ok(entities.persistent_data(id))
    }

    fn persistent_mut(&mut self, entity: u128) -> Result<&mut Compound> {
        persistent_mut(self.0.entities_mut(), entity)
    }
}

impl PersistentData for LevelView<'_> {
    fn persistent(&self, entity: u128) -> Result<Option<&Compound>> {
        if let Some((uuid, data)) = &self.entity_data
            && *uuid == entity
        {
            return Ok(Some(&**data).filter(|d| !d.is_empty()));
        }
        let entities = ReadWorld::entities(self).map_err(err)?;
        let id = entities
            .store
            .by_uuid(entity)
            .ok_or_else(|| Error::not_found("no such entity"))?;
        Ok(entities.persistent_data(id))
    }

    fn persistent_mut(&mut self, entity: u128) -> Result<&mut Compound> {
        if self.entity_data.is_none() {
            return persistent_mut(self.event_entities()?, entity);
        }
        match &mut self.entity_data {
            Some((uuid, data)) if *uuid == entity => Ok(&mut **data),
            _ => Err(Error::wrong_owner()),
        }
    }
}

/// The players an entity is shown to, where the world knows them.
pub(super) trait Viewers {
    /// The tracker's `seenBy` of the entity's last update.
    fn viewers_of(&self, entity: u128) -> Result<Vec<u128>>;
}

impl Viewers for PluginWorld<'_> {
    fn viewers_of(&self, entity: u128) -> Result<Vec<u128>> {
        entity_props::viewers(self, entity).map_err(err)
    }
}

impl Viewers for LevelView<'_> {
    fn viewers_of(&self, entity: u128) -> Result<Vec<u128>> {
        let entities = ReadWorld::entities(self).map_err(err)?;
        entity_props::tracked_by(entities, entity).map_err(err)
    }
}

fn location(w: &(impl ReadWorld + Owned), entity: Uuid) -> Result<Location> {
    let l = entity_ops::entity_location(w, entity.to_u128()).map_err(err)?;
    Ok(Location {
        world: w.handle(),
        pos: to_vec3(l.pos),
        yaw: l.yaw,
        pitch: l.pitch,
    })
}

fn near(
    w: &impl ReadWorld,
    center: Vec3,
    radius: f64,
    kind: Key,
    out: &mut dyn FnMut(&Uuid),
) -> Result<()> {
    let center = vec3(center);
    if !valid_pos(center) || !radius.is_finite() || !(0.0..=MAX_RADIUS).contains(&radius) {
        return Err(Error::invalid("the center or radius is out of range"));
    }
    for uuid in entity_ops::entities_near(w.entities()?, center, radius, opt_name(kind)?) {
        out(&Uuid::from_u128(uuid));
    }
    Ok(())
}

/// The corners of a box a plugin asks about.
pub(super) fn checked_box(area: Aabb) -> Result<([f64; 3], [f64; 3])> {
    let (min, max) = (vec3(area.min), vec3(area.max));
    let side = f64::from(entity_limits::MAX_BOX_SIDE);
    let sides_ok = (0..3).all(|i| max[i] >= min[i] && max[i] - min[i] <= side);
    if !valid_pos(min) || !valid_pos(max) || !sides_ok {
        return Err(Error::invalid("the box is out of range"));
    }
    Ok((min, max))
}

fn in_box(
    w: &impl ReadWorld,
    area: Aabb,
    kind: Key,
    out: &mut dyn FnMut(&EntityInfo),
) -> Result<()> {
    let (min, max) = checked_box(area)?;
    entity_ops::entities_in_box(w.entities()?, min, max, opt_name(kind)?, &mut |e| {
        out(&info(&e));
    });
    Ok(())
}

fn by_network_id(w: &impl ReadWorld, id: i32) -> Result<Uuid> {
    let entities = w.entities()?;
    entities
        .any_by_network_id(id)
        .and_then(|e| entities.store.get(e))
        .map(|e| Uuid::from_u128(e.uuid()))
        .ok_or_else(|| Error::not_found("no entity has this network id"))
}

fn info(e: &entity_ops::EntityInfo) -> EntityInfo {
    EntityInfo {
        uuid: Uuid::from_u128(e.uuid),
        pos: to_vec3(e.pos),
        yaw: e.yaw,
        pitch: e.pitch,
        kind: type_key(e.kind),
    }
}

/// A query into `out`: the first entities it finds and how many it found.
fn found_into(
    out: &mut [EntityInfo],
    query: impl FnOnce(&mut dyn FnMut(&EntityInfo)) -> Result<()>,
) -> Result<u32> {
    let mut n = 0usize;
    query(&mut |e| {
        if let Some(slot) = out.get_mut(n) {
            *slot = *e;
        }
        n += 1;
    })?;
    u32::try_from(n).map_err(|_| Error::invalid("too many entities"))
}

fn all_into(w: &impl ReadWorld, kind: Key, out: &mut [EntityInfo]) -> Result<u32> {
    let entities = w.entities()?;
    let kind = opt_name(kind)?;
    found_into(out, |f| {
        entity_ops::all_entities(entities, kind, &mut |e| f(&info(&e)));
        Ok(())
    })
}

/// `get` of several properties; one the entity does not have reads as [`value_tag::NONE`].
fn get_many(w: &impl ReadWorld, entity: Uuid, props: &[u32], out: &mut [Value]) -> Result<()> {
    if props.len() != out.len() {
        return Err(Error::invalid("out must hold one value per property"));
    }
    let here = entity_ops::entity_type(w, entity.to_u128()).map_err(err);
    if props.is_empty() {
        return here.map(drop);
    }
    for (&p, slot) in props.iter().zip(out.iter_mut()) {
        *slot = match get(w, entity, p) {
            // What the lent data of another world's player does not have is there.
            Err(_) if here.is_err() => return here.map(drop),
            value => value.unwrap_or(Value {
                tag: value_tag::NONE,
                ..tagged(p, 0.0)
            }),
        };
    }
    Ok(())
}

fn get(w: &impl ReadWorld, entity: Uuid, p: u32) -> Result<Value> {
    if let Some(r) = entity_objects::get(w, entity.to_u128(), p) {
        return r.map_err(err);
    }
    if let Some(r) = super::entity_gaps::get(w, entity.to_u128(), p) {
        return r.map_err(err);
    }
    if let Some(r) = super::body_props::get(w, entity.to_u128(), p) {
        return r.map_err(err);
    }
    if let Some(r) = super::combat_props::get(w, entity.to_u128(), p) {
        return r.map_err(err);
    }
    if let Some(r) = super::mob_state_props::get(w, entity.to_u128(), p) {
        return r.map_err(err);
    }
    if let Some(r) = super::object_state_props::get(w, entity.to_u128(), p) {
        return r.map_err(err);
    }
    if let Some(r) = super::mob_more_props::get(w, entity.to_u128(), p) {
        return r.map_err(err);
    }
    if let Some(r) = super::vehicle_props::get(w, entity.to_u128(), p) {
        return r.map_err(err);
    }
    let v = if player_prop(p) {
        player_props::player_get(w, entity.to_u128(), p)
    } else {
        entity_props::entity_get(w, entity.to_u128(), p)
    }
    .map_err(err)?;
    Ok(tagged(p, v))
}

fn data(
    w: &impl PersistentData,
    entity: Uuid,
    k: &str,
    out: &mut dyn FnMut(&DataValue),
) -> Result<()> {
    let k = persistent::key(k)?;
    let tag = w
        .persistent(entity.to_u128())?
        .and_then(|d| d.get(&k))
        .ok_or_else(|| Error::has_none("no value under the key"))?;
    persistent::deliver(tag, out);
    Ok(())
}

fn data_keys(w: &impl PersistentData, entity: Uuid, out: &mut dyn FnMut(&Str)) -> Result<()> {
    if let Some(d) = w.persistent(entity.to_u128())? {
        for (k, _) in d.iter() {
            out(&Str::new(k));
        }
    }
    Ok(())
}

fn set_data(w: &mut impl PersistentData, entity: Uuid, k: &str, value: &DataValue) -> Result<()> {
    let k = persistent::key(k)?;
    let tag = persistent::to_tag(value)?;
    let data = w.persistent_mut(entity.to_u128())?;
    if data.get(&k).is_none() && data.len() >= data_limits::MAX_KEYS as usize {
        return Err(Error::new(
            soulshale_abi::status::LIMIT,
            "too many persistent data keys",
        ));
    }
    data.insert(k, tag);
    Ok(())
}

fn remove_data(w: &mut impl PersistentData, entity: Uuid, k: &str) -> Result<()> {
    let k = persistent::key(k)?;
    w.persistent_mut(entity.to_u128())?.remove(&k);
    Ok(())
}

fn modifiers(
    w: &impl ReadWorld,
    entity: Uuid,
    attribute: Key,
    out: &mut dyn FnMut(&AttributeModifier),
) -> Result<()> {
    let name = keys::require(attribute)?;
    entity_props::modifiers(w, entity.to_u128(), name, &mut |id, amount, operation| {
        out(&AttributeModifier {
            id: Str::new(id),
            amount,
            operation,
        });
    })
    .map_err(err)
}

/// The read functions, the same for a lent world and a read-only view but for `read_box`.
macro_rules! entities_read {
    ($ty:ty, $read_box:expr) => {
        impl EntitiesRead for $ty {
            fn read_box(&self, _world: WorldHandle, area: Aabb, max: u32) -> Result<Vec<u8>> {
                $read_box(self, area, max)
            }

            fn location(&self, entity: Uuid) -> Result<Location> {
                location(self, entity)
            }

            fn velocity(&self, entity: Uuid) -> Result<Vec3> {
                entity_ops::entity_velocity(self, entity.to_u128())
                    .map(to_vec3)
                    .map_err(err)
            }

            fn kind(&self, entity: Uuid) -> Result<Key> {
                let name = entity_ops::entity_type(self, entity.to_u128()).map_err(err)?;
                keys::intern(&name)
            }

            fn near(
                &self,
                _world: WorldHandle,
                center: Vec3,
                radius: f64,
                kind: Key,
                out: &mut dyn FnMut(&Uuid),
            ) -> Result<()> {
                near(self, center, radius, kind, out)
            }

            fn in_box(
                &self,
                _world: WorldHandle,
                area: Aabb,
                kind: Key,
                out: &mut dyn FnMut(&EntityInfo),
            ) -> Result<()> {
                in_box(self, area, kind, out)
            }

            fn in_box_into(
                &self,
                _world: WorldHandle,
                area: Aabb,
                kind: Key,
                out: &mut [EntityInfo],
            ) -> Result<u32> {
                found_into(out, |f| in_box(self, area, kind, f))
            }

            fn all_into(
                &self,
                _world: WorldHandle,
                kind: Key,
                out: &mut [EntityInfo],
            ) -> Result<u32> {
                all_into(self, kind, out)
            }

            fn by_network_id(&self, _world: WorldHandle, id: i32) -> Result<Uuid> {
                by_network_id(self, id)
            }

            fn get(&self, entity: Uuid, p: u32) -> Result<Value> {
                get(self, entity, p)
            }

            fn name(&self, entity: Uuid) -> Result<String> {
                entity_props::entity_name(self, entity.to_u128())
                    .map_err(err)?
                    .ok_or_else(|| Error::has_none("the entity has no custom name"))
            }

            fn passengers(&self, entity: Uuid, out: &mut dyn FnMut(&Uuid)) -> Result<()> {
                for p in entity_props::passengers(self, entity.to_u128()).map_err(err)? {
                    out(&Uuid::from_u128(p));
                }
                Ok(())
            }

            fn vehicle(&self, entity: Uuid) -> Result<Uuid> {
                entity_props::vehicle(self, entity.to_u128())
                    .map_err(err)?
                    .map(Uuid::from_u128)
                    .ok_or_else(|| Error::has_none("the entity rides nothing"))
            }

            fn attribute(&self, entity: Uuid, attribute: Key) -> Result<AttributeValue> {
                let name = keys::require(attribute)?;
                let (base, value) =
                    entity_props::attribute(self, entity.to_u128(), name).map_err(err)?;
                Ok(AttributeValue { base, value })
            }

            fn modifiers(
                &self,
                entity: Uuid,
                attribute: Key,
                out: &mut dyn FnMut(&AttributeModifier),
            ) -> Result<()> {
                modifiers(self, entity, attribute, out)
            }

            fn is_unloaded(&self, _world: WorldHandle, entity: Uuid) -> Result<bool> {
                Ok(self.level()?.still_unloaded(entity.to_u128()))
            }

            fn effects(&self, entity: Uuid, out: &mut dyn FnMut(&ActiveEffect)) -> Result<()> {
                entity_effects::effects(self, entity.to_u128(), out)
            }

            fn nbt(&self, entity: Uuid) -> Result<String> {
                let c = entity_ops::entity_nbt(self, entity.to_u128()).map_err(err)?;
                Ok(soulshale_nbt::snbt::to_string(&Tag::Compound(c)))
            }

            fn nbt_bytes(&self, entity: Uuid) -> Result<Vec<u8>> {
                let c = entity_ops::entity_nbt(self, entity.to_u128()).map_err(err)?;
                super::items::named_nbt(&c)
            }

            fn get_many(&self, entity: Uuid, props: &[u32], out: &mut [Value]) -> Result<()> {
                get_many(self, entity, props, out)
            }

            fn data(&self, entity: Uuid, k: &str, out: &mut dyn FnMut(&DataValue)) -> Result<()> {
                data(self, entity, k, out)
            }

            fn data_keys(&self, entity: Uuid, out: &mut dyn FnMut(&Str)) -> Result<()> {
                data_keys(self, entity, out)
            }

            fn viewers(&self, entity: Uuid, out: &mut dyn FnMut(&Uuid)) -> Result<()> {
                for v in self.viewers_of(entity.to_u128())? {
                    out(&Uuid::from_u128(v));
                }
                Ok(())
            }
        }
    };
}

entities_read!(PluginWorld<'_>, entity_lists::read_box);
// In the middle of a tick entities are out of their place, which a list must not leave out.
entities_read!(LevelView<'_>, |_: &Self, _: Aabb, _: u32| Err(
    Error::wrong_owner()
));

/// The yaw and pitch of a spawn as the `Rotation` of its data, unless the data has one.
/// Whether a spawn brings entity data beyond its UUID and rotation (a copy, a snapshot, summon
/// data): Vanilla's `/summon` finalizes only a mob summoned without data, and Paper spawns a
/// copy or snapshot without `finalizeSpawn`.
fn carries_data(nbt: &Compound) -> bool {
    nbt.iter()
        .any(|(key, _)| key != "UUID" && key != "Rotation")
}

fn with_rotation(mut nbt: Compound, yaw: f32, pitch: f32) -> Result<Compound> {
    if !yaw.is_finite() || !pitch.is_finite() {
        return Err(Error::invalid("the rotation is not finite"));
    }
    if (yaw != 0.0 || pitch != 0.0) && nbt.get("Rotation").is_none() {
        nbt.insert(
            "Rotation",
            Tag::List(List(vec![Tag::Float(yaw), Tag::Float(pitch)])),
        );
    }
    Ok(nbt)
}

pub(super) fn spawn_data(spec: &SpawnSpec) -> Result<(&'static str, [f64; 3], Compound)> {
    if (spec.size as usize) < size_of::<SpawnSpec>() {
        return Err(Error::invalid("the spawn spec is too small"));
    }
    let kind = keys::require(spec.kind)?;
    let pos = vec3(spec.pos);
    if !valid_pos(pos) {
        return Err(Error::invalid("the position is out of range"));
    }
    // SAFETY: the plugin's string is valid for the call.
    let text = unsafe { str_of(spec.nbt) }?;
    let nbt = with_rotation(parse_snbt(text)?, spec.yaw, spec.pitch)?;
    Ok((kind, pos, nbt))
}

fn drop_data(spec: &SpawnSpec) -> Result<([f64; 3], Compound)> {
    let (kind, pos, nbt) = spawn_data(spec)?;
    if kind != names::entity_type::ITEM || nbt.get("Passengers").is_some() {
        return Err(Error::invalid("a drop must be a single item entity"));
    }
    Ok((pos, nbt))
}

/// The packet's relative bits of `teleport_with`'s `flags`, and whether a rider stays on its
/// vehicle.
fn teleport_bits(flags: u32) -> Result<(i32, bool)> {
    use soulshale_abi::entities::teleport_flag::VEHICLE;
    Ok((teleport_relatives(flags & !VEHICLE)?, flags & VEHICLE != 0))
}

/// The packet's relative bits of a teleport's `flags`, whose values they are.
pub fn teleport_relatives(flags: u32) -> Result<i32> {
    use soulshale_abi::entities::teleport_flag as f;
    const ALL: u32 = f::POSITION_X
        | f::POSITION_Y
        | f::POSITION_Z
        | f::VELOCITY_X
        | f::VELOCITY_Y
        | f::VELOCITY_Z
        | f::VELOCITY_ROTATION;
    i32::try_from(flags)
        .ok()
        .filter(|_| flags & !ALL == 0)
        .ok_or_else(|| Error::invalid("unknown teleport flags"))
}

impl EntitiesWrite for PluginWorld<'_> {
    fn teleport(&mut self, entity: Uuid, to: &Location) -> Result<()> {
        self.teleport_with(entity, to, 0)
    }

    fn teleport_with(&mut self, entity: Uuid, to: &Location, flags: u32) -> Result<()> {
        let bits = teleport_bits(flags)?;
        let pos = vec3(to.pos);
        if !valid_pos(pos) || !to.yaw.is_finite() || !to.pitch.is_finite() {
            return Err(Error::invalid("the location is out of range"));
        }
        let to = HostLocation {
            world: to.world.index,
            pos,
            yaw: to.yaw,
            pitch: to.pitch,
        };
        entity_ops::teleport(self, entity.to_u128(), to, bits).map_err(err)
    }

    fn move_to(&mut self, entity: Uuid, to: &Location, flags: u32) -> Result<()> {
        entity_ops::move_to(self, entity.to_u128(), to, teleport_relatives(flags)?)
    }

    fn set_velocity(&mut self, entity: Uuid, velocity: Vec3) -> Result<()> {
        let v = entity_ops::checked_velocity(velocity)?;
        entity_ops::set_velocity(self, entity.to_u128(), v).map_err(err)
    }

    fn spawn(&mut self, _world: WorldHandle, spec: &SpawnSpec) -> Result<Uuid> {
        let (kind, pos, nbt) = spawn_data(spec)?;
        entity_ops::spawn_entity(self, kind, pos, &nbt, !carries_data(&nbt)).map(Uuid::from_u128)
    }

    fn prepare_mob(&mut self, world: WorldHandle, kind: Key, pos: Vec3) -> Result<u64> {
        super::prepared::prepare(self, world, keys::require(kind)?, vec3(pos))
    }

    fn spawn_prepared(&mut self, world: WorldHandle, draft: u64, spec: &SpawnSpec) -> Result<Uuid> {
        let (kind, pos, nbt) = spawn_data(spec)?;
        super::prepared::spawn(self, world, draft, kind, pos, nbt)
    }

    fn drop_slot(
        &mut self,
        player: Uuid,
        slot: u32,
        expected: soulshale_abi::ItemStack,
        count: u32,
        spec: &SpawnSpec,
    ) -> Result<Uuid> {
        let (pos, nbt) = drop_data(spec)?;
        let expected = self.1.plugin().item_stacks.get(expected)?;
        super::slot_moves::drop_slot(self, player.to_u128(), slot, &expected, count, pos, &nbt)
            .map(Uuid::from_u128)
    }

    fn spawn_list(
        &mut self,
        _world: WorldHandle,
        entities: &[u8],
        offset: BlockPos,
        flags: u32,
        out: &mut dyn FnMut(&SpawnedEntity),
    ) -> Result<()> {
        entity_lists::spawn_list(self, entities, offset, flags, out)
    }

    fn remove_list(&mut self, _world: WorldHandle, entities: &[Uuid], flags: u32) -> Result<u32> {
        entity_lists::remove_list(self, entities, flags)
    }

    fn remove(&mut self, entity: Uuid) -> Result<()> {
        entity_props::remove(self, entity.to_u128()).map_err(err)
    }

    fn remove_unloaded(&mut self, _world: WorldHandle, entity: Uuid) -> Result<bool> {
        Ok(self.0.level_mut().remove_unloaded(entity.to_u128()))
    }

    fn open_unloaded(&mut self, _world: WorldHandle, entity: Uuid) -> Result<bool> {
        Ok(self.0.level_mut().open_unloaded(entity.to_u128()))
    }

    fn close_unloaded(&mut self, _world: WorldHandle, entity: Uuid) -> Result<()> {
        self.0.level_mut().close_unloaded(entity.to_u128());
        Ok(())
    }

    fn set(&mut self, entity: Uuid, p: u32, value: &Value) -> Result<()> {
        if let Some(r) =
            super::stored_writes::set(self.0.entities_mut(), entity.to_u128(), p, value)
        {
            return r;
        }
        if let Some(r) = super::entity_gaps::set(self, entity.to_u128(), p, value) {
            return r.map_err(err);
        }
        if let Some(r) = super::mob_state_props::set(self, entity.to_u128(), p, value) {
            return r.map_err(err);
        }
        if let Some(r) = super::object_state_props::set_in_level(self, entity.to_u128(), p, value) {
            return r.map_err(err);
        }
        // Paper's setLastDamage keeps any value, Infinity and NaN included.
        let v = if p == prop::LAST_DAMAGE {
            any_number(value)?
        } else {
            number(value)?
        };
        if player_prop(p) {
            player_props::player_set(self, entity.to_u128(), p, v)
        } else {
            entity_props::entity_set(self, entity.to_u128(), p, v)
        }
        .map_err(err)
    }

    fn set_name(&mut self, entity: Uuid, name: Text<'_>) -> Result<()> {
        let name = (!name.as_str().is_empty()).then_some(name);
        entity_props::set_entity_name(self, entity.to_u128(), name).map_err(err)
    }

    fn mount(&mut self, entity: Uuid, vehicle: Uuid) -> Result<()> {
        entity_props::mount(self, entity.to_u128(), vehicle.to_u128()).map_err(err)
    }

    fn dismount(&mut self, entity: Uuid) -> Result<()> {
        entity_props::dismount(self, entity.to_u128()).map_err(err)
    }

    fn set_attribute_base(&mut self, entity: Uuid, attribute: Key, base: f64) -> Result<()> {
        let name = keys::require(attribute)?;
        attribute_writes::set_attribute_base(self.0.entities_mut(), entity.to_u128(), name, base)
            .map_err(err)
    }

    fn touch_attribute(&mut self, entity: Uuid, attribute: Key) -> Result<()> {
        let name = keys::require(attribute)?;
        attribute_writes::touch_attribute(self.0.entities_mut(), entity.to_u128(), name)
            .map_err(err)
    }

    fn add_modifier(
        &mut self,
        entity: Uuid,
        attribute: Key,
        modifier: &AttributeModifier,
    ) -> Result<()> {
        let name = keys::require(attribute)?;
        let (id, change) = modifier_change(modifier, persistent::key)?;
        attribute_writes::attribute_modifier(
            self.0.entities_mut(),
            entity.to_u128(),
            name,
            &id,
            ModifierChange::Add(change.0, change.1),
        )
        .map_err(err)
    }

    fn add_transient_modifier(
        &mut self,
        entity: Uuid,
        attribute: Key,
        modifier: &AttributeModifier,
    ) -> Result<()> {
        let name = keys::require(attribute)?;
        let (id, change) = modifier_change(modifier, persistent::key)?;
        attribute_writes::attribute_modifier(
            self.0.entities_mut(),
            entity.to_u128(),
            name,
            &id,
            ModifierChange::AddTransient(change.0, change.1),
        )
        .map_err(err)
    }

    fn act(&mut self, entity: Uuid, spec: &ActionSpec) -> Result<Value> {
        // Records of plugins built before 2.11 end before `data`.
        if (spec.size as usize) < std::mem::offset_of!(ActionSpec, data) {
            return Err(Error::invalid("the action spec is too small"));
        }
        if let Some(r) = entity_objects::act(self, entity.to_u128(), spec) {
            return r.map_err(err);
        }
        if let Some(r) = super::combat_props::act(self, entity.to_u128(), spec) {
            return r.map_err(err);
        }
        if let Some(r) = super::mob_state_props::act(self, entity.to_u128(), spec) {
            return r.map_err(err);
        }
        if let Some(r) = super::mob_more_props::act(self, entity.to_u128(), spec) {
            return r.map_err(err);
        }
        if let Some(r) = super::entity_gap_acts::act(self, entity.to_u128(), spec) {
            super::world_effects::settle_explosion(self);
            return r.map_err(err);
        }
        if let Some(r) = super::projectile_acts::act(self, entity.to_u128(), spec) {
            super::world_effects::settle_explosion(self);
            return r.map_err(err);
        }
        if spec.action == soulshale_abi::entities::entity_action::COMMAND_BLOCK_NAME {
            return super::vehicle_props::set_command_name(self, entity.to_u128(), spec)
                .map_err(err);
        }
        if spec.action == soulshale_abi::entities::entity_action::COLLIDABLE_EXEMPT {
            return super::paper_props::exempt(self, entity.to_u128(), spec).map_err(err);
        }
        let done = entity_actions::act(self, entity.to_u128(), spec).map_err(err);
        super::world_effects::settle_explosion(self);
        done
    }

    fn damage(&mut self, entity: Uuid, amount: f32, source: &DamageSpec) -> Result<bool> {
        let hurt = super::hurt_props::damage(self, entity.to_u128(), amount, source);
        super::world_effects::settle_explosion(self);
        hurt
    }

    fn act_text(&mut self, entity: Uuid, spec: &ActionSpec) -> Result<String> {
        if (spec.size as usize) < std::mem::offset_of!(ActionSpec, data) {
            return Err(Error::invalid("the action spec is too small"));
        }
        if let Some(r) = super::mob_more_props::act_text(self, entity.to_u128(), spec) {
            return r.map_err(err);
        }
        if spec.action == soulshale_abi::entities::entity_action::COMMAND_BLOCK_NAME {
            return super::vehicle_props::command_name(self, entity.to_u128()).map_err(err);
        }
        super::combat_props::act_text(self, entity.to_u128(), spec)
            .unwrap_or(Err(soulshale_abi::status::INVALID_ARGUMENT))
            .map_err(err)
    }

    fn register_attribute(&mut self, entity: Uuid, attribute: Key) -> Result<bool> {
        let name = keys::require(attribute)?;
        entity_props::register_attribute(self, entity.to_u128(), name).map_err(err)?;
        Ok(true)
    }

    fn remove_modifier(&mut self, entity: Uuid, attribute: Key, id: &str) -> Result<()> {
        let name = keys::require(attribute)?;
        let id = persistent::key(id)?;
        attribute_writes::attribute_modifier(
            self.0.entities_mut(),
            entity.to_u128(),
            name,
            &id,
            ModifierChange::Remove,
        )
        .map_err(err)
    }

    fn add_effect(&mut self, entity: Uuid, effect: &EffectSpec) -> Result<()> {
        let instance = entity_effects::effect_instance(effect)?;
        let data = crate::game_data_of(self);
        let level = self.0.level_mut();
        let id = entity_effects::effect_target(
            &level.entities,
            data.as_deref(),
            entity.to_u128(),
            &instance,
        )
        .map_err(err)?;
        soulshale_game::effect::add_in_level(data.as_deref(), level, id, instance)
            .then_some(())
            .ok_or_else(|| err(soulshale_abi::status::ERROR))
    }

    fn remove_effect(&mut self, entity: Uuid, effect: Key) -> Result<()> {
        let entities = self.0.entities_mut();
        let id = player_props::any_entity(entities, entity.to_u128()).map_err(err)?;
        let effects = entities
            .effects_mut(id)
            .ok_or_else(|| err(soulshale_abi::status::INVALID_ARGUMENT))?;
        entity_effects::remove_effect(effects, opt_name(effect)?).map_err(err)
    }

    fn merge_nbt(&mut self, entity: Uuid, snbt: &str) -> Result<()> {
        let nbt = parse_snbt(snbt)?;
        entity_ops::merge_entity_nbt(self, entity.to_u128(), &nbt).map_err(err)
    }

    fn merge_nbt_bytes(&mut self, entity: Uuid, nbt: &[u8]) -> Result<()> {
        let nbt = super::items::read_nbt(nbt)?;
        entity_ops::merge_entity_nbt(self, entity.to_u128(), &nbt).map_err(err)
    }

    fn load_nbt_bytes(&mut self, entity: Uuid, nbt: &[u8]) -> Result<()> {
        let nbt = super::items::read_nbt(nbt)?;
        let (seeds, data) = (crate::seeds_of(&*self), crate::game_data_of(&*self));
        let entities = self.0.entities_mut();
        entity_ops::load_entity_nbt(&seeds, data.as_deref(), entities, entity.to_u128(), &nbt)
            .map_err(err)
    }

    fn set_data(&mut self, entity: Uuid, k: &str, value: &DataValue) -> Result<()> {
        set_data(self, entity, k, value)
    }

    fn remove_data(&mut self, entity: Uuid, k: &str) -> Result<()> {
        remove_data(self, entity, k)
    }
}

/// The full id of a modifier (from `key`), its amount and operation.
pub(super) fn modifier_change(
    modifier: &AttributeModifier,
    key: impl FnOnce(&str) -> Result<String>,
) -> Result<(String, (f64, soulshale_game::effect::Operation))> {
    use soulshale_abi::entities::attribute_op;
    use soulshale_game::effect::Operation;
    let operation = match modifier.operation {
        attribute_op::ADD_VALUE => Operation::AddValue,
        attribute_op::ADD_MULTIPLIED_BASE => Operation::AddMultipliedBase,
        attribute_op::ADD_MULTIPLIED_TOTAL => Operation::AddMultipliedTotal,
        _ => return Err(Error::invalid("the operation is invalid")),
    };
    if !modifier.amount.is_finite() {
        return Err(Error::invalid("the amount is invalid"));
    }
    // SAFETY: the plugin's string is valid for the call.
    let id = key(unsafe { str_of(modifier.id) }?)?;
    Ok((id, (modifier.amount, operation)))
}

impl EntitiesWrite for LevelView<'_> {
    /// Where the event's site lets go of the whole level: the entity passes through it.
    fn remove_unloaded(&mut self, world: WorldHandle, entity: Uuid) -> Result<bool> {
        self.standing(|w| EntitiesWrite::remove_unloaded(w, world, entity))
    }

    fn open_unloaded(&mut self, world: WorldHandle, entity: Uuid) -> Result<bool> {
        self.standing(|w| EntitiesWrite::open_unloaded(w, world, entity))
    }

    fn close_unloaded(&mut self, world: WorldHandle, entity: Uuid) -> Result<()> {
        self.standing(|w| EntitiesWrite::close_unloaded(w, world, entity))
    }

    fn act(&mut self, entity: Uuid, spec: &ActionSpec) -> Result<Value> {
        let mut done = None;
        self.on_standing(&mut |w| done = Some(EntitiesWrite::act(w, entity, spec)));
        done.unwrap_or_else(|| Err(Error::wrong_owner()))
    }

    fn remove(&mut self, entity: Uuid) -> Result<()> {
        if let Some(done) = self.remove_event_item(entity) {
            return done;
        }
        if let Some(level) = self.released_level() {
            return entity_ops::remove_entity(level, entity.to_u128()).map_err(err);
        }
        let level = self.world.level;
        let uuid = entity.to_u128();
        // The projectile of a shot between two steps of its player is not in the world yet: the
        // shot goes on without it.
        if let Some(soulshale_game::hooks::DamageWorld::Level(level)) = &mut self.damage
            && let Some(id) = level.entities.store.by_uuid(uuid)
            && level.entities.unadded.contains(&id)
        {
            level.entities.despawn_unspawned(id);
            return Ok(());
        }
        // At an apply point of the level a lying item goes at once, so what the plugin wrote after
        // the removal does not wait. Other entities may be in the middle of their step.
        if self.behind.is_none()
            && let Some(soulshale_game::hooks::DamageWorld::Level(level)) = &mut self.damage
            && let Some(id) = level.entities.store.by_uuid(uuid)
            && level.entities.item(id).is_some()
        {
            return entity_ops::remove_entity(level, uuid).map_err(err);
        }
        let entities = self
            .lent_entities
            .as_deref()
            .ok_or_else(Error::wrong_owner)?;
        // A player's pickup goes on with an item its event's handlers removed.
        let item = entities.store.by_uuid(uuid);
        let carried = item
            .filter(|&id| entities.item(id).is_some())
            .and_then(|_| Owned::carried(self, &write_behind::Take::Entity(entity)));
        let entities = self
            .lent_entities
            .as_deref_mut()
            .ok_or_else(Error::wrong_owner)?;
        entity_ops::remove_in_event(entities, level, uuid).map_err(err)?;
        if let (Some(behind), Some(carried)) = (self.write_behind(), carried) {
            behind.note_removed(entity, carried);
        }
        Ok(())
    }

    fn set_name(&mut self, entity: Uuid, name: Text<'_>) -> Result<()> {
        let name = (!name.as_str().is_empty()).then_some(name);
        if let Some((entities, id)) = self.waiting_item(entity) {
            return entity_props::set_name_of(entities, id, name).map_err(err);
        }
        let entities = self.event_entities()?;
        let id = player_props::any_entity(entities, entity.to_u128()).map_err(err)?;
        entity_props::set_name_of(entities, id, name).map_err(|code| match code {
            // The step holds what keeps its name, or it has none, which the apply point tells.
            soulshale_abi::status::UNSUPPORTED => Error::wrong_owner(),
            code => err(code),
        })
    }

    fn set_velocity(&mut self, entity: Uuid, velocity: Vec3) -> Result<()> {
        let v = entity_ops::checked_velocity(velocity)?;
        entity_ops::set_entity_velocity(self.event_entities()?, entity.to_u128(), v).map_err(err)
    }

    fn set_attribute_base(&mut self, entity: Uuid, attribute: Key, base: f64) -> Result<()> {
        attribute_writes::write_lent_attribute(
            self,
            entity.to_u128(),
            keys::require(attribute)?,
            AttributeWrite::Base(base),
        )
    }

    fn remove_effect(&mut self, entity: Uuid, effect: Key) -> Result<()> {
        let uuid = entity.to_u128();
        let effects = if self.lent_play(uuid).is_some() {
            &mut self
                .acting_player(uuid)?
                .survival_mut()
                .ok_or_else(Error::wrong_owner)?
                .effects
        } else {
            let entities = self.event_entities()?;
            let id = player_props::any_entity(entities, uuid).map_err(err)?;
            entities
                .effects_mut(id)
                .ok_or_else(|| err(soulshale_abi::status::INVALID_ARGUMENT))?
        };
        entity_effects::remove_effect(effects, opt_name(effect)?).map_err(err)
    }

    fn touch_attribute(&mut self, entity: Uuid, attribute: Key) -> Result<()> {
        attribute_writes::write_lent_attribute(
            self,
            entity.to_u128(),
            keys::require(attribute)?,
            AttributeWrite::Touch,
        )
    }

    fn add_modifier(
        &mut self,
        entity: Uuid,
        attribute: Key,
        modifier: &AttributeModifier,
    ) -> Result<()> {
        let name = keys::require(attribute)?;
        let (id, change) = modifier_change(modifier, persistent::key)?;
        attribute_writes::write_lent_attribute(
            self,
            entity.to_u128(),
            name,
            AttributeWrite::Modifier(&id, ModifierChange::Add(change.0, change.1)),
        )
    }

    fn add_transient_modifier(
        &mut self,
        entity: Uuid,
        attribute: Key,
        modifier: &AttributeModifier,
    ) -> Result<()> {
        let name = keys::require(attribute)?;
        let (id, change) = modifier_change(modifier, persistent::key)?;
        attribute_writes::write_lent_attribute(
            self,
            entity.to_u128(),
            name,
            AttributeWrite::Modifier(&id, ModifierChange::AddTransient(change.0, change.1)),
        )
    }

    fn remove_modifier(&mut self, entity: Uuid, attribute: Key, id: &str) -> Result<()> {
        let name = keys::require(attribute)?;
        let id = persistent::key(id)?;
        attribute_writes::write_lent_attribute(
            self,
            entity.to_u128(),
            name,
            AttributeWrite::Modifier(&id, ModifierChange::Remove),
        )
    }

    fn spawn(&mut self, _world: WorldHandle, spec: &SpawnSpec) -> Result<Uuid> {
        use soulshale_data::entity::ids;
        let (kind, pos, nbt) = spawn_data(spec)?;
        let kind = match kind {
            names::entity_type::ITEM => ids::ITEM,
            names::entity_type::ARMOR_STAND => ids::ARMOR_STAND,
            _ => return Err(err(soulshale_abi::status::WRONG_OWNER)),
        };
        let level = if self.level_mut.is_some() {
            // Like the drops of a block a handler breaks. Behind a write that waits it waits too:
            // a take that comes too late must not leave what was made of it.
            if self
                .write_behind()
                .is_some_and(soulshale_plugin_host::api::write_behind::WriteBehind::is_pending)
            {
                return Err(Error::wrong_owner());
            }
            crate::LevelWrite::level_mut(self).map_err(err)?
        } else {
            self.event_level()?
        };
        entity_ops::spawn_in_play(level, kind, pos, &nbt).map(Uuid::from_u128)
    }

    fn drop_slot(
        &mut self,
        player: Uuid,
        slot: u32,
        expected: soulshale_abi::ItemStack,
        count: u32,
        spec: &SpawnSpec,
    ) -> Result<Uuid> {
        if self.play().is_none() {
            // Between two steps of the player (an item it ate, a shot): it stands in the level.
            let mut done = None;
            self.on_standing(&mut |w| {
                done = Some(EntitiesWrite::drop_slot(
                    w, player, slot, expected, count, spec,
                ));
            });
            return done.unwrap_or_else(|| Err(Error::wrong_owner()));
        }
        let (pos, nbt) = drop_data(spec)?;
        let stacks = self.stacks;
        let expected = stacks.get(expected)?;
        let (level, inventory) = self
            .play_mut()
            .filter(|play| {
                play.world()
                    .player
                    .is_some_and(|(uuid, _)| uuid == player.to_u128())
            })
            .and_then(|play| play.level_and_inventory())
            .ok_or_else(|| err(soulshale_abi::status::WRONG_OWNER))?;
        let slot = inventory
            .get_mut(slot as usize)
            .ok_or_else(|| Error::invalid("invalid player slot"))?;
        let drop = super::slot_moves::SlotDrop::prepare(slot.clone(), &expected, count, &nbt)?;
        let uuid = entity_ops::spawn_in_play(level, soulshale_data::entity::ids::ITEM, pos, &nbt)?;
        drop.commit(level, uuid, |_, source, rest| {
            if slot != source {
                return false;
            }
            *slot = rest;
            true
        })
        .map(Uuid::from_u128)
    }

    fn set(&mut self, entity: Uuid, p: u32, value: &Value) -> Result<()> {
        let uuid = entity.to_u128();
        if p == prop::GLOWING {
            let on = player_props::whole(number(value)?, 0..=1).map_err(err)? == 1;
            let glowing = self.lent_attributes(uuid).map(|a| {
                a.survival
                    .effects
                    .has(soulshale_game::effect::MobEffect::GLOWING)
            });
            let entities = self.event_entities()?;
            let id = player_props::any_entity(entities, uuid).map_err(err)?;
            if let Some(effect) = glowing {
                return entity_props::set_lent_glowing(entities, id, on, effect).map_err(err);
            }
            return entity_props::set_glowing(entities, id, on).map_err(err);
        }
        if p == prop::ITEM_USE_END
            && number(value)? == f64::from(soulshale_abi::entities::item_use_end::STOP)
        {
            // `stopUsingItem`: the use this event belongs to ends with it. It waits only where the
            // event's site holds a part of the level.
            if self
                .standing(|w| EntitiesWrite::set(w, entity, p, value))
                .is_ok()
            {
                return Ok(());
            }
        }
        let mut is_player = || {
            self.lent_play(uuid).is_some()
                || (self.event_entities()).is_ok_and(|e| e.player_by_uuid(uuid).is_some())
        };
        if p == prop::HEALTH && number(value)? == 0.0 && is_player() {
            // CraftBukkit's `setHealth(0)`: the player dies inside the event. It waits only where
            // the event's site holds a part of the level.
            match self.standing(|w| EntitiesWrite::set(w, entity, p, value)) {
                Err(e) if e.code == soulshale_abi::status::WRONG_OWNER => {}
                done => return done,
            }
        }
        if self.lent_play(uuid).is_none() {
            let (seeds, data) = (crate::seeds_of(&*self), crate::game_data_of(&*self));
            let entities = self.event_entities()?;
            let id = player_props::any_entity(entities, uuid).map_err(err)?;
            // The players are out of the level while one of them acts, and what needs the whole
            // world (a player's view distance, a piglin's dance) is not lent: such writes wait
            // for the world's next apply point.
            if entities.player_row(id).is_some() && entities.player(id).is_none() {
                return Err(Error::wrong_owner());
            }
            // What only the entity store holds is written as outside events (`setMemory(..., null)`
            // of a mob a player clicks).
            if let Some(r) = super::stored_writes::set(entities, uuid, p, value) {
                return r;
            }
            if super::stored_writes::needs_world(p) {
                return Err(Error::wrong_owner());
            }
            let value = number(value)?;
            if entities.player(id).is_some() {
                // A player that is not acting (its quit event): what its own data holds is set
                // live and saved with it; the rest needs its whole world.
                if !player_props::live_player_key(p) {
                    return Err(Error::wrong_owner());
                }
                return player_props::set_live_player(entities, id, p, value).map_err(err);
            }
            // Another part of the server holds it, or what is set needs more than the entities (a
            // death, a turn of the entity): the write waits.
            let stored = entity_props::stored(entities, id, p)
                .then(|| entity_props::set_stored(entities, &seeds, data.as_deref(), id, p, value));
            return stored
                .flatten()
                .ok_or_else(Error::wrong_owner)?
                .map_err(err);
        }
        if p == prop::PLAYER_GAME_MODE {
            return player_props::set_acting_game_mode(self, uuid, number(value)?).map_err(err);
        }
        // The acting player's own numbers apply at once; the rest of its data is out of reach
        // while its packets are handled and waits for the world's next apply point.
        if !player_props::survival_key(p) {
            return Err(Error::wrong_owner());
        }
        let play = self.acting_player(uuid)?;
        let survival = play
            .survival_mut()
            .ok_or_else(|| err(soulshale_abi::status::WRONG_OWNER))?;
        if player_props::set_survival(survival, p, number(value)?).map_err(err)?
            && let Some(level) = play.level_mut()
            && let Some(id) = level.entities.player_by_uuid(uuid)
            && let Some(mut entity) = level.entities.store.get_mut(id)
        {
            entity.mark_data_dirty();
        }
        Ok(())
    }

    fn merge_nbt(&mut self, entity: Uuid, snbt: &str) -> Result<()> {
        self.merge_event_nbt(entity, &parse_snbt(snbt)?)
    }

    fn merge_nbt_bytes(&mut self, entity: Uuid, nbt: &[u8]) -> Result<()> {
        self.merge_event_nbt(entity, &super::items::read_nbt(nbt)?)
    }

    fn load_nbt_bytes(&mut self, entity: Uuid, nbt: &[u8]) -> Result<()> {
        let nbt = super::items::read_nbt(nbt)?;
        let (seeds, data) = (crate::seeds_of(&*self), crate::game_data_of(&*self));
        let entities = self.event_entities()?;
        entity_ops::load_entity_nbt(&seeds, data.as_deref(), entities, entity.to_u128(), &nbt)
            .map_err(err)
    }

    fn set_data(&mut self, entity: Uuid, k: &str, value: &DataValue) -> Result<()> {
        set_data(self, entity, k, value)
    }

    fn remove_data(&mut self, entity: Uuid, k: &str) -> Result<()> {
        remove_data(self, entity, k)
    }

    fn dismount(&mut self, entity: Uuid) -> Result<()> {
        let level = self.released_level().ok_or_else(Error::wrong_owner)?;
        entity_ops::dismount_in_event(level, entity.to_u128()).map_err(err)
    }

    fn teleport(&mut self, entity: Uuid, to: &Location) -> Result<()> {
        self.teleport_with(entity, to, 0)
    }

    fn teleport_with(&mut self, entity: Uuid, to: &Location, flags: u32) -> Result<()> {
        let (relatives, keep_vehicle) = teleport_bits(flags)?;
        let pos = vec3(to.pos);
        if !valid_pos(pos)
            || !to.yaw.is_finite()
            || !to.pitch.is_finite()
            || !soulshale_command_exec::exec::in_spawnable_bounds(soulshale_base::Vec3::new(
                pos[0], pos[1], pos[2],
            ))
        {
            return Err(Error::invalid("the location is out of range"));
        }
        if to.world.index != self.id || to.world.generation != self.generation {
            return Err(Error::wrong_owner());
        }
        let uuid = entity.to_u128();
        if self.lent_play(uuid).is_none() {
            let released = self.released_level().is_some();
            let level = self.event_level()?;
            let to = (pos, to.yaw, to.pitch);
            let how = (relatives, keep_vehicle);
            return entity_ops::teleport_in_event(level, uuid, to, how, released).map_err(err);
        }
        // The acting player's own movement takes no flags: with some, the teleport waits. So
        // does one out of a vehicle in a menu's event, which has to leave it first.
        let rides = self.play.is_none()
            && ReadWorld::entities(self).is_ok_and(|entities| {
                let id = entities.player_by_uuid(uuid);
                id.is_some_and(|id| entities.vehicle_of(id).is_some())
            });
        if relatives != 0 || rides {
            return Err(Error::wrong_owner());
        }
        self.acting_player(uuid)?
            .teleport(soulshale_game::hooks::Place {
                world: None,
                pos,
                yaw: to.yaw,
                pitch: to.pitch,
            })
            .ok_or_else(Error::wrong_owner)?
            .then_some(())
            .ok_or_else(|| err(soulshale_abi::status::ERROR))
    }

    fn add_effect(&mut self, entity: Uuid, effect: &EffectSpec) -> Result<()> {
        let instance = entity_effects::effect_instance(effect)?;
        let data = crate::game_data_of(self);
        let uuid = entity.to_u128();
        if self.lent_play(uuid).is_none() {
            let id = entity_effects::effect_target(
                self.event_entities()?,
                data.as_deref(),
                uuid,
                &instance,
            )
            .map_err(err)?;
            return self
                .with_event_entities(|level, entities| {
                    soulshale_game::effect::add_queued_by_plugin(
                        data.as_deref(),
                        level,
                        entities,
                        id,
                        instance,
                    )
                })?
                .then_some(())
                .ok_or_else(|| err(soulshale_abi::status::ERROR));
        }
        if !soulshale_game::effect::can_be_affected(
            data.as_deref(),
            soulshale_data::entity::ids::PLAYER,
            instance.effect,
        ) {
            return Err(Error::invalid("the player cannot receive this effect"));
        }
        self.acting_player(uuid)?
            .add_effect(instance)
            .ok_or_else(Error::wrong_owner)?
            .then_some(())
            .ok_or_else(|| err(soulshale_abi::status::ERROR))
    }
}

#[cfg(test)]
#[path = "entities_tests.rs"]
mod tests;
