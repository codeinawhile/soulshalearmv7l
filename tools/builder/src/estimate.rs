//! How long the server build still takes: cargo's compile units weighted by their usual cost, and
//! the timelines of earlier successful builds (the median of the last few, clean and warm apart).
//! Without such a build there is no estimate: on a first build the speed of the machine is unknown.

use serde::{Deserialize, Serialize};

/// Checkpoints of a timeline: the seconds at weighted progress 0, 1/MARKS, …, 1.
pub const MARKS: usize = 20;
/// Successful builds kept per profile and kind.
const KEEP: usize = 5;
/// A crate of the workspace itself costs this many dependency crates (larger, all optimised).
const OWN_WEIGHT: f32 = 6.0;

/// One successful build's compile step.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Record {
    /// Most units were up to date (the build folder was warm).
    pub warm: bool,
    pub units: usize,
    pub marks: Vec<u32>,
}

/// Adds a build, keeping the newest [`KEEP`] of its kind.
pub fn push(history: &mut Vec<Record>, rec: Record) {
    let warm = rec.warm;
    history.push(rec);
    while history.iter().filter(|r| r.warm == warm).count() > KEEP {
        if let Some(i) = history.iter().position(|r| r.warm == warm) {
            history.remove(i);
        }
    }
}

/// The median timeline of the kept builds of one kind; `None` without any.
pub fn median(history: &[Record], warm: bool) -> Option<Vec<u32>> {
    let runs: Vec<&Record> = history
        .iter()
        .filter(|r| r.warm == warm && r.marks.len() == MARKS + 1)
        .collect();
    if runs.is_empty() {
        return None;
    }
    Some(
        (0..=MARKS)
            .map(|i| {
                let mut v: Vec<u32> = runs.iter().map(|r| r.marks[i]).collect();
                v.sort_unstable();
                v[v.len() / 2]
            })
            .collect(),
    )
}

/// Seconds a build following `timeline` still takes at weighted progress `frac`.
pub fn left(timeline: &[u32], frac: f32) -> f32 {
    if timeline.len() != MARKS + 1 {
        return 0.0;
    }
    let pos = frac.clamp(0.0, 1.0) * MARKS as f32;
    let i = (pos as usize).min(MARKS - 1);
    let (a, b) = (timeline[i] as f32, timeline[i + 1] as f32);
    let at = a + (b - a) * (pos - i as f32);
    (timeline[MARKS] as f32 - at).max(0.0)
}

/// The weighted progress of a running compile.
pub struct Meter {
    total: f32,
    done: f32,
    link: f32,
    units: usize,
    seen: usize,
    fresh: usize,
    marks: Vec<u32>,
}

impl Meter {
    /// `units` compile units, `own` of them of the workspace; the final link costs `link` times
    /// all of them.
    pub fn new(units: usize, own: usize, link: f32) -> Self {
        let own = own.min(units);
        let units_w = (units - own) as f32 + own as f32 * OWN_WEIGHT;
        Self {
            total: (units_w * (1.0 + link)).max(1.0),
            done: 0.0,
            link: units_w * link,
            units,
            seen: 0,
            fresh: 0,
            marks: vec![0],
        }
    }

    /// Counts a finished unit at `secs` into the compile; returns the weighted progress.
    pub fn unit(&mut self, own: bool, binary: bool, fresh: bool, secs: f32) -> f32 {
        self.seen += 1;
        self.fresh += usize::from(fresh);
        self.done += if own { OWN_WEIGHT } else { 1.0 };
        if binary {
            self.done += self.link;
        }
        let frac = self.frac();
        while self.marks.len() <= MARKS && self.marks.len() as f32 <= frac * MARKS as f32 {
            self.marks.push(secs as u32);
        }
        frac
    }

    /// Units finished so far.
    pub fn seen(&self) -> usize {
        self.seen
    }

    pub fn frac(&self) -> f32 {
        (self.done / self.total).min(1.0)
    }

    /// Whether the build so far is a warm one: more units up to date than compiled. Before any
    /// unit, `guess` (the build folder exists).
    pub fn warm(&self, guess: bool) -> bool {
        let built = self.seen - self.fresh;
        if built * 2 > self.units {
            return false;
        }
        if self.fresh * 2 > self.units {
            return true;
        }
        guess
    }

    /// The record of the finished compile that took `secs`.
    pub fn finish(mut self, secs: f32) -> Record {
        self.marks.resize(MARKS + 1, secs as u32);
        self.marks[MARKS] = secs as u32;
        Record {
            warm: self.fresh * 2 >= self.seen.max(1),
            units: self.seen,
            marks: self.marks,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(warm: bool, total: u32) -> Record {
        Record {
            warm,
            units: 10,
            marks: (0..=MARKS as u32)
                .map(|i| total * i / MARKS as u32)
                .collect(),
        }
    }

    #[test]
    fn median_keeps_kinds_apart_and_drops_old_builds() {
        let mut h = Vec::new();
        assert!(median(&h, false).is_none());
        for t in [100, 900, 300, 200, 400, 500] {
            push(&mut h, rec(false, t));
        }
        push(&mut h, rec(true, 20));
        // 100 is dropped; the median of 900, 300, 200, 400, 500 is 400.
        assert_eq!(median(&h, false).map(|m| m[MARKS]), Some(400));
        assert_eq!(median(&h, true).map(|m| m[MARKS]), Some(20));
        assert_eq!(left(&median(&h, false).unwrap_or_default(), 0.5), 200.0);
    }

    #[test]
    fn link_weighs_the_last_unit() {
        let mut m = Meter::new(4, 1, 1.0);
        for _ in 0..3 {
            m.unit(false, false, false, 1.0);
        }
        // 3 of 9 + 9 weighted: the own crate and its link are still to come.
        assert!((m.frac() - 3.0 / 18.0).abs() < 1e-6);
        assert_eq!(m.unit(true, true, false, 9.0), 1.0);
        let r = m.finish(10.0);
        assert!(!r.warm);
        assert_eq!((r.units, r.marks.len(), r.marks[MARKS]), (4, MARKS + 1, 10));
    }
}
