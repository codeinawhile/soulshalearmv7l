//! How many mobs spawn how often in a world ([`Spawning`]): as configured and as plugins changed
//! it, which is not saved.

/// The mob caps, spawn intervals and TNT limit of a world, by category in `Category::ALL` order.
#[derive(Clone, Copy, Debug)]
pub struct Spawning {
    configured_caps: [i32; 7],
    configured_intervals: [u16; 7],
    /// Plugins' mob caps (`None`: the configured one).
    pub caps: [Option<i32>; 7],
    /// Plugins' ticks between spawn rounds (`Some(0)`: none; `None`: the configured ones).
    pub intervals: [Option<u32>; 7],
    /// Whether monsters spawn.
    pub monsters: bool,
    /// Whether all other mobs spawn.
    pub animals: bool,
    /// `world_gen_settings.dat`'s `bonus_chest`.
    pub bonus_chest: bool,
    /// `max-tnt-per-tick` (`None`: no limit), until the next config reload the plugins'.
    pub max_tnt_per_tick: Option<u32>,
}

impl Default for Spawning {
    fn default() -> Self {
        Spawning {
            configured_caps: [0; 7],
            configured_intervals: [1; 7],
            caps: [None; 7],
            intervals: [None; 7],
            monsters: true,
            animals: true,
            bonus_chest: false,
            max_tnt_per_tick: None,
        }
    }
}

impl Spawning {
    /// Takes over configured values; the plugins' caps and intervals stay.
    pub fn configure(&mut self, caps: [i32; 7], intervals: [u16; 7], max_tnt: Option<u32>) {
        self.configured_caps = caps;
        self.configured_intervals = intervals;
        self.max_tnt_per_tick = max_tnt;
    }

    /// The mob cap of a category.
    pub fn cap(&self, category: usize) -> Option<i32> {
        let configured = *self.configured_caps.get(category)?;
        Some(self.caps[category].unwrap_or(configured))
    }

    /// The ticks between spawn rounds of a category (0: off).
    pub fn interval(&self, category: usize) -> Option<u32> {
        let configured = u32::from(*self.configured_intervals.get(category)?);
        Some(self.intervals[category].unwrap_or(configured))
    }
}
