//! Vanilla goals of a mob that plugins remove and add back (`clear_goals`,
//! `remove_vanilla_goal(s)`, `take_vanilla_goal`, `add_vanilla_goal`). A removed goal keeps its
//! slot, marked [`Presence::Gone`]: the selector passes it over.

use super::{GoalSelector, MobData, NO_SLOT, Presence, Which, class_of, selector_of};

fn selector_mut(m: &mut MobData, which: Which) -> &mut GoalSelector {
    match which {
        Which::Goals => &mut m.goals,
        Which::Targets => &mut m.targets,
    }
}

/// `GoalSelector.removeAllGoals` of the Vanilla goals.
pub(super) fn clear(m: &mut MobData, which: Which) {
    for s in &mut selector_mut(m, which).slots {
        s.presence = Presence::Gone;
    }
}

/// Removes the goals with `key`, or only the first of them. Returns whether there was one.
pub(super) fn remove_key(m: &mut MobData, key: &str, only_first: bool) -> bool {
    let mut any = false;
    for which in [Which::Goals, Which::Targets] {
        for i in 0..selector_of(m, which).slots.len() {
            let s = &selector_of(m, which).slots[i];
            if s.presence == Presence::Gone || !class_of(m, &s.goal).is_some_and(|c| c.is(key)) {
                continue;
            }
            selector_mut(m, which).slots[i].presence = Presence::Gone;
            any = true;
            if only_first {
                return true;
            }
        }
    }
    any
}

/// Removes the goal with a number. Returns whether the mob has it (removed before or not).
pub(super) fn take(m: &mut MobData, which: Which, number: u16) -> bool {
    let slots = &mut selector_mut(m, which).slots;
    let slot = slots.iter_mut().find(|s| s.number == number);
    slot.map(|s| s.presence = Presence::Gone).is_some()
}

/// `GoalSelector.addGoal` of a removed goal: it comes after the other Vanilla goals. One that is
/// there keeps its place and priority, as in Vanilla's set. Returns whether the mob knows it.
pub(super) fn add_back(m: &mut MobData, which: Which, number: u16, priority: i32) -> bool {
    let selector = selector_mut(m, which);
    let Some(i) = selector.slots.iter().position(|s| s.number == number) else {
        return false;
    };
    if selector.slots[i].presence != Presence::Gone {
        return true;
    }
    let mut slot = selector.slots.remove(i);
    slot.priority = priority;
    slot.presence = if slot.running {
        Presence::Again
    } else {
        Presence::Here
    };
    let last = selector.slots.len();
    selector.slots.push(slot);
    for l in &mut selector.locked {
        let at = usize::from(*l);
        if *l == NO_SLOT || at < i || at > last {
            continue;
        }
        *l = if at == i {
            u8::try_from(last).unwrap_or(NO_SLOT)
        } else {
            *l - 1
        };
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level::tests::flat_level;
    use crate::mob::brain::tests::with_tick;
    use crate::mob::fam::SpawnReason;
    use crate::mob::goals::{plugin, tick_selector};
    use crate::mob::{Kind, spawn::add_mob};
    use soulshale_base::Vec3;

    #[test]
    fn a_removal_takes_the_goals_with_the_key() {
        let count = |key: &str, only_first| {
            let mut zombie = MobData::new(Kind::Zombie, 0);
            while remove_key(&mut zombie, &format!("minecraft:{key}"), only_first) && !only_first {}
            let slots = &zombie.targets.slots;
            slots
                .iter()
                .filter(|s| s.presence == Presence::Gone)
                .count()
        };
        assert_eq!(count("nearest_attackable", true), 1);
        assert_eq!(count("nearest_attackable", false), 4);
        assert_eq!(count("hurt_by_target", true), 1);
        assert_eq!(count("bee_pollinate", false), 0);
    }

    /// `MobGoals.removeGoal` and `addGoal` of a zombie's running look goal, twice.
    #[test]
    fn a_goal_added_back_stops_and_runs_again_with_its_new_priority() {
        let mut level = flat_level();
        let zombie = MobData::new(Kind::Zombie, 1);
        let pos = Vec3::new(1.5, -60.0, 1.5);
        let id = add_mob(&mut level, zombie, pos, 0.0, SpawnReason::Command);
        let run = |level: &mut crate::level::Level, until: &dyn Fn(&MobData) -> bool| {
            (0..2000).any(|time| {
                with_tick(level, id, time, |t| tick_selector(t, Which::Goals));
                level.entities.mob(id).is_some_and(until)
            })
        };
        let look = |level: &crate::level::Level| {
            let goals = plugin::list(&level.entities, id).expect("a mob");
            goals
                .into_iter()
                .find(|g| g.key.ends_with("random_look_around"))
        };
        let number = look(&level).expect("a zombie looks around").number;
        let running = |m: &MobData| {
            let slots = &m.goals.slots;
            slots
                .iter()
                .any(|s| u32::from(s.number) * 2 + 1 == number && s.running)
        };
        for priority in [300, -1] {
            assert!(run(&mut level, &running), "it runs");
            assert!(plugin::take_vanilla(&mut level.entities, id, number));
            assert_eq!(look(&level), None);
            if priority == 300 {
                assert!(run(&mut level, &|m| !running(m)), "it stops");
                for time in 0..500 {
                    with_tick(&mut level, id, time, |t| tick_selector(t, Which::Goals));
                    assert!(!running(level.entities.mob(id).expect("the zombie")));
                }
            }
            assert!(plugin::add_vanilla(
                &mut level.entities,
                id,
                number,
                priority
            ));
            let back = look(&level).expect("it is back");
            assert_eq!(
                (back.priority, back.running, back.number),
                (priority, false, number)
            );
            let m = level.entities.mob(id).expect("the zombie");
            assert_eq!(m.goals.slots.last().map(|s| s.priority), Some(priority));
        }
        assert!(run(&mut level, &|m| !running(m)) && run(&mut level, &running));
        assert!(!plugin::add_vanilla(&mut level.entities, id, 999, 1));
    }
}
