//! Flags and counts of entities that `entities.get` and `get_many` tagged as
//! [`value_tag::FLOAT`] before `soulshale.entities` [`SINCE`]: a plugin built before it still
//! gets them so.

use std::sync::atomic::Ordering;

use soulshale_abi::entities::prop;
use soulshale_abi::{Ctx, Value, value_tag};

/// The first minor version of `soulshale.entities` whose plugins get their own tags.
pub(crate) const SINCE: u16 = 38;

fn was_float(p: u32) -> bool {
    matches!(
        p,
        prop::GLIDING
            | prop::SWIMMING
            | prop::TAMED
            | prop::PLAYING_DEAD
            | prop::SHIVERING
            | prop::CHARGING
            | prop::SPELL
            | prop::ANGER_END
    )
}

/// Tags the `values` of `props` as the plugin of `raw` knows them.
#[allow(
    clippy::cast_precision_loss,
    reason = "game times and flags are far inside f64's exact integers"
)]
pub(crate) fn as_asked(raw: Ctx, props: &[u32], values: &mut [Value]) {
    if !props.iter().any(|&p| was_float(p)) || knows(raw) {
        return;
    }
    for (_, value) in (props.iter().zip(values)).filter(|(p, _)| was_float(**p)) {
        if matches!(value.tag, value_tag::BOOL | value_tag::INT) {
            value.tag = value_tag::FLOAT;
            value.f = value.i as f64;
            value.i = 0;
        }
    }
}

/// Whether the plugin of `raw` asked for a version that knows their own tags.
fn knows(raw: Ctx) -> bool {
    let mut minor = 0;
    let known = super::with_context(raw, |ctx| {
        minor = ctx.plugin.entities_minor.load(Ordering::Acquire);
        Ok(())
    });
    known.is_ok() && minor >= SINCE
}
