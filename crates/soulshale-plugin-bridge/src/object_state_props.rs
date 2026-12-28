//! The entity properties of entities 1.12 that belong to no mob: a thrown trident's loyalty and
//! glint, a lightning bolt's flashes, life and whether it only shows, the entity a firework
//! rocket is attached to (attaching and detaching it), what a shulker bullet flies to, who
//! lit a TNT or shot a projectile, and what holds a leash.

use soulshale_abi::Value;
use soulshale_abi::entities::prop;
use soulshale_abi::status;
use soulshale_game::entities::Entities;
use soulshale_game::mob::{Kind, LeashRef, MissileData, MissileKind, SpecialData, cubes_lighter};
use soulshale_world::entity::EntityId;

use super::entity_gaps::{boolean, flag, int, uuid, uuid_of, whole};
use super::player_props::any_entity;
use super::{PluginWorld, ReadWorld};

type Result<T> = std::result::Result<T, i32>;

fn ours(p: u32) -> bool {
    (prop::TRIDENT_LOYALTY..=prop::FIREWORK_ATTACHED).contains(&p)
        || matches!(p, prop::BULLET_TARGET | prop::OWNER | prop::LEASH_HOLDER)
}

/// The UUID of who lit a primed TNT or a sulfur cube's, or shot or threw a projectile (0: nobody
/// or not known); `None` for other entities.
fn owner(ents: &Entities, id: EntityId) -> Option<u128> {
    let (owner, known) = if let Some(t) = ents.primed_tnt(id) {
        (t.owner, None)
    } else if let Some(a) = ents.arrow(id) {
        (a.owner, a.owner_uuid)
    } else if let Some(m) = ents.missile(id) {
        (m.owner, m.owner_uuid)
    } else if let Some(m) = ents.mob(id).filter(|m| m.kind == Kind::SulfurCube) {
        (None, Some(cubes_lighter(m)))
    } else {
        match ents.special(id)? {
            SpecialData::WitherSkull(s) => (s.owner, s.owner_uuid),
            SpecialData::DragonFireball(f) => (f.owner, f.owner_uuid),
            SpecialData::ThrownPotion(p) => (p.owner, None),
            SpecialData::EndCrystal(_) | SpecialData::OminousItemSpawner(_) => return None,
        }
    };
    let there = owner.and_then(|o| ents.store.get(o)).map(|e| e.uuid());
    Some(there.or(known).unwrap_or(0))
}

/// The UUID of what holds a mob or boat on a leash (0: nothing); `None` for other entities. One
/// that was just loaded has the UUID it was saved with until its tick finds the holder; a knot is
/// saved by its place and has none yet.
fn leash_holder(ents: &Entities, id: EntityId) -> Option<u128> {
    let saved = match ents.mob(id) {
        Some(mob) => mob.pending_leash,
        None => ents.boat(id)?.pending_leash,
    };
    let holder = ents.leash_holder(id).and_then(|h| ents.store.get(h));
    Some(match (holder, saved) {
        (Some(holder), _) => holder.uuid(),
        (None, Some(LeashRef::Entity(uuid))) => uuid,
        (None, Some(LeashRef::Knot(_)) | None) => 0,
    })
}

fn missile(ents: &Entities, id: EntityId, kind: MissileKind) -> Result<&MissileData> {
    ents.missile(id)
        .filter(|d| d.kind == kind)
        .ok_or(status::INVALID_ARGUMENT)
}

/// One of this module's properties, `None` for the others.
pub(super) fn get(w: &impl ReadWorld, entity: u128, p: u32) -> Option<Result<Value>> {
    ours(p).then(|| read(w.entities()?, entity, p))
}

fn read(ents: &Entities, entity: u128, p: u32) -> Result<Value> {
    let id = any_entity(ents, entity)?;
    Ok(match p {
        prop::TRIDENT_LOYALTY => int(i64::from(missile(ents, id, MissileKind::Trident)?.ints[3])),
        prop::TRIDENT_GLINT => flag(missile(ents, id, MissileKind::Trident)?.foil),
        prop::BULLET_TARGET => {
            let d = missile(ents, id, MissileKind::ShulkerBullet)?;
            uuid(d.target_uuid.unwrap_or(0))
        }
        prop::OWNER => uuid(owner(ents, id).ok_or(status::INVALID_ARGUMENT)?),
        prop::LEASH_HOLDER => uuid(leash_holder(ents, id).ok_or(status::INVALID_ARGUMENT)?),
        prop::FIREWORK_ATTACHED => {
            uuid_of(ents, missile(ents, id, MissileKind::FireworkRocket)?.target)
        }
        _ => {
            let b = ents.bolt(id).ok_or(status::INVALID_ARGUMENT)?;
            match p {
                prop::LIGHTNING_FLASHES => int(i64::from(b.flashes)),
                prop::LIGHTNING_LIFE => int(i64::from(b.life)),
                _ => flag(b.visual_only),
            }
        }
    })
}

/// Whether `p` is one of this module's properties that need the blocks around the entity.
pub(super) fn needs_level(p: u32) -> bool {
    p == prop::BULLET_TARGET
}

/// Sets one of this module's properties that need the level, `None` for the others.
pub(super) fn set_in_level(
    w: &mut PluginWorld<'_>,
    entity: u128,
    p: u32,
    v: &Value,
) -> Option<Result<()>> {
    needs_level(p).then(|| {
        let ents = w.0.entities();
        let id = any_entity(ents, entity)?;
        missile(ents, id, MissileKind::ShulkerBullet)?;
        if v.tag != soulshale_abi::value_tag::UUID {
            return Err(status::INVALID_ARGUMENT);
        }
        let target = (!v.uuid.is_nil())
            .then(|| {
                ents.store
                    .by_uuid(v.uuid.to_u128())
                    .ok_or(status::NOT_FOUND)
            })
            .transpose()?;
        let dimension = w.0.dimension().to_owned();
        let (level, frame) = w.0.level_and_frame();
        frame.with_entities(level, &dimension, |level, ents, _, _| {
            soulshale_game::mob::aim_bullet(level, ents, id, target);
        });
        Ok(())
    })
}

/// Sets one of this module's properties, `None` for the others.
pub(super) fn set(ents: &mut Entities, entity: u128, p: u32, v: &Value) -> Option<Result<()>> {
    (ours(p) && !needs_level(p)).then(|| write(ents, entity, p, v))
}

fn write(ents: &mut Entities, entity: u128, p: u32, v: &Value) -> Result<()> {
    let id = any_entity(ents, entity)?;
    match p {
        prop::TRIDENT_LOYALTY | prop::TRIDENT_GLINT => {
            missile(ents, id, MissileKind::Trident)?;
            let d = ents.missile_mut(id).ok_or(status::NOT_FOUND)?;
            if p == prop::TRIDENT_LOYALTY {
                let n = whole(v)?;
                if !(0..=127).contains(&n) {
                    return Err(status::INVALID_ARGUMENT);
                }
                d.ints[3] = n;
            } else {
                d.foil = boolean(v)?;
            }
            let mut e = ents.store.get_mut(id).ok_or(status::NOT_FOUND)?;
            e.mark_data_dirty();
        }
        prop::LIGHTNING_FLASHES | prop::LIGHTNING_LIFE => {
            let n = whole(v)?;
            if n < 0 {
                return Err(status::INVALID_ARGUMENT);
            }
            let b = ents.bolt_mut(id).ok_or(status::INVALID_ARGUMENT)?;
            if p == prop::LIGHTNING_FLASHES {
                b.flashes = n;
            } else {
                b.life = n;
            }
        }
        prop::FIREWORK_ATTACHED => {
            if v.tag != soulshale_abi::value_tag::UUID {
                return Err(status::INVALID_ARGUMENT);
            }
            let done = if v.uuid.is_nil() {
                soulshale_game::firework::detach(ents, id)
            } else {
                let to = ents
                    .store
                    .by_uuid(v.uuid.to_u128())
                    .ok_or(status::NOT_FOUND)?;
                if ents.mob(to).is_none() && ents.player(to).is_none() {
                    return Err(status::INVALID_ARGUMENT);
                }
                soulshale_game::firework::attach(ents, id, to)
            };
            if !done {
                return Err(status::INVALID_ARGUMENT);
            }
        }
        _ => return Err(status::INVALID_ARGUMENT),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use soulshale_abi::Uuid;
    use soulshale_data::names;
    use soulshale_game::hooks::HookWorld;
    use soulshale_nbt::{Compound, Tag, snbt::parse_compound};
    use soulshale_plugin_host::api::EntitiesRead;

    use super::*;
    use crate::LevelView;

    /// `LEASH_HOLDER` names what holds a mob: an entity, a holder that was saved and is not found yet,
    /// nothing. Entities no leash holds are refused, and so is a write.
    #[test]
    fn the_holder_of_a_leash_is_a_property() {
        let mut level = crate::test_level::flat_level();
        let mut add = |kind: &str, uuid: u128, leash: Option<u128>| {
            let mut data = parse_compound(&format!(r#"{{id:"{kind}",Pos:[0.5d,-59.0d,0.5d]}}"#))
                .expect("an entity")
                .with("UUID", Tag::uuid(uuid));
            if let Some(holder) = leash {
                data.insert(
                    "leash",
                    Tag::Compound(Compound::new().with("UUID", Tag::uuid(holder))),
                );
            }
            assert!(level.load_entity(data));
        };
        add(names::entity_type::PIG, 1, None);
        add(names::entity_type::PIG, 2, None);
        add(names::entity_type::PIG, 3, Some(77));
        add(names::entity_type::OAK_BOAT, 4, None);
        add(names::entity_type::ARROW, 5, None);
        let id = |level: &soulshale_game::level::Level, uuid| {
            level.entities.store.by_uuid(uuid).expect("the entity")
        };
        let (led, holder) = (id(&level, 1), id(&level, 2));
        level.entities.set_leash(led, holder);

        let stacks = crate::items::Stacks::default();
        let holder_of = |level: &soulshale_game::level::Level, uuid| {
            LevelView::new(HookWorld::of(level), 0, 0, &stacks)
                .get(Uuid::from_u128(uuid), prop::LEASH_HOLDER)
                .map(|v| v.uuid.to_u128())
                .map_err(|e| e.code)
        };
        assert_eq!(holder_of(&level, 1), Ok(2));
        assert_eq!(holder_of(&level, 2), Ok(0));
        assert_eq!(holder_of(&level, 3), Ok(77));
        assert_eq!(holder_of(&level, 4), Ok(0));
        assert_eq!(holder_of(&level, 5), Err(status::INVALID_ARGUMENT));
        let nobody = uuid(0);
        let refused = set(&mut level.entities, 1, prop::LEASH_HOLDER, &nobody);
        assert_eq!(refused, Some(Err(status::INVALID_ARGUMENT)));
        level.entities.remove_leash(led);
        assert_eq!(holder_of(&level, 1), Ok(0));
    }
}
