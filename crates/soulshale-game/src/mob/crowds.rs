//! Large, dense crowds of mobs (`performance.mobs.crowd-interval`, off in the Vanilla profile):
//! somebody summons 1,000 goats in one place. A mob in the middle of such a crowd ticks fully
//! only every few ticks ([`super::activation::Activation::check`]); in between a calm animal
//! rests ([`rest`]) and any other mob moves on without thinking.
//!
//! The crowds are found again every [`FIND_INTERVAL`] ticks from the entities of crowded
//! sections only, so a world without a crowd pays one look per section. The middle is a set of
//! block columns: a mob that leaves it, or whose crowd breaks up, ticks normally again.

use soulshale_base::hash::{FxHashMap, FxHashSet};
use soulshale_base::math::floor;
use soulshale_base::{BlockPos, Vec3};
use soulshale_block::StateExt;
use soulshale_world::entity::{EntityId, EntityStore};

use super::activation::{Group, age};
use super::brain::Activity;
use super::{Kind, MobData};
use crate::hooks::EventKind;
use crate::level::Level;
use crate::state::Entities;

/// Ticks between two searches for crowds.
const FIND_INTERVAL: u64 = 5;
/// Entities in a section (16 × 16 × 16 blocks) from which it may hold a crowd.
const CROWDED_SECTION: usize = 96;
/// Mobs on the 3 × 3 blocks around a mob in the middle of a crowd: one per block.
const DENSE: u32 = 9;
/// Of the 8 blocks around it, how many may be empty: a straight edge has 3.
const MAX_GAPS: u32 = 2;
/// Mobs within this many blocks of a player tick normally.
const NEAR_PLAYER: i32 = 4;
/// Horizontal speed (squared) above which a mob was thrown: a jam jostles its mobs with more
/// than half a block per tick, which the others around them stop.
const THROWN_SQR: f64 = 1.0;
/// Mobs that fit on a block side by side; more hide each other and get nowhere. So many tick
/// normally on a block at the edge of a crowd.
const VISIBLE: u32 = 4;
/// Ticks after which a mob counts for the crowd it was summoned into: it has landed.
const LANDED_TICKS: i32 = 20;

/// A block column of 4 blocks height.
type Cell = (i32, i32, i32);

fn cell(p: Vec3) -> Cell {
    (floor(p.x), floor(p.y) >> 2, floor(p.z))
}

/// How tightly the mobs around a mob in a crowd stand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Place {
    /// Walking mobs still get somewhere.
    Loose,
    /// More than [`VISIBLE`] mobs on its block: it only shoves.
    Jammed,
}

impl Place {
    fn of(mobs: u32) -> Place {
        if mobs > VISIBLE {
            Place::Jammed
        } else {
            Place::Loose
        }
    }
}

/// A cell of a crowd.
#[derive(Clone, Copy, Debug)]
struct Inside {
    place: Place,
    /// Every how many mobs of the cell one ticks normally; 0 in the middle: none.
    normal_every: u32,
}

/// The cells in the middle and at the edge of the crowds of a world.
#[derive(Debug, Default)]
pub(super) struct Crowds {
    cells: FxHashMap<Cell, Inside>,
    /// Mobs per cell of the crowded sections, reused.
    counts: FxHashMap<Cell, u32>,
}

impl Crowds {
    /// Finds the crowds when a search is due (`on`: the rule is), without the cells near `players`.
    pub(super) fn update(
        &mut self,
        on: bool,
        now: u64,
        store: &EntityStore,
        players: &[(EntityId, Vec3)],
    ) {
        if !on || store.len() < CROWDED_SECTION {
            self.cells.clear();
            return;
        }
        if !now.is_multiple_of(FIND_INTERVAL) {
            return;
        }
        self.cells.clear();
        self.counts.clear();
        let counts = &mut self.counts;
        store
            .sections()
            .for_each_crowded(CROWDED_SECTION, |kind, feet| {
                if crate::mob_kind::is_mob_kind(kind) {
                    *counts.entry(cell(feet)).or_default() += 1;
                }
            });
        for (&(x, y, z), &here) in &self.counts {
            let (mut mobs, mut gaps) = (0, 0);
            for (dx, dz) in (-1..=1).flat_map(|dx| (-1..=1).map(move |dz| (dx, dz))) {
                let n = self.counts.get(&(x + dx, y, z + dz)).copied();
                mobs += n.unwrap_or(0);
                gaps += u32::from(n.is_none());
            }
            if mobs >= DENSE && gaps <= MAX_GAPS {
                let place = Place::of(here);
                let inside = Inside {
                    place,
                    normal_every: 0,
                };
                self.cells.insert((x, y, z), inside);
            }
        }
        // The full blocks around the middle.
        for (&(x, y, z), &n) in self.counts.iter().filter(|c| *c.1 > VISIBLE) {
            let middle = |c: Cell| self.cells.get(&c).is_some_and(|i| i.normal_every == 0);
            let beside = [(1, 0), (-1, 0), (0, 1), (0, -1)];
            if !middle((x, y, z)) && beside.iter().any(|d| middle((x + d.0, y, z + d.1))) {
                let inside = Inside {
                    place: Place::Jammed,
                    normal_every: n.div_ceil(VISIBLE),
                };
                self.cells.insert((x, y, z), inside);
            }
        }
        if self.cells.is_empty() {
            return;
        }
        let near: FxHashSet<Cell> = players.iter().map(|p| cell(p.1)).collect();
        for (px, py, pz) in near {
            for (dx, dz) in (-NEAR_PLAYER..=NEAR_PLAYER)
                .flat_map(|dx| (-NEAR_PLAYER..=NEAR_PLAYER).map(move |dz| (dx, dz)))
            {
                for dy in -1..=1 {
                    self.cells.remove(&(px + dx, py + dy, pz + dz));
                }
            }
        }
    }

    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    /// Where in a crowd a mob at `pos` stands; `None` outside, near a player, and for the few
    /// mobs of a block at the edge that tick normally (`phase` tells them apart).
    #[inline]
    pub(super) fn place(&self, pos: Vec3, phase: u64) -> Option<Place> {
        let cell = self.cells.get(&cell(pos))?;
        let hidden = cell.normal_every == 0 || !phase.is_multiple_of(u64::from(cell.normal_every));
        hidden.then_some(cell.place)
    }
}

/// Whether a mob in a crowd ticks fully every tick for what it is or what happens to it, besides
/// what keeps mobs active far from players.
pub(super) fn must_think(ents: &Entities, id: EntityId, m: &MobData, group: Group) -> bool {
    !matches!(group, Group::Animals | Group::Monsters)
        || m.tick_count < LANDED_TICKS
        // Its timers count its own ticks.
        || m.kind == Kind::Bee
        || group == Group::Monsters && m.brain.is_some()
        || m.brain
            .as_ref()
            .and_then(|b| b.active_non_core())
            .is_some_and(|a| a != Activity::Idle)
        // Just hurt, or crammed: the damage keeps its pace.
        || m.invulnerable_time > 0
        || m.damage_cooldown > 0
        || m.crammed
        || m.fluids.in_lava()
        || !m.effects.is_empty()
        || m.forced_age_timer > 0
        || m.age_lock_timer > 0
        || m.baby != (m.age < 0)
        // Its wool grows back when it eats grass, which it decides by chance in its own ticks.
        || m.kind == Kind::Sheep && (*m.sheared || m.baby)
        || ents.plugin_goals.count(id) > 0
        || ents.kinds.portals.contains_key(&id)
}

/// Whether a mob may [`rest`]: an animal that neither gets anywhere by walking nor was thrown, and whose tick does
/// nothing else a rest leaves out.
pub(super) fn is_calm(ents: &Entities, m: &MobData, velocity: Vec3, place: Place) -> bool {
    let walks =
        m.nav.is_in_progress() || m.nav.move_queued || m.xxa.abs() >= 0.001 || m.zza.abs() >= 0.001;
    matches!(
        m.kind,
        Kind::Cow | Kind::Mooshroom | Kind::Pig | Kind::Sheep | Kind::Chicken | Kind::Goat
    ) && (!walks || place == Place::Jammed)
        && velocity.y <= 0.0
        && velocity.x * velocity.x + velocity.z * velocity.z < THROWN_SQR
        && (m.kind != Kind::Chicken || super::fam::classic::chicken(m).egg_time > 1)
        && ents.hooks_for(EventKind::EntityCollide).is_none()
}

/// Whether nothing around mob `id` acts on it while it rests: it stands on a full block, with
/// air at its feet and eyes. Water, a missing floor, a pressure plate or a falling block end the
/// rest at once.
pub fn stands_free(level: &Level, ents: &Entities, id: EntityId) -> bool {
    let (Some(e), Some(m)) = (ents.store.get(id), ents.mob(id)) else {
        return false;
    };
    let p = e.pos();
    let at = |y: f64| level.block(BlockPos::containing(p.x, y, p.z));
    #[allow(
        clippy::float_cmp,
        reason = "on top of a full block the height is exact"
    )]
    let on_block = p.y == p.y.floor();
    on_block
        && at(p.y).is_air()
        && at(p.y - 1.0).collision_full_block()
        && at(p.y + super::eye_height(m)).is_air()
}

/// The tick of a resting mob: it ages and idles like [`age`], a chicken's egg comes in time, and
/// its next sound becomes likelier as in a full tick.
pub fn rest(m: &mut MobData) {
    age(m);
    m.ambient_sound_time += 1;
    if m.kind == Kind::Chicken && !m.baby && !super::fam::classic::chicken(m).jockey {
        super::fam::classic::chicken_mut(m).egg_time -= 1;
    }
    if let Some(brain) = m.brain.as_deref_mut() {
        brain.skip_tick();
    }
}

#[cfg(test)]
#[allow(clippy::cast_precision_loss, reason = "small numbers of test mobs")]
mod tests {
    use soulshale_world::entity::{EntityFlags, NetworkId, NewEntity};

    use super::super::activation::{Activation, ActivationSettings, Decision};
    use super::*;

    const RULES: ActivationSettings = ActivationSettings {
        ranges: [0; Group::COUNT],
        wake_up: [super::super::WakeUp {
            max_per_tick: 0,
            every: 0,
            ticks: 0,
        }; Group::COUNT],
        villager_work_after: 0,
        villager_work_for: 0,
        villager_panic: false,
        goal_throttle: None,
        dynamic: None,
        crowd_interval: 4,
    };

    /// What happens to a mob, and how.
    type Change = (&'static str, fn(&mut MobData));

    fn spawn(ents: &mut Entities, kind: Kind, x: f64, z: f64) -> EntityId {
        let nid = i32::try_from(ents.store.len()).unwrap() + 1;
        let at = Vec3::new(x, -60.0, z);
        let mut new = NewEntity::new(kind.type_id(), NetworkId(nid), 0, at);
        new.flags = EntityFlags::ON_GROUND;
        let mut m = MobData::new(kind, 1);
        m.tick_count = 1000;
        ents.spawn_mob(None, new, m)
    }

    /// `per_block` mobs on each of the 10 × 10 blocks from (0, 0), row by row.
    fn pen(ents: &mut Entities, kind: Kind, per_block: usize) -> Vec<EntityId> {
        (0..100 * per_block)
            .map(|i| {
                let (x, z) = (i / per_block / 10, i / per_block % 10);
                spawn(ents, kind, x as f64 + 0.5, z as f64 + 0.5)
            })
            .collect()
    }

    /// What `id` does in each of the 20 ticks from 1000 on.
    fn decisions(ents: &mut Entities, id: EntityId, player: Option<Vec3>) -> Vec<Decision> {
        let players: Vec<_> = player.map(|p| (id, p)).into_iter().collect();
        let mut a = Activation::default();
        (1000..1020)
            .map(|now| {
                a.begin_tick(RULES, now, &players);
                a.find_crowds(ents, &players);
                let decision = a.check(ents, id);
                ents.mob_mut(id).unwrap().tick_count += 1;
                decision
            })
            .collect()
    }

    fn full(d: &[Decision]) -> usize {
        d.iter().filter(|&&d| d == Decision::Active).count()
    }

    #[test]
    fn only_idle_mobs_inside_a_crowd_rest() {
        let ents = &mut Entities::default();
        let ids = pen(ents, Kind::Cow, 4);
        let (middle, edge) = (ids[4 * 55], ids[4 * 5]);
        let d = decisions(ents, middle, None);
        assert_eq!(full(&d), 5);
        assert_eq!(d.iter().filter(|&&d| d == Decision::Rest).count(), 15);
        assert_eq!(full(&decisions(ents, edge, None)), 20, "at the edge");
        // Six more on that block: every third of the ten ticks normally there.
        let more: Vec<_> = (0..6).map(|_| spawn(ents, Kind::Cow, 0.5, 5.5)).collect();
        let there = ids[4 * 5..4 * 6].iter().chain(&more);
        let normal = there.filter(|&&id| full(&decisions(ents, id, None)) == 20);
        assert!((3..=4).contains(&normal.count()));
        let near = Some(Vec3::new(8.5, -60.0, 5.5));
        assert_eq!(full(&decisions(ents, middle, near)), 20, "near a player");

        // What happens to a mob in the crowd, and whether it still rests then.
        let changes: [Change; 8] = [
            ("just summoned", |m| m.tick_count = -20),
            ("fed", |m| m.in_love = 600),
            ("hurt", |m| m.invulnerable_time = 20),
            ("attacked", |m| m.hurt_time = 10),
            ("crammed", |m| m.crammed = true),
            ("grown up", |m| m.baby = true),
            ("fed baby", |m| m.forced_age_timer = 40),
            ("burning", |m| m.fire_ticks = 20),
        ];
        for (k, (what, change)) in changes.into_iter().enumerate() {
            let id = ids[4 * 42 + k];
            change(ents.mob_mut(id).unwrap());
            assert_eq!(full(&decisions(ents, id, None)), 20, "{what}");
        }
        let (target, leashed) = (ids[4 * 66], ids[4 * 67]);
        ents.mob_mut(target).unwrap().target = Some(middle);
        ents.set_leash(leashed, middle);
        assert_eq!(full(&decisions(ents, target, None)), 20, "with a target");
        assert_eq!(full(&decisions(ents, leashed, None)), 20, "leashed");

        // A walking or thrown mob keeps moving every tick.
        let (walking, thrown) = (ids[4 * 33], ids[4 * 34]);
        ents.mob_mut(walking).unwrap().zza = 1.0;
        let mut e = ents.store.get_mut(thrown).unwrap();
        e.set_velocity(Vec3::new(1.5, 0.0, 0.0));
        for id in [walking, thrown] {
            assert!(!decisions(ents, id, None).contains(&Decision::Rest));
        }

        // On a block with more than four it gets nowhere.
        let last = (0..2)
            .map(|_| spawn(ents, Kind::Cow, 3.5, 3.5))
            .last()
            .unwrap();
        ents.mob_mut(last).unwrap().zza = 1.0;
        assert!(decisions(ents, last, None).contains(&Decision::Rest));

        // The crowd breaks up: the rest is normal again.
        for (i, &id) in ids.iter().enumerate() {
            let at = Vec3::new(i as f64 * 3.0, -60.0, 0.0);
            ents.store.get_mut(id).unwrap().set_pos(at);
        }
        assert_eq!(full(&decisions(ents, middle, None)), 20, "broken up");
    }

    #[test]
    fn farms_and_villagers_stay_normal() {
        // A crowded cell of a farm: no crowd around it.
        let ents = &mut Entities::default();
        let ids: Vec<_> = (0..200).map(|_| spawn(ents, Kind::Cow, 0.5, 0.5)).collect();
        assert_eq!(full(&decisions(ents, ids[0], None)), 20);
        // A usual pen: one animal on every other block.
        let ents = &mut Entities::default();
        let ids: Vec<_> = (0..128)
            .map(|i| {
                spawn(
                    ents,
                    Kind::Cow,
                    f64::from(i / 8) + 0.5,
                    f64::from(i % 8) * 2.0 + 0.5,
                )
            })
            .collect();
        assert_eq!(full(&decisions(ents, ids[60], None)), 20);
        let ents = &mut Entities::default();
        let ids = pen(ents, Kind::Villager, 4);
        assert_eq!(full(&decisions(ents, ids[4 * 55], None)), 20);
    }

    #[test]
    fn a_resting_chicken_ages_and_its_egg_comes_in_time() {
        let mut m = MobData::new(Kind::Chicken, 1);
        super::super::fam::classic::chicken_mut(&mut m).egg_time = 100;
        m.age = 50;
        for _ in 0..30 {
            rest(&mut m);
        }
        let egg = super::super::fam::classic::chicken(&m).egg_time;
        assert_eq!((egg, m.age, m.tick_count), (70, 20, 30));
    }

    #[test]
    fn a_mob_rests_only_on_free_plain_ground() {
        use soulshale_block::PosExt;
        use soulshale_data::block::ids;
        let mut level = crate::level::tests::flat_level();
        let mut ents = Entities::default();
        let cow = spawn(&mut ents, Kind::Cow, 2.5, 2.5);
        let feet = BlockPos::new(2, -60, 2);
        assert!(stands_free(&level, &ents, cow));
        for (at, block) in [
            (feet, ids::WATER),
            (feet, ids::STONE_PRESSURE_PLATE),
            (feet.above(), ids::SAND),
            (feet.below(), ids::AIR),
        ] {
            let before = level.block(at);
            level.set_block_and_update(at, block.default_state());
            assert!(!stands_free(&level, &ents, cow), "{block:?} at {at:?}");
            level.set_block_and_update(at, before);
        }
        assert!(stands_free(&level, &ents, cow));
    }
}
