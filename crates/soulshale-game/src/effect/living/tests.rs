//! Unit tests of the effects on living entities.
use super::*;

/// `InfestedMobEffect.spawnSilverfish`: each silverfish comes with its hurt sound (S-12 of
/// #272).
#[test]
fn infested_silverfish_play_their_hurt_sound() {
    let seeds = &crate::seeds::Seeds::default();
    let mut fx = ActiveEffects::default();
    fx.force_add(crate::effect::EffectInstance::new(
        MobEffect::INFESTED,
        100,
        0,
    ));
    let mut out = Vec::new();
    // A seed whose first float is at most 0.1 (the 10 % chance).
    let seed = (0..10_000_i64)
        .find(|&s| LegacyRandom::new(s).next_float() <= 0.1)
        .unwrap_or(0);
    let mut random = LegacyRandom::new(seed);
    let mut level_random = LegacyRandom::new(1);
    on_hurt(
        seeds,
        &fx,
        &mut random,
        &mut level_random,
        Vec3::ZERO,
        1.8,
        Vec3::new(0.0, 0.0, 1.0),
        &mut out,
    );
    let spawned = out
        .iter()
        .filter(|e| matches!(e, Effect::SpawnMob { .. }))
        .count();
    let sounds = out
        .iter()
        .filter(|e| matches!(e, Effect::Nearby { .. }))
        .count();
    assert!(spawned >= 1);
    assert_eq!(spawned, sounds);
}

/// Notes the effects that end; `cancel` cancels each end.
struct Ends {
    seen: std::sync::Mutex<Vec<(u32, bool)>>,
    cancel: bool,
}

impl crate::hooks::GameHooks for Ends {
    fn wants(&self, kind: crate::hooks::EventKind) -> bool {
        kind == crate::hooks::EventKind::EntityPotionEffect
    }

    fn event(&self, world: crate::hooks::HookWorld<'_>, event: &mut crate::hooks::Event) {
        let entities = world.entities.expect("the entities");
        let mob = entities.store.by_uuid(event.entity).expect("the mob");
        let active = entities.mob(mob).is_some_and(|m| !m.effects.is_empty());
        assert_eq!((event.flags >> 12) & 0xF, active::effect_action::CLEARED);
        self.seen.lock().unwrap().push((event.cause, active));
        event.cancelled = self.cancel;
    }
}

/// `remove(DISCARDED)` → `triggerOnDeathMobEffects`: Paper clears the effects of a removed mob
/// one event each, and a cancelled one keeps nothing.
#[test]
fn a_removed_mob_ends_its_effects_with_an_event_each() {
    for cancel in [false, true] {
        let mut level = crate::level::tests::flat_level();
        let data = soulshale_nbt::snbt::parse_compound(
            "{id:\"minecraft:pig\",Pos:[4.5d,-60d,4.5d],active_effects:[\
             {id:\"minecraft:speed\",duration:600},{id:\"minecraft:strength\",duration:600}]}",
        )
        .unwrap()
        .with("UUID", soulshale_nbt::Tag::uuid(7));
        assert!(level.load_entity(data));
        let id = level.entities.store.by_uuid(7).unwrap();
        let hooks = std::sync::Arc::new(Ends {
            seen: std::sync::Mutex::default(),
            cancel,
        });
        level.set_hooks(hooks.clone());
        // Held, its data stays readable after the removal, as in an event about it.
        level.entities.hold(id);
        assert!(level.remove_by_plugin(id));
        let death = (active::effect_cause::DEATH, true);
        assert_eq!(*hooks.seen.lock().unwrap(), [death, death]);
        assert!(level.entities.mob(id).unwrap().effects.is_empty());
        assert!(level.entities.release_held(id));
        assert!(!level.entities.store.contains(id));
    }
}
