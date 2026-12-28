//! Moved out of the parent module to keep it within the file size limit.

#[allow(clippy::wildcard_imports, reason = "moved out of the parent module")]
use super::*;

pub(super) fn m_air(t: &Tick<'_, '_>) -> i32 {
    t.mob_ref().air
}

/// `setAirSupply` with Bukkit's `EntityAirChangeEvent`.
pub(super) fn set_air(t: &mut Tick<'_, '_>, new: i32) {
    let old = t.mob_ref().air;
    let air = crate::gameplay_actions::air(t.level, t.ents, t.id, old, new);
    t.mob().air = air;
    // `DATA_AIR_SUPPLY_ID`: every change makes the synched data dirty, also one the same tick
    // takes back.
    if air != old {
        t.core_mut().mark_data_dirty();
    }
}

/// `handleAirSupply` of the animals that dry out (`WaterAnimal`, `AgeableWaterCreature`,
/// `Axolotl`, `Nautilus`), after `baseTick`: the air counts down from `pre_air`, the one before
/// `baseTick`, which gives air back out of water. A `wet` animal has the `full` air.
pub(in crate::mob) fn dry_out(
    t: &mut Tick<'_, '_>,
    pre_air: i32,
    wet: bool,
    full: i32,
    damage: crate::state::damage::DamageKind,
) {
    if !t.mob_ref().is_alive() || wet {
        t.mob().air = full;
        return;
    }
    t.mob().air = pre_air - 1;
    if t.mob_ref().air <= -20 {
        t.mob().air = 0;
        hurt_self(t, DamageSource::of(damage), 2.0);
    }
}
