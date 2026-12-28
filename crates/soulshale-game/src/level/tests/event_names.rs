//! Who and what the plugins' events of pushes, primed TNT, transformations, places and moves
//! name, and what a cancelled or changed one leaves.

use super::*;
use crate::gameplay_actions::{action, hanging_cause, kind_of, knockback_cause};
use crate::hooks::codes::{tnt_cause, transform_reason};
use crate::hooks::{Event, EventKind, GameHooks, HookWorld, Place};
use crate::level::mob_env::with_mob_env;
use soulshale_base::Vec3;
use soulshale_world::entity::EntityId;

/// Records the events of one kind and changes them.
struct On {
    kind: EventKind,
    change: fn(&mut Event),
    seen: Mutex<Vec<Event>>,
    /// Whether the entity of the event was hidden from searches.
    hidden: Mutex<Vec<bool>>,
}

impl On {
    fn new(kind: EventKind, change: fn(&mut Event)) -> Arc<On> {
        Arc::new(On {
            kind,
            change,
            seen: Mutex::default(),
            hidden: Mutex::default(),
        })
    }

    fn seen(&self) -> Vec<Event> {
        std::mem::take(&mut *self.seen.lock().unwrap())
    }
}

impl GameHooks for On {
    fn wants(&self, kind: EventKind) -> bool {
        kind == self.kind
    }

    fn event(&self, world: HookWorld<'_>, event: &mut Event) {
        self.seen.lock().unwrap().push(event.clone());
        let ents = world.entities.or(world.level.map(|l| &*l.entities));
        let hidden = ents.is_some_and(|e| {
            let id = e.store.by_uuid(event.entity);
            id.is_some_and(|id| e.unadded.contains(&id))
        });
        self.hidden.lock().unwrap().push(hidden);
        (self.change)(event);
    }
}

fn cancel(event: &mut Event) {
    event.cancelled = true;
}

/// Loads an entity with the UUID `uuid`.
fn load(level: &mut Level, uuid: u128, at: Vec3, data: &str) -> EntityId {
    let Vec3 { x, y, z } = at;
    let nbt = format!("{{{data},Pos:[{x}d,{y}d,{z}d],UUID:[I;0,0,0,{uuid}]}}");
    let nbt = soulshale_nbt::snbt::parse_compound(&nbt).expect("snbt");
    assert!(level.load_entity(nbt), "{data}");
    level.entities.store.by_uuid(uuid).expect("loaded")
}

fn velocity(level: &Level, id: EntityId) -> Vec3 {
    level.entities.store.get(id).expect("there").velocity()
}

const AT: Vec3 = Vec3::new(4.5, -60.0, 4.5);
const POS: BlockPos = BlockPos::new(4, -60, 4);

#[test]
fn an_explosion_names_who_pushes() {
    let nothing: fn(&mut Event) = |_| {};
    let turn: fn(&mut Event) = |e| e.to = Place::at(Vec3::new(0.0, 5.0, 0.0));
    for (i, change) in [nothing, cancel, turn].into_iter().enumerate() {
        let hooks = On::new(kind_of(action::KNOCKBACK), change);
        let mut level = flat_level();
        let tnt = load(&mut level, 1, AT, "id:\"minecraft:tnt\"");
        let lighter = load(
            &mut level,
            2,
            Vec3::new(14.5, -60.0, 14.5),
            "id:\"minecraft:cow\"",
        );
        let near = AT + Vec3::new(2.0, 0.0, 0.0);
        let cow = load(&mut level, 3, near, "id:\"minecraft:cow\",NoAI:1b");
        let item = "id:\"minecraft:item\",Invulnerable:1b,Item:{id:\"minecraft:stone\",count:1}";
        let item = load(&mut level, 4, AT + Vec3::new(0.0, 0.0, 2.0), item);
        level.set_hooks(hooks.clone());
        let keep = crate::level::explosion::BlockInteraction::Keep;
        let style = crate::level::explosion::ExplosionStyle::default();
        level.explode_with(Some(tnt), Some(lighter), AT, 4.0, keep, style);
        level.finish_explosion();
        let mut seen = hooks.seen();
        seen.sort_by_key(|e| e.entity);
        assert_eq!(seen.iter().map(|e| e.entity).collect::<Vec<_>>(), [3, 4]);
        for e in &seen {
            assert_eq!(
                (e.other, e.source, e.cause),
                (1, 2, knockback_cause::EXPLOSION)
            );
            assert!(e.amount > 0.0);
        }
        let speed = velocity(&level, cow);
        match i {
            0 => assert!(speed.x > 0.0 && velocity(&level, item).z > 0.0),
            1 => assert_eq!((speed, velocity(&level, item)), (Vec3::ZERO, Vec3::ZERO)),
            _ => assert_eq!(speed, Vec3::new(0.0, 5.0, 0.0)),
        }
    }
}

#[test]
fn a_mace_names_who_pushes() {
    for change in [|_: &mut Event| {}, cancel] {
        let hooks = On::new(kind_of(action::KNOCKBACK), change);
        let mut level = flat_level();
        let by = load(&mut level, 1, AT, "id:\"minecraft:zombie\"");
        let target = load(&mut level, 2, AT, "id:\"minecraft:cow\"");
        let near = AT + Vec3::new(1.5, 0.0, 0.0);
        let near = load(&mut level, 3, near, "id:\"minecraft:cow\"");
        level.set_hooks(hooks.clone());
        with_mob_env(&mut level, |_, ents, env, cx| {
            crate::mob::attack::mace::mace_hurt_enemy(ents, env, cx, by, target, 10.0);
        });
        let seen = hooks.seen();
        let named: Vec<_> = seen.iter().map(|e| (e.entity, e.other, e.cause)).collect();
        assert_eq!(named, [(3, 1, knockback_cause::PUSH)]);
        let cancelled = velocity(&level, near) == Vec3::ZERO;
        assert_eq!(cancelled, seen[0].to.vec() != velocity(&level, near));
    }
}

#[test]
fn chained_tnt_names_the_exploding_entity() {
    let mut level = flat_level();
    let tnt = load(&mut level, 1, AT, "id:\"minecraft:tnt\"");
    let hooks = On::new(EventKind::TntPrime, cancel);
    level.set_hooks(hooks.clone());
    let center = POS.offset(3, 0, 0);
    assert!(!crate::block::tnt::may_explode(
        &level,
        POS,
        None,
        Some(tnt),
        center
    ));
    assert!(!crate::block::tnt::may_explode(
        &level, POS, None, None, center
    ));
    let seen = hooks.seen();
    assert_eq!((seen[0].entity, seen[0].other, seen[0].flags), (1, 1, 0));
    assert_eq!((seen[1].entity, seen[1].other, seen[1].flags), (0, 0, 1));
    assert_eq!(seen[1].from.pos, [7.0, -60.0, 4.0]);
}

/// The TNT is still there while plugins are asked, and stays when they say no.
#[test]
fn an_explosion_asks_before_it_takes_the_tnt() {
    let nothing: fn(&mut Event) = |_| {};
    for (change, stays) in [(nothing, false), (cancel, true)] {
        let mut level = flat_level();
        let block = ids::TNT.default_state();
        level.set_block(POS, block, crate::level::update::CLIENTS);
        let hooks = On::new(EventKind::TntPrime, change);
        level.set_hooks(hooks.clone());
        let destroy = crate::level::explosion::BlockInteraction::Destroy;
        let style = crate::level::explosion::ExplosionStyle::default();
        level.explode_with(
            None,
            None,
            AT + Vec3::new(1.5, 0.0, 0.0),
            2.0,
            destroy,
            style,
        );
        assert_eq!(hooks.seen().len(), 1);
        let mut lit = 0;
        let all = soulshale_base::Aabb::new(-50.0, -64.0, -50.0, 50.0, 0.0, 50.0);
        level.entities.store.for_each_non_player_in(&all, |id| {
            lit += usize::from(level.entities.primed_tnt(id).is_some());
        });
        assert_eq!(
            (level.block(POS) == block, lit),
            (stays, usize::from(!stays))
        );
    }
}

/// A cushion rests on what is below it only, west and north of the origin too.
#[test]
fn a_cushion_does_not_rest_on_the_block_beside() {
    use crate::decoration::cushion::would_survive_at;
    let mut level = flat_level();
    let stone = ids::STONE.default_state();
    for (x, z) in [(4, 4), (-1, -1), (-10, -10), (4, -10)] {
        let at = Vec3::new(f64::from(x) + 0.5, -50.0, f64::from(z) + 0.5);
        let on = soulshale_world::entity::Dimensions::of(soulshale_data::entity::ids::CUSHION)
            .bounding_box(at);
        let below = BlockPos::new(x, -51, z);
        for (dx, dz) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
            level.set_block(
                below.offset(dx, 0, dz),
                stone,
                crate::level::update::CLIENTS,
            );
        }
        assert!(!would_survive_at(&level, &on), "{x} {z}");
        level.set_block(below, stone, crate::level::update::CLIENTS);
        assert!(would_survive_at(&level, &on), "{x} {z}");
    }
}

#[test]
fn a_sulfur_cube_asks_before_it_lights_its_tnt() {
    use crate::block::tnt::Primer;
    let change: fn(&mut Event) = |e| e.value = 7;
    for (change, fuse) in [(change, Some(7)), (cancel, Some(-1))] {
        let mut level = flat_level();
        let cube = load(&mut level, 1, AT, "id:\"minecraft:sulfur_cube\"");
        let by = load(&mut level, 2, AT, "id:\"minecraft:cow\"");
        let hooks = On::new(EventKind::TntPrime, change);
        level.set_hooks(hooks.clone());
        with_mob_env(&mut level, |level, ents, env, _| {
            use crate::mob::fam::undead::{State, state_mut};
            let State::Cube(c) = state_mut(ents.mob_mut(cube).unwrap()) else {
                panic!("no cube");
            };
            c.traits.explosion = Some((4, false, 80));
            let primer = Primer::of(tnt_cause::PLAYER).by(Some(by));
            let lit = crate::mob::fam::undead::cubes::prime(level, ents, env, cube, false, primer);
            assert_eq!(lit, fuse == Some(7));
        });
        let e = &hooks.seen()[0];
        assert_eq!((e.source, e.entity, e.cause), (1, 2, tnt_cause::PLAYER));
        assert_eq!((e.pos, e.value), (POS, 80));
        let m = level.entities.mob(cube).unwrap();
        assert_eq!(crate::mob::sulfur_fuse(m), fuse);
        let lighter = if fuse == Some(7) { 2 } else { 0 };
        assert_eq!(crate::mob::cubes_lighter(m), lighter);
    }
}

#[test]
fn a_transformation_names_the_bolt_and_its_thrower() {
    let mut level = flat_level();
    let pig = load(&mut level, 1, AT, "id:\"minecraft:pig\"");
    let villager = load(&mut level, 2, AT, "id:\"minecraft:villager\"");
    let thrower = load(&mut level, 3, AT, "id:\"minecraft:cow\"");
    let bolt = crate::lightning::Bolt {
        uuid: Some(9),
        by: Some(thrower),
        ..crate::lightning::Bolt::of(true, 0)
    };
    let bolt = crate::lightning::strike_at(&mut level, AT, bolt).unwrap();
    let hooks = On::new(EventKind::EntityTransform, cancel);
    level.set_hooks(hooks.clone());
    with_mob_env(&mut level, |level, ents, env, cx| {
        for id in [pig, villager] {
            crate::lightning::thunder_hit(level, ents, env, cx, id, bolt);
        }
    });
    let seen = hooks.seen();
    let named = seen.iter().map(|e| (e.entity, e.source, e.player, e.cause));
    let named: Vec<_> = named.collect();
    let struck = transform_reason::LIGHTNING;
    assert_eq!(named, [(1, 9, 3, struck), (2, 9, 3, struck)]);
}

/// One egg, wherever a handler sends it.
#[test]
fn plugins_decide_where_a_dragon_egg_goes() {
    const HERE: BlockPos = BlockPos::new(8, -60, 8);
    let nothing: fn(&mut Event) = |_| {};
    let there: fn(&mut Event) = |e| e.pos = HERE;
    let same: fn(&mut Event) = |e| e.pos = POS;
    let egg = ids::DRAGON_EGG.default_state();
    for (i, change) in [nothing, cancel, there, same].into_iter().enumerate() {
        let mut level = flat_level();
        level.set_block(POS, egg, update::CLIENTS);
        let hooks = On::new(EventKind::BlockFluidFlow, change);
        level.set_hooks(hooks.clone());
        crate::block::interact::dragon_egg_teleport(&mut level, egg, POS);
        let seen = hooks.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].from.pos, [4.5, -59.5, 4.5]);
        assert_eq!(seen[0].state, Some(egg));
        let to = [seen[0].pos, POS, HERE, POS][i];
        assert_eq!(level.block(to), egg);
        assert_eq!(level.block(POS) == egg, to == POS);
        if to != seen[0].pos {
            assert!(level.block(seen[0].pos).is_air());
        }
    }
}

#[test]
fn a_cushion_asks_before_it_breaks() {
    for change in [|_: &mut Event| {}, cancel] {
        let mut level = flat_level();
        let cushion = load(&mut level, 1, AT, "id:\"minecraft:cushion\"");
        let cow = load(&mut level, 2, AT, "id:\"minecraft:cow\"");
        let arrow = load(&mut level, 3, AT, "id:\"minecraft:pig\"");
        let hooks = On::new(kind_of(action::HANGING_BREAK), change);
        level.set_hooks(hooks.clone());
        with_mob_env(&mut level, |level, ents, env, cx| {
            cx.discarded.clear();
            crate::decoration::thunder_hit(level, ents, env, cx, cushion, Some(cow));
            let source = crate::mob::entity_source(ents, env.types.mob_attack, cow, arrow);
            crate::decoration::hurt(level, ents, env, cx, cushion, &source, 1.0);
        });
        let seen = hooks.seen();
        let named: Vec<_> = seen
            .iter()
            .map(|e| (e.entity, e.other, e.source, e.cause))
            .collect();
        let bolt = (1, 2, 0, hanging_cause::DEFAULT);
        let there = level.entities.store.contains(cushion);
        if there {
            assert_eq!(named, [bolt, (1, 2, 3, hanging_cause::ENTITY)]);
        } else {
            assert_eq!(named, [bolt]);
        }
    }
}

/// A cushion is placed as the other entities from items: hidden in its event, and gone with its
/// item kept when cancelled.
#[test]
fn a_cushion_asks_before_it_is_placed() {
    for change in [|_: &mut Event| {}, cancel] {
        let mut level = flat_level();
        let player = crate::block::spawner_tests::add_player(
            &mut level,
            AT + Vec3::new(3.0, 0.0, 0.0),
            soulshale_config::GameMode::Survival,
        );
        let hooks = On::new(kind_of(action::ENTITY_PLACE), change);
        level.set_hooks(hooks.clone());
        let mut stack = crate::decoration::stack_of("minecraft:red_cushion").unwrap();
        let placed = crate::decoration::cushion::use_on(
            &mut level,
            POS.offset(0, -1, 0),
            Direction::Up,
            -60.0,
            0.0,
            &mut stack,
            Some(player),
            false,
            1,
        );
        let placed = matches!(placed, crate::decoration::hanging::Placed::Success);
        let seen = hooks.seen();
        assert_eq!((seen.len(), seen[0].value), (1, 1));
        assert_eq!(*hooks.hidden.lock().unwrap(), [true]);
        assert_eq!(stack.is_empty(), placed);
        let there = level.entities.store.by_uuid(seen[0].entity).is_some();
        assert_eq!(there, placed);
    }
}

#[test]
fn turtles_ask_before_they_carry_an_egg() {
    for cancelled in [false, true] {
        let mut level = flat_level();
        let turtles = [1, 2].map(|n| load(&mut level, n, AT, "id:\"minecraft:turtle\",InLove:600"));
        let hooks = On::new(
            EventKind::EntityBreed,
            if cancelled { cancel } else { |e| e.value = 5 },
        );
        level.set_hooks(hooks.clone());
        with_mob_env(&mut level, |level, ents, env, cx| {
            let mut t = crate::mob::Tick {
                level,
                ents,
                env,
                cx,
                id: turtles[0],
            };
            crate::mob::fam::wildlife::turtle::breed(&mut t, turtles[1]);
        });
        let e = &hooks.seen()[0];
        assert_eq!((e.entity, e.other, e.source), (0, 1, 2));
        let breed = crate::hooks::codes::xp_orb_reason::BREED;
        let expected = if cancelled { vec![] } else { vec![(5, breed)] };
        let ents = &level.entities;
        let orbs: Vec<_> = (ents.all_orbs())
            .map(|(id, orb)| (orb.value, ents.orb_cause(id).unwrap().reason))
            .collect();
        assert_eq!(orbs, expected);
        for id in turtles {
            assert_eq!(level.entities.mob(id).unwrap().in_love, 0);
        }
    }
}

#[test]
fn a_chorus_fruit_asks_before_it_teleports() {
    let there: fn(&mut Event) = |e| e.to = Place::at(Vec3::new(8.5, -60.0, 8.5));
    for change in [there, cancel] {
        let mut level = flat_level();
        let mode = soulshale_config::GameMode::Survival;
        let player = crate::block::spawner_tests::add_player(&mut level, AT, mode);
        let hooks = On::new(EventKind::PlayerTeleport, change);
        level.set_hooks(hooks.clone());
        let moved = with_mob_env(&mut level, |_, ents, env, _| {
            crate::player::chorus::teleport_randomly(ents, env, player, 16.0, false)
        });
        let seen = hooks.seen();
        assert_eq!(seen.len(), 1, "a cancelled teleport ends the tries");
        assert_eq!(
            seen[0].cause,
            crate::hooks::codes::teleport_cause::CONSUMABLE
        );
        assert_eq!(moved, change as usize == there as usize);
    }
}
