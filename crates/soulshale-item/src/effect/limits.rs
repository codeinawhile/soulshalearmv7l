//! The range each attribute's value is clamped to (`RangedAttribute`).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use soulshale_data::entity::ATTRIBUTE_RANGES;

use super::attribute::Attribute;

/// The highest value of every attribute (`RangedAttribute.maxValue`), by registry id; the
/// lowest ones are Vanilla's and never change.
///
/// A handle on one table: the server makes and owns it (Vanilla's values, then those of
/// `[attributes.max]`), every world has a clone, and an entity gets one when it is loaded or
/// enters a world ([`super::attribute::Modifiers::set_limits`]). The default is a table of its
/// own with Vanilla's values. Base values and modifiers are kept as they were set, only what is computed from
/// them is clamped here. A plugin may change a maximum while the worlds tick: the values
/// computed from then on use it, as on Paper.
#[derive(Clone)]
pub struct AttributeLimits(Arc<[AtomicU64; ATTRIBUTE_RANGES.len()]>);

impl Default for AttributeLimits {
    fn default() -> Self {
        AttributeLimits(Arc::new(
            ATTRIBUTE_RANGES.map(|(_, max)| AtomicU64::new(max.to_bits())),
        ))
    }
}

impl std::fmt::Debug for AttributeLimits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AttributeLimits").finish_non_exhaustive()
    }
}

/// Vanilla's minimum and maximum of `attribute`.
#[inline]
pub(super) fn vanilla(attribute: Attribute) -> (f64, f64) {
    ATTRIBUTE_RANGES
        .get(usize::from(attribute.0))
        .copied()
        .unwrap_or((f64::MIN, f64::MAX))
}

/// `RangedAttribute.sanitizeValue`: NaN becomes the minimum, the rest is clamped.
#[inline]
pub(super) fn clamp(value: f64, min: f64, max: f64) -> f64 {
    if value.is_nan() || value < min {
        min
    } else if value > max {
        max
    } else {
        value
    }
}

/// The same table.
impl PartialEq for AttributeLimits {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl AttributeLimits {
    /// Minimum and maximum of `attribute`.
    #[inline]
    pub fn range(&self, attribute: Attribute) -> (f64, f64) {
        let id = usize::from(attribute.0);
        match (ATTRIBUTE_RANGES.get(id), self.0.get(id)) {
            // Each maximum stands alone: nothing else is published with it.
            (Some(&(min, _)), Some(max)) => (min, f64::from_bits(max.load(Ordering::Relaxed))),
            _ => (f64::MIN, f64::MAX),
        }
    }

    /// `RangedAttribute.sanitizeValue`: NaN becomes the minimum, the rest is clamped.
    #[inline]
    pub fn sanitize(&self, attribute: Attribute, value: f64) -> f64 {
        let (min, max) = self.range(attribute);
        clamp(value, min, max)
    }

    /// Sets the maximum of `attribute` for every world of the server; `false` (and nothing
    /// changes) when it is not finite or below the minimum.
    pub fn set_max(&self, attribute: Attribute, max: f64) -> bool {
        let id = usize::from(attribute.0);
        let (Some((min, _)), Some(slot)) = (ATTRIBUTE_RANGES.get(id), self.0.get(id)) else {
            return false;
        };
        if !max.is_finite() || max < *min {
            return false;
        }
        slot.store(max.to_bits(), Ordering::Relaxed);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_changed_maximum_counts_for_every_handle() {
        let limits = AttributeLimits::default();
        let world = limits.clone();
        assert_eq!(world.sanitize(Attribute::MAX_HEALTH, 5000.0), 1024.0);
        assert!(limits.set_max(Attribute::MAX_HEALTH, 4000.0));
        assert_eq!(world.sanitize(Attribute::MAX_HEALTH, 5000.0), 4000.0);
        assert_eq!(world.sanitize(Attribute::MAX_HEALTH, 0.0), 1.0);
        assert_eq!(world.sanitize(Attribute::MAX_HEALTH, f64::NAN), 1.0);
        for refused in [f64::NAN, f64::INFINITY, 0.5] {
            assert!(!limits.set_max(Attribute::MAX_HEALTH, refused));
        }
        assert_eq!(world.range(Attribute::MAX_HEALTH), (1.0, 4000.0));
        let own = AttributeLimits::default();
        assert_eq!(own.range(Attribute::MAX_HEALTH), (1.0, 1024.0));
    }
}
