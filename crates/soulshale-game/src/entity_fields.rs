//! Fields every `Entity` has, across the kinds: the custom name, `isSilent`, `ticksFrozen`,
//! `fallDistance` and `tickCount`. Mobs, players, decorations, vehicles and items keep the ones
//! they use in their own data; projectiles and the other kinds without a place for one keep it
//! in their [`EntityExtra`], which only the entities have that were given one.

use soulshale_world::entity::{EntityFlags, EntityId};

use crate::state::Entities;
use crate::state::entities::EntityExtra;
use crate::state::mob::boss::special::SpecialData;
use crate::state::mob::missile::MissileKind;

/// Whether the entity's own data holds the fields besides the name: mobs, players and
/// decorations.
fn has_own(ents: &Entities, id: EntityId) -> bool {
    ents.mob(id).is_some() || ents.player(id).is_some() || ents.decor(id).is_some()
}

/// Whether the name of `id` is in its [`EntityExtra`].
pub(crate) fn extra_name(ents: &Entities, id: EntityId) -> bool {
    !has_own(ents, id)
        && ents.item(id).is_none()
        && ents.boat(id).is_none()
        && ents.minecart(id).is_none()
        && ents.cloud(id).is_none()
}

/// Whether `isSilent` and `ticksFrozen` of `id` are in its [`EntityExtra`].
pub(crate) fn extra_state(ents: &Entities, id: EntityId) -> bool {
    !has_own(ents, id)
}

/// Whether `fallDistance` of `id` is in its [`EntityExtra`].
fn extra_fall(ents: &Entities, id: EntityId) -> bool {
    ents.arrow(id).is_some()
        || ents.cloud(id).is_some()
        || ents.knot(id).is_some()
        || ents.bolt(id).is_some()
        || ents
            .special(id)
            .is_some_and(|s| !matches!(s, SpecialData::ThrownPotion(_)))
}

/// Changes the [`EntityExtra`] of `id` and tells its viewers when it is another one.
fn change(ents: &mut Entities, id: EntityId, f: impl FnOnce(&mut EntityExtra)) {
    let old = ents.extra(id).cloned().unwrap_or_default();
    let mut new = old.clone();
    f(&mut new);
    if new == old {
        return;
    }
    ents.set_extra(id, new);
    if let Some(mut e) = ents.store.get_mut(id) {
        e.mark_data_dirty();
    }
}

/// `getCustomName` of any entity but a player, as network NBT.
pub fn custom_name(ents: &Entities, id: EntityId) -> Option<&[u8]> {
    if let Some(m) = ents.mob(id) {
        return m.custom_name.as_deref();
    }
    if let Some(d) = ents.decor(id) {
        return d.name.as_deref();
    }
    if let Some(b) = ents.boat(id) {
        return b.custom_name.as_deref();
    }
    if let Some(m) = ents.minecart(id) {
        return m.custom_name.as_deref();
    }
    if let Some(i) = ents.item(id) {
        return i.custom_name.as_deref();
    }
    if let Some(c) = ents.cloud(id) {
        return c.custom_name.as_deref();
    }
    ents.extra(id)?.custom_name.as_deref()
}

/// Where the kind's own data keeps the custom name.
fn name_slot(ents: &mut Entities, id: EntityId) -> Option<&mut Option<Box<[u8]>>> {
    if ents.mob(id).is_some() {
        return ents.mob_mut(id).map(|m| &mut m.custom_name);
    }
    if ents.decor(id).is_some() {
        return ents.decor_mut(id).map(|d| &mut d.name);
    }
    if ents.boat(id).is_some() {
        return ents.boat_mut(id).map(|b| &mut b.custom_name);
    }
    if ents.minecart(id).is_some() {
        return ents.minecart_mut(id).map(|c| &mut c.custom_name);
    }
    if ents.item(id).is_some() {
        return ents.item_mut(id).map(|i| &mut i.custom_name);
    }
    ents.cloud_mut(id).map(|c| &mut c.custom_name)
}

/// `setCustomName` of any entity but a player; `false` for a player or no entity.
pub fn set_custom_name(ents: &mut Entities, id: EntityId, name: Option<Box<[u8]>>) -> bool {
    if ents.player(id).is_some() || !ents.store.contains(id) {
        return false;
    }
    if extra_name(ents, id) {
        change(ents, id, |x| x.custom_name = name);
        return true;
    }
    let Some(slot) = name_slot(ents, id) else {
        return false;
    };
    if *slot != name {
        *slot = name;
        if let Some(mut e) = ents.store.get_mut(id) {
            e.mark_data_dirty();
        }
    }
    true
}

/// `Entity.isSilent`.
pub fn silent(ents: &Entities, id: EntityId) -> bool {
    if let Some(d) = ents.decor(id) {
        return d.silent;
    }
    if let Some(m) = ents.mob(id) {
        return m.silent;
    }
    if let Some(p) = ents.player(id) {
        return p.survival.silent;
    }
    ents.extra(id).is_some_and(|x| x.silent)
}

/// `Entity.setSilent` of an entity without a field of its own; whether it is one.
pub fn set_silent(ents: &mut Entities, id: EntityId, on: bool) -> bool {
    let here = extra_state(ents, id);
    if here {
        change(ents, id, |x| x.silent = on);
    }
    here
}

/// `Entity.getTicksFrozen`.
pub fn ticks_frozen(ents: &Entities, id: EntityId) -> i32 {
    if let Some(m) = ents.mob(id) {
        return m.ticks_frozen;
    }
    if let Some(p) = ents.player(id) {
        return p.survival.ticks_frozen;
    }
    ents.extra(id).map_or(0, |x| x.ticks_frozen)
}

/// `Entity.setTicksFrozen` of an entity without a field of its own; whether it is one.
pub fn set_ticks_frozen(ents: &mut Entities, id: EntityId, ticks: i32) -> bool {
    let here = extra_state(ents, id);
    if here {
        change(ents, id, |x| x.ticks_frozen = ticks);
    }
    here
}

/// `Entity.setInvulnerable` of an entity that is no mob, player or decoration (an end crystal
/// keeps it in its own data, the others as their flag); whether it is one.
pub fn set_invulnerable(ents: &mut Entities, id: EntityId, on: bool) -> bool {
    if !extra_state(ents, id) {
        return false;
    }
    if let Some(SpecialData::EndCrystal(c)) = ents.special_mut(id) {
        c.invulnerable = on;
        return true;
    }
    let Some(mut e) = ents.store.get_mut(id) else {
        return false;
    };
    e.set_flags(EntityFlags::INVULNERABLE, on);
    true
}

/// `Entity.fallDistance` of a projectile or another entity that is no mob, player, item,
/// vehicle or decoration; `None` for those.
pub fn fall_distance(ents: &Entities, id: EntityId) -> Option<f64> {
    if extra_fall(ents, id) {
        return Some(ents.extra(id).map_or(0.0, |x| x.fall_distance));
    }
    if let Some(d) = ents.missile(id) {
        return Some(d.fall_distance);
    }
    if let Some(SpecialData::ThrownPotion(p)) = ents.special(id) {
        return Some(p.fall_distance);
    }
    if let Some(f) = ents.falling_block(id) {
        return Some(f.fall_distance);
    }
    if let Some(t) = ents.primed_tnt(id) {
        return Some(t.fall_distance);
    }
    ents.experience_orb(id).map(|o| o.fall_distance)
}

/// Sets [`fall_distance`]; whether the entity is one of those.
pub fn set_fall_distance(ents: &mut Entities, id: EntityId, distance: f64) -> bool {
    if extra_fall(ents, id) {
        change(ents, id, |x| x.fall_distance = distance);
        return true;
    }
    if let Some(d) = ents.missile_mut(id) {
        d.fall_distance = distance;
    } else if let Some(SpecialData::ThrownPotion(p)) = ents.special_mut(id) {
        p.fall_distance = distance;
    } else if let Some(f) = ents.falling_block_mut(id) {
        f.fall_distance = distance;
    } else if let Some(t) = ents.primed_tnt_mut(id) {
        t.fall_distance = distance;
    } else if let Some(o) = ents.experience_orb_mut(id) {
        o.fall_distance = distance;
    } else {
        return false;
    }
    true
}

/// `Entity.tickCount` of a projectile or another entity that is no mob, player, item, vehicle
/// or decoration; `None` for those.
pub fn ticks_lived(ents: &Entities, id: EntityId) -> Option<i32> {
    if let Some(a) = ents.arrow(id) {
        return Some(a.tick_count);
    }
    if let Some(d) = ents.missile(id) {
        return Some(d.tick_count);
    }
    if let Some(s) = ents.special(id) {
        return Some(match s {
            SpecialData::WitherSkull(s) => s.tick_count,
            SpecialData::EndCrystal(c) => c.time,
            SpecialData::DragonFireball(f) => f.tick_count,
            SpecialData::ThrownPotion(p) => p.tick_count,
            SpecialData::OminousItemSpawner(o) => o.tick_count,
        });
    }
    if let Some(f) = ents.falling_block(id) {
        return Some(f.time);
    }
    if let Some(t) = ents.primed_tnt(id) {
        return Some(t.tick_count.cast_signed());
    }
    if let Some(c) = ents.cloud(id) {
        return Some(c.age);
    }
    if let Some(o) = ents.experience_orb(id) {
        return Some(o.tick_count.cast_signed());
    }
    if let Some(b) = ents.bolt(id) {
        return Some(b.tick_count);
    }
    ents.knot(id).map(|k| k.tick_count)
}

/// Sets [`ticks_lived`] as `CraftEntity.setTicksLived` does: an arrow or a trident in the
/// ground despawns by the new age too, a falling block falls that long. Whether the entity is one of those.
pub fn set_ticks_lived(ents: &mut Entities, id: EntityId, ticks: i32) -> bool {
    if let Some(a) = ents.arrow_mut(id) {
        a.tick_count = ticks;
        a.life = ticks;
    } else if let Some(d) = ents.missile_mut(id) {
        d.tick_count = ticks;
        if d.kind == MissileKind::Trident {
            // Its `life` (`AbstractArrow`).
            d.ints[0] = ticks;
        }
    } else if let Some(s) = ents.special_mut(id) {
        match s {
            SpecialData::WitherSkull(s) => s.tick_count = ticks,
            SpecialData::EndCrystal(c) => c.time = ticks,
            SpecialData::DragonFireball(f) => f.tick_count = ticks,
            SpecialData::ThrownPotion(p) => p.tick_count = ticks,
            SpecialData::OminousItemSpawner(o) => o.tick_count = ticks,
        }
    } else if let Some(f) = ents.falling_block_mut(id) {
        f.time = ticks;
    } else if let Some(t) = ents.primed_tnt_mut(id) {
        t.tick_count = ticks.cast_unsigned();
    } else if let Some(c) = ents.cloud_mut(id) {
        c.age = ticks;
    } else if let Some(o) = ents.experience_orb_mut(id) {
        o.tick_count = ticks.cast_unsigned();
    } else if let Some(b) = ents.bolt_mut(id) {
        b.tick_count = ticks;
    } else if let Some(k) = ents.knot_mut(id) {
        k.tick_count = ticks;
    } else {
        return false;
    }
    true
}
