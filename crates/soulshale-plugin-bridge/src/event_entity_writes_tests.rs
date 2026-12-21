//! Writes of handlers of an event that lends the world's entities
//! ([`GameHooks::event_entities`](soulshale_game::hooks::GameHooks::event_entities)), such as a
//! player's interaction with an entity: they apply at once, as on Paper.

use soulshale_abi::{Uuid, Vec3};
use soulshale_data::names;
use soulshale_game::hooks::HookWorld;
use soulshale_nbt::Tag;
use soulshale_plugin_host::api::{EntitiesWrite, Owned, Subject};

use crate::LevelView;
use crate::entities::{PersistentData, parse_snbt};

#[test]
fn interact_listeners_move_tag_and_remove_the_clicked_entity() {
    let mut level = crate::test_level::flat_level();
    let pig = parse_snbt(&format!(
        r#"{{id:"{}",Pos:[0.5d,-59.0d,0.5d]}}"#,
        names::entity_type::PIG
    ))
    .expect("pig")
    .with("UUID", Tag::uuid(7));
    assert!(level.load_entity(pig));
    let id = level.entities.store.by_uuid(7).expect("pig");
    let stacks = crate::items::Stacks::default();
    let pig = Uuid::from_u128(7);
    {
        let mut view = LevelView::new(HookWorld::NONE, 0, 0, &stacks);
        view.lent_entities = Some(&mut level.entities);
        assert!(view.owns(&Subject::Entity(pig)));
        // Villager In A Bucket stops the mob before it stores it in the bucket.
        view.set_velocity(
            pig,
            Vec3 {
                x: 0.0,
                y: 0.5,
                z: 0.0,
            },
        )
        .expect("velocity");
        // CoreProtect tags the entity a player used.
        view.persistent_mut(7)
            .expect("persistent data")
            .insert("test:used", Tag::Int(1));
    }
    assert_eq!(
        level.entities.store.get(id).map(|e| e.velocity().y),
        Some(0.5)
    );
    assert_eq!(
        level
            .entities
            .persistent_data(id)
            .and_then(|d| d.get("test:used")),
        Some(&Tag::Int(1))
    );
    {
        // ClickMobs turns the clicked mob into an item.
        let mut view = LevelView::new(HookWorld::NONE, 0, 0, &stacks);
        view.lent_entities = Some(&mut level.entities);
        view.remove(pig).expect("remove");
    }
    assert!(level.entities.store.get(id).is_none());
}

/// A dying villager's offers are read from the entities its death event lends next to the
/// level (a block logger reads them in `EntityDeathEvent`), not from the level they are out of.
#[test]
fn merchant_offers_read_from_the_lent_entities() {
    use soulshale_abi::inventories::{Holder, holder};
    use soulshale_plugin_host::api::InventoriesRead;

    let mut level = crate::test_level::flat_level();
    let villager = parse_snbt(&format!(
        r#"{{id:"{}",Pos:[0.5d,-59.0d,0.5d]}}"#,
        names::entity_type::VILLAGER
    ))
    .expect("villager")
    .with("UUID", Tag::uuid(9));
    assert!(level.load_entity(villager));
    let stacks = crate::items::Stacks::default();
    let merchant = Holder {
        size: soulshale_abi::size_of::<Holder>(),
        kind: holder::ENTITY,
        entity: Uuid::from_u128(9),
        pos: soulshale_abi::BlockPos { x: 0, y: 0, z: 0 },
        world: soulshale_abi::WorldHandle {
            index: 0,
            generation: 0,
        },
        container: 0,
    };
    let mut ents = level.lend_entities();
    {
        let mut view = LevelView::new(
            HookWorld {
                level: Some(&level),
                ..HookWorld::NONE
            },
            0,
            0,
            &stacks,
        );
        view.lent_entities = Some(&mut ents);
        let mut offers = 0;
        view.offers(&merchant, &mut |_| offers += 1)
            .expect("offers of the lent villager");
        assert_eq!(offers, 0);
    }
    level.return_entities(ents);
}

/// Villager In A Bucket forgets the clicked villager's home (`setMemory(..., null)`) in its
/// `PlayerInteractAtEntityEvent`: written as outside events, not refused as a number.
#[test]
fn interact_listeners_forget_a_memory_of_the_clicked_villager() {
    use soulshale_abi::entities::prop;
    use soulshale_abi::value_tag;
    use soulshale_game::mob::MemoryType;
    use soulshale_plugin_host::api::keys;

    let mut level = crate::test_level::flat_level();
    let villager = parse_snbt(&format!(
        r#"{{id:"{}",Pos:[0.5d,-59.0d,0.5d],Brain:{{memories:{{"minecraft:home":{{value:{{dimension:"minecraft:overworld",pos:[I;1,-60,2]}}}}}}}}}}"#,
        names::entity_type::VILLAGER
    ))
    .expect("villager")
    .with("UUID", Tag::uuid(11));
    assert!(level.load_entity(villager));
    let id = level.entities.store.by_uuid(11).expect("villager");
    let has_home = |level: &soulshale_game::level::Level| {
        level
            .entities
            .mob(id)
            .and_then(|m| m.brain.as_deref())
            .is_some_and(|b| b.has(MemoryType::Home))
    };
    assert!(has_home(&level));
    let stacks = crate::items::Stacks::default();
    {
        let mut view = LevelView::new(HookWorld::NONE, 0, 0, &stacks);
        view.lent_entities = Some(&mut level.entities);
        let mut home = super::entity_gaps::float(0.0);
        home.tag = value_tag::KEY;
        home.key = keys::intern("minecraft:home").expect("key");
        view.set(Uuid::from_u128(11), prop::FORGET_MEMORY, &home)
            .expect("forget home");
    }
    assert!(!has_home(&level));
}
