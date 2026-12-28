//! The tick rate and tick times of `tps`, `mspt` and `soulshale status`.

use soulshale_protocol::text::style;
use soulshale_protocol::text::{Color, Component, NamedColor};

use super::{arg, field, lines_hover, t};
use crate::global::Global;
use crate::tick_rate::TickWindow;

/// The windows of `tps`, `mspt` and `soulshale status`: label and ticks (at 20 ticks per second).
const WINDOWS: [(&str, usize); 3] = [("5s", 100), ("1m", 1200), ("5m", 6000)];

/// The tick windows and the target tick rate.
pub(super) fn windows(global: &Global) -> (Vec<TickWindow>, f64) {
    let times = global
        .ticking
        .tick_times
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let windows = WINDOWS
        .iter()
        .map(|(_, ticks)| times.window(*ticks).unwrap_or(EMPTY))
        .collect();
    drop(times);
    (windows, f64::from(global.ticking.tick_rate().tick_rate()))
}

const EMPTY: TickWindow = TickWindow {
    ticks: 0,
    tps: 0.0,
    mean: 0.0,
    p50: 0.0,
    p95: 0.0,
    max: 0.0,
    min: 0.0,
};

/// How good a value is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rating {
    Good,
    Fair,
    Bad,
}

impl Rating {
    /// Its colour in `tps` and `mspt`, which look like Paper's.
    fn paper(self) -> Color {
        Color::Named(match self {
            Rating::Good => NamedColor::Green,
            Rating::Fair => NamedColor::Yellow,
            Rating::Bad => NamedColor::Red,
        })
    }
}

/// A TPS value like Paper's: at most the tick rate (`*` when above it), rated.
fn tps_value(tps: f64, rate: f64) -> (String, Rating) {
    let shown = tps.min(rate);
    let text = format!("{}{shown:.2}", if tps > rate * 1.05 { "*" } else { "" });
    let rating = if shown >= rate * 0.9 {
        Rating::Good
    } else if shown >= rate * 0.75 {
        Rating::Fair
    } else {
        Rating::Bad
    };
    (text, rating)
}

/// Milliseconds rated by the share of the tick budget.
fn ms_value(ms: f64, rate: f64) -> (String, Rating) {
    let budget = 1000.0 / rate.max(0.1);
    let rating = if ms < budget * 0.6 {
        Rating::Good
    } else if ms <= budget {
        Rating::Fair
    } else {
        Rating::Bad
    };
    (format!("{ms:.1}"), rating)
}

/// Paper's `tps` line.
pub(super) fn tps_line(windows: &[TickWindow], rate: f64) -> Component {
    let args = windows
        .iter()
        .map(|w| {
            let (text, rating) = tps_value(w.tps, rate);
            arg(style::colored(text, rating.paper()))
        })
        .collect();
    style::text(t("tps", "TPS from last 5s, 1m, 5m: %s, %s, %s", args))
}

/// Paper's `mspt`: average, minimum and maximum per window.
pub(super) fn mspt_lines(windows: &[TickWindow], rate: f64) -> Vec<Component> {
    const GOLD: Color = Color::Named(NamedColor::Gold);
    let ms = |ms: f64| {
        let (text, rating) = ms_value(ms, rate);
        style::colored(text, rating.paper())
    };
    let mut line = style::colored("◴ ", GOLD);
    for (i, w) in windows.iter().enumerate() {
        if i > 0 {
            line = line.append(style::colored(", ", style::MARKS));
        }
        line = line
            .append(ms(w.mean))
            .append(style::colored("/", style::MARKS))
            .append(ms(w.min))
            .append(style::colored("/", style::MARKS))
            .append(ms(w.max));
    }
    vec![
        t(
            "mspt",
            "Server tick times (avg/min/max) from last 5s, 1m, 5m:",
            vec![],
        )
        .color(GOLD),
        line,
    ]
}

/// The TPS and MSPT of `status` over the last 5 seconds, 1 and 5 minutes; slow ones red.
pub(super) fn tick_lines(global: &Global) -> [Component; 2] {
    let (windows, rate) = windows(global);
    let shown = |(text, rating): (String, Rating)| style::measured(text, rating == Rating::Bad);
    let details: Vec<String> = WINDOWS
        .iter()
        .zip(&windows)
        .map(|((label, _), w)| {
            format!(
                "{label}: avg {:.1}, p50 {:.1}, p95 {:.1}, max {:.1} ms, {} ticks",
                w.mean, w.p50, w.p95, w.max, w.ticks
            )
        })
        .collect();
    [
        lines_hover(
            field(
                "status.tps",
                "TPS",
                style::joined(windows.iter().map(|w| shown(tps_value(w.tps, rate)))),
            ),
            &["Last 5s, 1m, 5m".to_owned()],
        ),
        lines_hover(
            field(
                "status.mspt",
                "MSPT",
                style::joined(windows.iter().map(|w| shown(ms_value(w.mean, rate)))),
            ),
            &details,
        ),
    ]
}
