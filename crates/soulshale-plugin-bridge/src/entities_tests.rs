use super::*;

#[test]
fn spawn_event_lends_persistent_data_only_for_the_new_entity() {
    use soulshale_game::entities::PERSISTENT_DATA;
    use soulshale_game::hooks::{Event, EventKind, GameHooks, HookWorld, codes::spawn_reason};

    struct Listener;
    impl GameHooks for Listener {
        fn wants(&self, kind: EventKind) -> bool {
            kind == EventKind::EntitySpawn
        }

        fn event_spawn(&self, world: HookWorld<'_>, event: &mut Event, data: &mut Compound) {
            let stacks = crate::items::Stacks::default();
            let uuid = event.entity;
            let mut view = LevelView::new(world, 0, 0, &stacks).with_entity_data(uuid, data);
            assert!(view.owns(&soulshale_plugin_host::api::Subject::Entity(
                Uuid::from_u128(uuid)
            )));
            assert_eq!(view.persistent_mut(1), Err(Error::wrong_owner()));
            let values = view.persistent_mut(uuid).expect("spawn data");
            assert_eq!(values.remove("test:old"), Some(Tag::Int(7)));
            values.insert("test:origin", Tag::Long(42));
            let expected = Compound::new().with("test:origin", Tag::Long(42));
            assert_eq!(view.persistent(uuid), Ok(Some(&expected)));
            let nbt = entity_ops::entity_nbt(&view, uuid).expect("live NBT");
            assert_eq!(nbt.get(PERSISTENT_DATA), Some(&Tag::Compound(expected)));
            event.cancelled = uuid == 3;
        }
    }

    let mut level = crate::test_level::flat_level();
    let pig = |uuid| {
        parse_snbt(&format!(
            r#"{{id:"{}",Pos:[0.5d,-59.0d,0.5d],BukkitValues:{{"test:old":7}}}}"#,
            names::entity_type::PIG
        ))
        .expect("pig")
        .with("UUID", Tag::uuid(uuid))
    };
    assert!(level.load_entity(pig(1)));
    level.set_hooks(std::sync::Arc::new(Listener));
    let reason = spawn_reason::NATURAL;
    let id = level.add_fresh_entity(pig(2), 0, reason).expect("spawn");
    let saved = level.save_entity(id).expect("saved pig");
    assert_eq!(
        saved.get(PERSISTENT_DATA),
        Some(&Tag::Compound(
            Compound::new().with("test:origin", Tag::Long(42))
        ))
    );
    assert!(level.load_entity(pig(3)));
    let cancelled = level.entities.store.by_uuid(3).expect("pending");
    assert!(!level.with_spawn_world(|ents, world, _| ents.spawned(world, cancelled, reason, 0)));
    assert!(level.entities.store.by_uuid(3).is_none());
    assert!(level.load_entity(pig(3)));
    let replacement = level.entities.store.by_uuid(3).expect("replacement");
    assert_eq!(
        level.entities.persistent_data(replacement),
        Some(&Compound::new().with("test:old", Tag::Int(7)))
    );
}

#[test]
fn quit_listeners_set_the_players_own_data_and_refuse_world_changes() {
    use soulshale_game::hooks::HookWorld;
    use soulshale_game::player::PlayerData;
    use soulshale_world::entity::Rotation;

    let mut level = crate::test_level::flat_level();
    let ids = std::sync::Arc::clone(level.network_ids_arc());
    let id = level.entities.spawn_player(
        &ids,
        1,
        soulshale_base::Vec3::ZERO,
        Rotation::default(),
        PlayerData::placeholder(),
    );
    let stacks = crate::items::Stacks::default();
    let player = Uuid::from_u128(1);
    {
        // AuthMe restores the walking speed in PlayerQuitEvent: saved with the player after it.
        let mut view = LevelView::new(HookWorld::NONE, 0, 0, &stacks);
        view.peers = Some(&mut level);
        let speed = crate::entity_gaps::float(0.3);
        view.set(player, prop::PLAYER_WALK_SPEED, &speed)
            .expect("walk speed");
        let game_mode = crate::entity_gaps::float(1.0);
        assert_eq!(
            view.set(player, prop::PLAYER_GAME_MODE, &game_mode),
            Err(Error::wrong_owner())
        );
    }
    let p = level.entities.player(id).expect("player");
    assert!((p.survival.abilities.walking_speed - 0.3).abs() < f32::EPSILON);
}

#[test]
fn plugin_teleports_a_player_to_an_unloaded_chunk() {
    use soulshale_game::player::PlayerData;

    let mut level = crate::test_level::flat_level();
    let ids = std::sync::Arc::clone(level.network_ids_arc());
    let id = level.entities.spawn_player(
        &ids,
        1,
        soulshale_base::Vec3::ZERO,
        soulshale_world::entity::Rotation::default(),
        PlayerData::placeholder(),
    );
    // Paper's `Player.teleport` succeeds there too; the chunks load around the player after it.
    let to = soulshale_base::Vec3::new(10_000.5, -60.0, 0.5);
    assert!(!level.is_loaded(soulshale_base::BlockPos::containing(to.x, to.y, to.z)));
    assert!(soulshale_command_exec::exec::teleport_local_player(
        &mut level, id, to, 0.0, 0.0, 0, false
    ));
    assert_eq!(level.entities.store.get(id).expect("player").pos(), to);
}

/// A copy's data keeps `finalizeSpawn` away (no second, random chicken of a jockey); a plain
/// spawn with only the UUID and rotation the layer adds is finalized as `/summon` is.
#[test]
fn only_a_spawn_without_data_is_finalized() {
    let parse = |s: &str| soulshale_nbt::snbt::parse_compound(s).expect("snbt");
    assert!(!carries_data(&Compound::new()));
    assert!(!carries_data(&parse(
        "{UUID:[I;1,2,3,4],Rotation:[90.0f,0.0f]}"
    )));
    assert!(carries_data(&parse(
        "{UUID:[I;1,2,3,4],IsBaby:0b,Health:20.0f}"
    )));
}

/// Inside another player's event (a `BlockBreakEvent`'s listener), `ArmorStand.setJumping` keeps
/// the flag as outside events.
#[test]
fn event_listeners_set_a_mob_flag_of_an_armor_stand() {
    use soulshale_game::hooks::HookWorld;

    let mut level = crate::test_level::flat_level();
    let stand = parse_snbt(&format!(
        r#"{{id:"{}",Pos:[0.5d,-59.0d,0.5d]}}"#,
        names::entity_type::ARMOR_STAND
    ))
    .expect("armor stand")
    .with("UUID", Tag::uuid(5));
    assert!(level.load_entity(stand));
    let stacks = crate::items::Stacks::default();
    {
        let mut view = LevelView::new(HookWorld::NONE, 0, 0, &stacks);
        view.peers = Some(&mut level);
        let on = crate::entity_gaps::float(1.0);
        view.set(Uuid::from_u128(5), prop::JUMPING, &on)
            .expect("jumping");
    }
    let id = level.entities.store.by_uuid(5).expect("stand");
    assert!(level.entities.mob(id).expect("a mob").jumping);
}

/// `entities.by_network_id` finds indexed entities (a player) and all others (an item).
#[test]
fn a_network_id_finds_its_entity() {
    use soulshale_base::Vec3;
    use soulshale_game::hooks::HookWorld;
    use soulshale_game::{item::ItemStack, item_entity::ItemData, player::PlayerData};
    use soulshale_world::entity::{NetworkId, Rotation};

    let mut level = crate::test_level::flat_level();
    let ids = std::sync::Arc::clone(level.network_ids_arc());
    let at = Vec3::new(1.5, -60.0, 1.5);
    let data = PlayerData::placeholder();
    let ents = &mut level.entities;
    let player = ents.spawn_player(&ids, 1, at, Rotation::default(), data);
    let player = ents.store.get(player).expect("player").network_id().0;
    let item = ItemData::new(ItemStack::new(1, 1), 0, None, 0);
    ents.spawn_item(None, NetworkId(9000), 2, at, Vec3::ZERO, 0.0, item);
    let stacks = crate::items::Stacks::default();
    let view = LevelView::new(HookWorld::of(&level), 0, 0, &stacks);
    let world = WorldHandle {
        index: 0,
        generation: 0,
    };
    let found = |id| {
        view.by_network_id(world, id)
            .map(soulshale_abi::Uuid::to_u128)
            .ok()
    };
    assert_eq!(found(player), Some(1));
    assert_eq!(found(9000), Some(2));
    assert_eq!(found(9001), None);
}

/// `effects` lists each effect with the ones hidden behind it, and `add_effect` from the last to
/// the first gives them back as they were.
#[test]
fn effects_are_read_with_the_hidden_ones_and_can_be_given_back() {
    use soulshale_abi::entities::effect_flag::{AMBIENT, HIDE_ICON, HIDE_PARTICLES};
    use soulshale_game::hooks::HookWorld;

    let mut level = crate::test_level::flat_level();
    let mut add = |kind: &str, uuid: u128, data: &str| {
        let text = format!(r#"{{id:"{kind}",Pos:[0.5d,-59.0d,0.5d]{data}}}"#);
        let data = parse_snbt(&text)
            .expect("an entity")
            .with("UUID", Tag::uuid(uuid));
        assert!(level.load_entity(data));
    };
    let effects = r#",active_effects:[
        {id:"minecraft:speed",amplifier:2b,duration:100,show_icon:1b,hidden_effect:
            {amplifier:1b,duration:300,show_icon:0b,show_particles:0b,hidden_effect:
                {duration:-1,ambient:1b,show_icon:1b}}},
        {id:"minecraft:glowing",duration:40,show_icon:1b}]"#;
    add(names::entity_type::PIG, 1, effects);
    add(names::entity_type::PIG, 2, "");
    add(names::entity_type::ARROW, 3, "");

    let stacks = crate::items::Stacks::default();
    let read = |level: &soulshale_game::level::Level, uuid| {
        let mut found = Vec::new();
        LevelView::new(HookWorld::of(level), 0, 0, &stacks)
            .effects(Uuid::from_u128(uuid), &mut |e| found.push(*e))
            .map(|()| found)
            .map_err(|e| e.code)
    };
    let plain = |found: &[ActiveEffect]| -> Vec<_> {
        let name = |e: &ActiveEffect| keys::require(e.effect).expect("an effect");
        found
            .iter()
            .map(|e| (name(e), e.duration_ticks, e.amplifier, e.flags, e.hidden))
            .collect()
    };
    let kept = read(&level, 1).expect("a pig");
    let (speed, glowing) = ("minecraft:speed", "minecraft:glowing");
    let expected = [
        (speed, 100, 2, 0, 0),
        (speed, 300, 1, HIDE_PARTICLES | HIDE_ICON, 1),
        (speed, -1, 0, AMBIENT, 2),
        (glowing, 40, 0, 0, 0),
    ];
    assert_eq!(plain(&kept), expected);
    assert_eq!(read(&level, 2).map(|e| e.len()), Ok(0));
    assert_eq!(
        read(&level, 3).err(),
        Some(soulshale_abi::status::INVALID_ARGUMENT)
    );

    let pig = level.entities.store.by_uuid(2).expect("a pig");
    for e in kept.iter().rev() {
        let spec = EffectSpec {
            size: soulshale_abi::size_of::<EffectSpec>(),
            effect: e.effect,
            duration_ticks: e.duration_ticks,
            amplifier: e.amplifier,
            flags: e.flags,
        };
        let effect = entity_effects::effect_instance(&spec).expect("an effect");
        assert!(soulshale_game::effect::add_in_level(
            None, &mut level, pig, effect
        ));
    }
    assert_eq!(plain(&read(&level, 2).expect("a pig")), expected);
    let saved = |uuid| {
        let view = LevelView::new(HookWorld::of(&level), 0, 0, &stacks);
        let data = view.nbt(Uuid::from_u128(uuid)).expect("a pig");
        let data = parse_snbt(&data).expect("its data");
        data.get("active_effects").cloned()
    };
    assert!(saved(1).is_some());
    assert_eq!(saved(1), saved(2), "both are saved alike");
}

/// `get` and `get_many` tag every property as the SDK's getter types it: what a getter reads as
/// a flag is no number, and no number is a flag.
#[test]
fn flags_are_tagged_as_the_getters_type_them() {
    let getters = include_str!("../../soulshale-plugin/src/props/entity.rs");
    let codes = include_str!("../../soulshale-abi/src/entities.rs");
    let code = |name: &str| {
        let line = |l: &&str| {
            l.trim()
                .strip_prefix(name)?
                .strip_prefix(" = ")?
                .strip_suffix(',')?
                .parse()
                .ok()
        };
        codes.lines().find_map(|l| line(&l)).expect(name)
    };
    let props: Vec<(&str, &str, u32)> = (getters.lines())
        .filter_map(|l| l.trim().strip_prefix("get "))
        .filter_map(|l| l.split_once(": ")?.1.split_once(" = prop::"))
        .map(|(kind, name)| {
            (
                name.trim_end_matches(';'),
                kind,
                code(name.trim_end_matches(';')),
            )
        })
        // -1 leaves it to the game, which a flag cannot say.
        .filter(|&(name, ..)| name != "INCENDIARY")
        .collect();
    let codes: Vec<u32> = props.iter().map(|&(.., p)| p).collect();
    let mut level = crate::test_level::flat_level();
    let mut silent: Vec<&str> = (props.iter())
        .filter(|&&(_, kind, _)| kind == "bool")
        .map(|&(name, ..)| name)
        .collect();
    assert!(silent.len() > 70, "{} flags", silent.len());
    for (uuid, kind) in (1..).zip(ENTITY_TYPES.iter()) {
        let tag = parse_snbt(&format!(
            "{{id:\"{}\",Pos:[0.5d,-50.0d,0.5d],Item:{{id:\"minecraft:stone\",count:1}}}}",
            kind.name
        ))
        .expect("entity")
        .with("UUID", Tag::uuid(uuid));
        // Players and fishing hooks are not loaded from data.
        if !level.load_entity(tag) || level.entities.store.by_uuid(uuid).is_none() {
            continue;
        }
        let stacks = crate::items::Stacks::default();
        let view = LevelView::new(soulshale_game::hooks::HookWorld::of(&level), 0, 0, &stacks);
        let mut values = vec![tagged(prop::HEALTH, 0.0); codes.len()];
        get_many(&view, Uuid::from_u128(uuid), &codes, &mut values).expect(kind.name);
        for (&(name, getter, _), value) in props.iter().zip(&values) {
            if value.tag == value_tag::NONE {
                continue;
            }
            let (is, wanted) = (value.tag == value_tag::BOOL, getter == "bool");
            assert_eq!(is, wanted, "{name} of {} is a flag", kind.name);
            if matches!(name, "SPELL" | "ANGER_END") {
                assert_eq!(value.tag, value_tag::INT, "{name} is a whole number");
            }
            silent.retain(|&n| n != name);
        }
    }
    // Of entities that are not loaded from data: NPCs, lightning and fishing hooks.
    silent.retain(|n| {
        !["NPC_", "LIGHTNING_", "HOOK_"]
            .iter()
            .any(|of| n.starts_with(of))
    });
    assert!(silent.is_empty(), "never answered: {silent:?}");
}

/// A fall distance below 0 spares a mob that much of its next fall, and is saved.
#[test]
fn a_fall_distance_below_zero_is_kept() {
    let mut level = crate::test_level::flat_level();
    let pig = parse_snbt(r#"{id:"minecraft:pig",Pos:[0.5d,-50.0d,0.5d]}"#).expect("pig");
    assert!(level.load_entity(pig.with("UUID", Tag::uuid(1))));
    let id = level.entities.store.by_uuid(1).expect("a pig");
    let seeds = level.seeds.clone();
    let set = entity_props::set_stored(
        &mut level.entities,
        &seeds,
        None,
        id,
        prop::FALL_DISTANCE,
        -7.5,
    );
    assert_eq!(set, Some(Ok(())));
    let saved = level.save_entity(id).expect("saved");
    assert_eq!(saved.get("fall_distance"), Some(&Tag::Double(-7.5)));
    assert!(level.load_entity(saved.with("UUID", Tag::uuid(2))));
    let again = level.entities.store.by_uuid(2).expect("loaded");
    let kept = level.entities.mob(again).expect("a pig").fall_distance;
    assert!((kept + 7.5).abs() < f64::EPSILON, "{kept}");
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(number(&tagged(prop::FALL_DISTANCE, value)).is_err());
    }
}
