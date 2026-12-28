//! The `Entity` fields plugins read and set on projectiles and the other entities that are no
//! mob, player or decoration: `getTicksLived`, `getFallDistance`, `getFreezeTicks`, `isSilent`
//! and `isInvulnerable` ([`soulshale_game::entity_fields`]).

use soulshale_abi::entities::prop as p;
use soulshale_game::entities::Entities;
use soulshale_game::entity_fields as fields;
use soulshale_world::entity::EntityId;

use super::player_props::whole;

type Result<T> = std::result::Result<T, i32>;

/// Whether the entity keeps these fields in its own data.
fn has_own(entities: &Entities, id: EntityId) -> bool {
    entities.mob(id).is_some() || entities.player(id).is_some() || entities.decor(id).is_some()
}

/// One of these fields; `None` for another property or an entity that keeps it elsewhere.
pub(super) fn get(entities: &Entities, id: EntityId, prop: u32) -> Option<f64> {
    if has_own(entities, id) {
        return None;
    }
    match prop {
        p::TICKS_LIVED => fields::ticks_lived(entities, id).map(f64::from),
        p::FALL_DISTANCE => fields::fall_distance(entities, id),
        p::FREEZE_TICKS => Some(f64::from(fields::ticks_frozen(entities, id))),
        p::SILENT => Some(f64::from(u8::from(fields::silent(entities, id)))),
        _ => None,
    }
}

/// Sets one of these fields; `None` as [`get`].
pub(super) fn set(
    entities: &mut Entities,
    id: EntityId,
    prop: u32,
    value: f64,
) -> Option<Result<()>> {
    if has_own(entities, id) {
        return None;
    }
    let done = match prop {
        p::TICKS_LIVED => {
            whole(value, 0..=i32::MAX).map(|v| fields::set_ticks_lived(entities, id, v))
        }
        p::FALL_DISTANCE => Ok(fields::set_fall_distance(entities, id, value)),
        p::FREEZE_TICKS => {
            whole(value, 0..=i32::MAX).map(|v| fields::set_ticks_frozen(entities, id, v))
        }
        p::SILENT => whole(value, 0..=1).map(|v| fields::set_silent(entities, id, v == 1)),
        p::INVULNERABLE => {
            whole(value, 0..=1).map(|v| fields::set_invulnerable(entities, id, v == 1))
        }
        _ => return None,
    };
    match done {
        Ok(true) => Some(Ok(())),
        Ok(false) => None,
        Err(e) => Some(Err(e)),
    }
}

/// Every projectile and object answers and keeps the fields every `Entity` has, its name too, and
/// saves what Vanilla saves of them.
#[test]
fn projectiles_keep_the_fields_of_every_entity() {
    use soulshale_game::hooks::HookWorld;
    use soulshale_nbt::Tag;
    use soulshale_world::entity::EntityFlags;

    let stacks = crate::items::Stacks::default();
    let mut level = crate::test_level::flat_level();
    let kinds = [
        "arrow",
        "spectral_arrow",
        "trident",
        "snowball",
        "ice_ball",
        "egg",
        "ender_pearl",
        "experience_bottle",
        "eye_of_ender",
        "firework_rocket",
        "splash_potion",
        "lingering_potion",
        "fireball",
        "small_fireball",
        "dragon_fireball",
        "wither_skull",
        "shulker_bullet",
        "llama_spit",
        "wind_charge",
        "breeze_wind_charge",
        "evoker_fangs",
        "end_crystal",
        "falling_block",
        "tnt",
        "area_effect_cloud",
        "experience_orb",
    ];
    for (uuid, kind) in (1..).zip(kinds) {
        let tag = crate::entities::parse_snbt(&format!(
            "{{id:\"minecraft:{kind}\",Pos:[0.5d,-50.0d,0.5d]}}"
        ))
        .expect("entity")
        .with("UUID", Tag::uuid(uuid));
        assert!(level.load_entity(tag), "{kind}");
        let id = level.entities.store.by_uuid(uuid).expect("spawned");
        let fields = [
            (p::TICKS_LIVED, 7.0),
            (p::FALL_DISTANCE, -2.5),
            (p::FREEZE_TICKS, 9.0),
            (p::SILENT, 1.0),
            (p::INVULNERABLE, 1.0),
        ];
        for (prop, value) in fields {
            let view = crate::LevelView::new(HookWorld::of(&level), 0, 0, &stacks);
            let fresh = crate::entity_props::entity_get(&view, uuid, prop);
            assert_eq!(fresh, Ok(0.0), "{kind} {prop}");
            let seeds = level.seeds.clone();
            let set =
                crate::entity_props::set_stored(&mut level.entities, &seeds, None, id, prop, value);
            assert_eq!(set, Some(Ok(())), "{kind} {prop}");
            let view = crate::LevelView::new(HookWorld::of(&level), 0, 0, &stacks);
            let now = crate::entity_props::entity_get(&view, uuid, prop);
            assert_eq!(now, Ok(value), "{kind} {prop}");
        }
        level.entities.store.clear_sync_flags();
        let name = soulshale_plugin_host::Text::Plain("Named");
        crate::entity_props::set_name_of(&mut level.entities, id, Some(name)).expect("name");
        let view = crate::LevelView::new(HookWorld::of(&level), 0, 0, &stacks);
        let shown = crate::entity_props::entity_name(&view, uuid).expect("entity");
        assert!(shown.is_some_and(|n| n.contains("Named")), "{kind}");
        // Its viewers get the name.
        let flags = level.entities.store.get(id).expect("live").flags();
        assert!(flags.contains(EntityFlags::DATA_DIRTY), "{kind}");
        let sent = soulshale_game::player::all_entity_data(&level.entities, id).expect("data");
        assert!(sent.windows(5).any(|w| w == b"Named"), "{kind}");
        // Saved and loaded again.
        let saved = level.save_entity(id).expect("saved");
        assert_eq!(
            saved.get("CustomName").and_then(Tag::as_str),
            Some("Named"),
            "{kind}"
        );
        assert!(saved.get_bool_or("Silent", false), "{kind}");
        assert!(level.load_entity(saved.with("UUID", Tag::uuid(uuid + 1000))));
        let again = level.entities.store.by_uuid(uuid + 1000).expect("loaded");
        assert!(
            fields::custom_name(&level.entities, again).is_some(),
            "{kind}"
        );
        assert_eq!(fields::ticks_frozen(&level.entities, again), 9, "{kind}");
        // And taken off.
        crate::entity_props::set_name_of(&mut level.entities, id, None).expect("no name");
        let saved = level.save_entity(id).expect("saved");
        assert!(saved.get("CustomName").is_none(), "{kind}");
    }
}
