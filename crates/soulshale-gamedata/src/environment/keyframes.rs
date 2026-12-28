//! The keyframes of a timeline's track (`KeyframeTrackSampler`).

use super::Easing;

/// `KeyframeTrackSampler.Segment`.
#[derive(Clone, Copy, Debug)]
struct Segment<A> {
    easing: Easing,
    from: A,
    from_ticks: i32,
    to: A,
    to_ticks: i32,
}

/// The baked keyframes of a track with the modifier arguments `A`.
#[derive(Clone, Debug)]
pub(super) struct Keyframes<A> {
    segments: Box<[Segment<A>]>,
    period: Option<i32>,
}

impl<A: Copy> Keyframes<A> {
    /// `KeyframeTrackSampler.bakeSegments`; `None` without keyframes.
    pub(super) fn bake(
        easing: Easing,
        keyframes: &[(i32, A)],
        period: Option<i32>,
    ) -> Option<Keyframes<A>> {
        let (&first, &last) = (keyframes.first()?, keyframes.last()?);
        let segment = |from: (i32, A), from_ticks, to: (i32, A), to_ticks| Segment {
            easing,
            from: from.1,
            from_ticks,
            to: to.1,
            to_ticks,
        };
        let mut segments = Vec::new();
        if keyframes.len() == 1 {
            segments.push(Segment {
                easing: Easing::Named(|_| 0.0),
                from: first.1,
                from_ticks: 0,
                to: first.1,
                to_ticks: 0,
            });
        } else {
            if let Some(p) = period {
                segments.push(segment(last, last.0 - p, first, first.0));
            }
            for pair in keyframes.windows(2) {
                segments.push(segment(pair[0], pair[0].0, pair[1], pair[1].0));
            }
            if let Some(p) = period {
                segments.push(segment(last, last.0, first, first.0 + p));
            }
        }
        Some(Keyframes {
            segments: segments.into(),
            period,
        })
    }

    /// `KeyframeTrackSampler.sample(ticks)`; `None` only without segments.
    pub(super) fn sample(&self, ticks: i64, lerp: impl Fn(f32, A, A) -> A) -> Option<A> {
        let ticks = match self.period {
            Some(p) => ticks.rem_euclid(i64::from(p)),
            None => ticks,
        };
        let last = self.segments.last()?;
        let s = self
            .segments
            .iter()
            .find(|s| ticks < i64::from(s.to_ticks))
            .unwrap_or(last);
        Some(if ticks <= i64::from(s.from_ticks) {
            s.from
        } else if ticks >= i64::from(s.to_ticks) {
            s.to
        } else {
            let alpha =
                (ticks - i64::from(s.from_ticks)) as f32 / (s.to_ticks - s.from_ticks) as f32;
            lerp(s.easing.apply(alpha), s.from, s.to)
        })
    }
}
