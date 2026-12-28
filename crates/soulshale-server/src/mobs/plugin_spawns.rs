//! What plugins change of a world's natural spawning ([`Spawning`]) in its spawn rounds. Without a
//! change the configured caps and intervals apply unchanged.

use soulshale_game::level::Spawning;
use soulshale_game::mob::{self, SpawnLimits};

/// The caps with the plugins' changes.
pub(super) fn limits(spawning: &Spawning, mut base: SpawnLimits) -> SpawnLimits {
    for (cap, own) in base.caps.iter_mut().zip(spawning.caps) {
        if let Some(own) = own {
            *cap = own;
        }
    }
    base
}

/// The categories whose spawn round is at `game_time` ([`mob::due_categories`]) with the plugins'
/// intervals and spawn flags.
pub(super) fn due(spawning: &Spawning, intervals: [u16; 7], game_time: i64) -> [bool; 7] {
    let mut due = mob::due_categories(intervals, game_time);
    for (i, d) in due.iter_mut().enumerate() {
        match spawning.intervals[i] {
            Some(0) => *d = false,
            Some(n) => *d = n <= 1 || game_time.rem_euclid(i64::from(n)) == 0,
            None => {}
        }
        *d &= if i == mob::Category::Monster.index() {
            spawning.monsters
        } else {
            spawning.animals
        };
    }
    due
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_intervals_and_flags_pick_the_due_categories() {
        let mut p = Spawning::default();
        let vanilla = [1, 400, 1, 1, 1, 1, 1];
        assert_eq!(due(&p, vanilla, 7), mob::due_categories(vanilla, 7));
        p.intervals[2] = Some(0);
        p.intervals[1] = Some(7);
        let now = due(&p, vanilla, 7);
        assert!(now[1] && !now[2] && now[0]);
        p.monsters = false;
        let now = due(&p, vanilla, 7);
        assert!(!now[0] && now[1] && now[3]);
        p.animals = false;
        assert_eq!(due(&p, vanilla, 7), [false; 7]);
    }
}
