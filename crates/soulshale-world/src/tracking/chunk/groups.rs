//! Pair checks of a crowd by groups of chunks.
//!
//! In a crowd nearly every pair check of a moved player finds what it found last tick. The
//! viewers of a chunk are one group here, as are the tracked entities of a chunk with the same
//! range, each with the bounds of what [`is_visible`] reads of them. Most pairs of groups are
//! wholly in or out of sight: they are worked out once per pair of groups, and each member
//! compares what it saw with that as bits, 64 pairs at once. Only the pairs of groups on the
//! edge are checked one by one. The caller puts what changes in the order of the check of each
//! pair, which the packets follow.

use rustc_hash::FxHashMap;
use soulshale_base::Vec3;

use super::square::{cell_of, in_square};
use super::visible::is_visible;
use super::{ChunkTracker, SlotSet, Target, ViewerState, index, map_parts};
use crate::entity::{EntityFlags, EntityId};
use crate::tracking::{TrackerInput, TrackerSettings};

/// What a viewer's re-check reads of one tracked entity this update ([`super::ChunkTracker::lite`]).
#[derive(Clone, Copy, Debug)]
pub(super) struct Lite {
    /// The update it was last tracked in ([`super::Tracked::stamp`]).
    pub(super) stamp: u32,
    pub(super) id: EntityId,
    pub(super) target: Target,
}

/// The records the re-checks read, by entity index, in one pass over the rows.
pub(super) fn fill_lite(
    lite: &mut Vec<Lite>,
    input: &TrackerInput<'_>,
    settings: &TrackerSettings,
    stamp: u32,
) {
    let core = input.entities.columns();
    for row in 0..core.id.len() {
        let id = core.id[row];
        let i = index(id) as usize;
        let entry = Lite {
            stamp,
            id,
            target: Target::new(input, settings, row),
        };
        if lite.len() <= i {
            // Indices without an entity this update: an older stamp.
            let stale = Lite {
                stamp: stamp.wrapping_sub(1),
                ..entry
            };
            lite.resize(i + 1, stale);
        }
        lite[i] = entry;
    }
}

/// The bounds `[min, max]` of the numbers of a group.
type Span<T> = [T; 2];

/// The least and the greatest distance between a number in `a` and one in `b`. The subtraction
/// of two positions rounds monotonically, so no pair is outside, rounded as [`is_visible`] does.
#[inline]
fn gap(a: Span<f64>, b: Span<f64>) -> Span<f64> {
    let far = (a[1] - b[0]).max(b[1] - a[0]);
    [(a[0] - b[1]).max(b[0] - a[1]).max(0.0), far]
}

/// [`gap`] of the chunks of `a` to the chunk `b`.
#[inline]
fn chunk_gap(a: Span<i32>, b: i32) -> Span<i32> {
    let far = (a[1] - b).max(b - a[0]);
    [(a[0] - b).max(b - a[1]).max(0), far]
}

#[inline]
fn join<T: PartialOrd + Copy>(a: Span<T>, b: Span<T>) -> Span<T> {
    let min = if b[0] < a[0] { b[0] } else { a[0] };
    let max = if b[1] > a[1] { b[1] } else { a[1] };
    [min, max]
}

/// Viewers of one chunk, or a single one: the bounds of what [`is_visible`] reads of them.
#[derive(Clone, Copy, Debug)]
struct Viewers {
    x: Span<f64>,
    z: Span<f64>,
    center_x: Span<i32>,
    center_z: Span<i32>,
    view_distance: Span<i32>,
    /// The smallest of [`crate::tracking::Viewer::sent_radius`].
    sent_radius: i32,
    /// None is told what to see, and every position is a number.
    plain: bool,
}

impl Viewers {
    fn of(state: &ViewerState) -> Viewers {
        let view = &state.view;
        Viewers {
            x: [state.pos.x; 2],
            z: [state.pos.z; 2],
            center_x: [view.view_center.x; 2],
            center_z: [view.view_center.z; 2],
            view_distance: [view.view_distance; 2],
            sent_radius: view.sent_radius,
            plain: !state.filtered && is_number(state.pos),
        }
    }
}

/// Tracked entities of one chunk with the same range, or a single one.
#[derive(Clone, Copy, Debug)]
struct Targets {
    x: Span<f64>,
    z: Span<f64>,
    chunk: [i32; 2],
    range: f64,
    /// All are shown to every viewer that is not told otherwise, and every position is a number.
    plain: bool,
}

impl Targets {
    fn of(target: &Target) -> Targets {
        let has = |flag| target.flags.contains(flag);
        let special = has(EntityFlags::SPECTATOR)
            || has(EntityFlags::CAMERA_ELSEWHERE)
            || has(EntityFlags::HIDDEN_BY_DEFAULT);
        Targets {
            x: [target.pos.x; 2],
            z: [target.pos.z; 2],
            chunk: [target.chunk.x, target.chunk.z],
            range: target.range,
            plain: !special && is_number(target.pos),
        }
    }
}

fn is_number(pos: Vec3) -> bool {
    pos.x.is_finite() && pos.z.is_finite()
}

/// Whether all of `viewers` see all of `targets` (or none sees any), as [`is_visible`] would
/// say of each pair; `None` if the pairs may differ.
#[inline]
fn sight(viewers: &Viewers, targets: &Targets) -> Option<bool> {
    if !viewers.plain || !targets.plain {
        return None;
    }
    let (x, z) = (gap(viewers.x, targets.x), gap(viewers.z, targets.z));
    let range = targets.range * targets.range;
    let dx = chunk_gap(viewers.center_x, targets.chunk[0]);
    let dz = chunk_gap(viewers.center_z, targets.chunk[1]);
    if targets.range <= 0.0
        || x[0] * x[0] + z[0] * z[0] > range
        || !in_view(dx[0], dz[0], viewers.view_distance[1])
    {
        return Some(false);
    }
    let all = x[1] * x[1] + z[1] * z[1] <= range
        && in_view(dx[1], dz[1], viewers.view_distance[0])
        && dx[1].max(dz[1]) < viewers.sent_radius;
    all.then_some(true)
}

/// [`crate::tracking::Viewer::sees_chunk`] of a chunk this far from the view's centre.
#[inline]
fn in_view(dx: i32, dz: i32, view_distance: i32) -> bool {
    let (dx, dz) = (i64::from((dx - 1).max(0)), i64::from((dz - 1).max(0)));
    let distance = i64::from(view_distance);
    dx * dx + dz * dz < distance * distance
}

/// The groups of one side.
#[derive(Debug)]
struct Side<G> {
    groups: Vec<G>,
    /// The members of each group: its end in `members`.
    ends: Vec<usize>,
    /// Viewer slots or entity indices, by group.
    members: Vec<u32>,
    /// The group of each viewer slot or entity index.
    group_of: Vec<u32>,
}

impl<G> Side<G> {
    /// Groups the members in `order` (sorted) by their keys.
    fn new<K: PartialEq + Copy>(
        order: &[(K, u32)],
        of: impl Fn(u32) -> Option<G>,
        add: impl Fn(&mut G, G),
    ) -> Side<G> {
        let mut side = Side {
            groups: Vec::new(),
            ends: Vec::new(),
            members: Vec::with_capacity(order.len()),
            group_of: Vec::new(),
        };
        let mut last = None;
        for &(key, member) in order {
            let Some(one) = of(member) else {
                continue;
            };
            match (side.groups.last_mut(), side.ends.last_mut()) {
                (Some(group), Some(end)) if last == Some(key) => {
                    add(group, one);
                    *end += 1;
                }
                _ => {
                    side.groups.push(one);
                    side.ends.push(side.members.len() + 1);
                }
            }
            last = Some(key);
            side.members.push(member);
            let at = member as usize;
            if side.group_of.len() <= at {
                side.group_of.resize(at + 1, u32::MAX);
            }
            side.group_of[at] = u32::try_from(side.groups.len() - 1).unwrap_or(u32::MAX);
        }
        side
    }

    fn members(&self, group: usize) -> &[u32] {
        let start = group.checked_sub(1).map_or(0, |g| self.ends[g]);
        &self.members[start..self.ends[group]]
    }

    /// What a group of the other side sees of this side, or is seen by.
    fn view(&self, sight: impl Fn(&G) -> Option<bool>) -> View {
        let words = self.group_of.len().div_ceil(64);
        let mut view = View {
            visible: vec![0; words],
            settled: vec![0; words],
            edge: Vec::new(),
        };
        for (group, at) in self.groups.iter().zip(0u32..) {
            let Some(visible) = sight(group) else {
                view.edge.push(at);
                continue;
            };
            for &member in self.members(at as usize) {
                let (word, bit) = (member as usize / 64, 1 << (member % 64));
                view.settled[word] |= bit;
                if visible {
                    view.visible[word] |= bit;
                }
            }
        }
        view
    }

    /// Appends to `out` the members for which `seen` is not what `view` says; for a group on
    /// the edge what `sight` says of it, or else `visible` of each member. `own` is the member
    /// that is the other side itself.
    #[inline]
    fn changes(
        &self,
        view: &View,
        (seen, own): (&SlotSet, u32),
        out: &mut Vec<u32>,
        sight: impl Fn(&G) -> Option<bool>,
        visible: impl Fn(u32) -> bool,
    ) {
        for ((visible, settled), word) in view.visible.iter().zip(&view.settled).zip(0u32..) {
            let mut bits = (seen.word(word as usize) ^ visible) & settled;
            while bits != 0 {
                out.push(word * 64 + bits.trailing_zeros());
                bits &= bits - 1;
            }
        }
        for &group in &view.edge {
            let group = group as usize;
            let all = sight(&self.groups[group]);
            out.extend(self.members(group).iter().filter(|&&member| {
                seen.contains(member) != all.unwrap_or_else(|| visible(member))
            }));
        }
        out.retain(|&member| member != own);
    }
}

/// What one group sees of the other side, or is seen by, as bits by its members.
#[derive(Debug)]
struct View {
    visible: Vec<u64>,
    /// The members of the groups that are wholly in or out of sight.
    settled: Vec<u64>,
    /// The other groups.
    edge: Vec<u32>,
}

/// The groups of this update.
#[derive(Debug)]
pub(super) struct Groups {
    viewers: Side<Viewers>,
    targets: Side<Targets>,
    /// Who sees each group of `targets`, and what each group of `viewers` sees.
    seen_by: Vec<View>,
    sees: Vec<View>,
}

impl ChunkTracker {
    /// The groups of a crowd whose moved viewers have many others around them ([`Groups`]),
    /// with the records of this update in [`Self::lite`].
    pub(super) fn groups(&mut self, input: &TrackerInput<'_>) -> Option<Groups> {
        if self.crowd.is_some() || self.moved.len() < self.group_from {
            return None;
        }
        let near = self.moved.iter().filter_map(|&slot| {
            let square = self.viewers.get(slot as usize)?.as_ref()?.square?;
            self.nearby.get(&cell_of(square)).map(Vec::len)
        });
        let checks = if self.group_from == 1 {
            usize::MAX
        } else {
            near.sum()
        };
        if checks < 4 * (self.viewers.len() + input.entities.len()) {
            return None;
        }
        fill_lite(&mut self.lite, input, &self.settings, self.stamp);
        Groups::new(input, &self.viewers, &self.lite, self.stamp, checks)
    }
}

impl Groups {
    /// The groups of the viewers and of the entities in `lite` tracked at `stamp`; `None` if
    /// working out their pairs costs more than the `checks` pairs of this update.
    fn new(
        input: &TrackerInput<'_>,
        viewers: &[Option<ViewerState>],
        lite: &[Lite],
        stamp: u32,
        checks: usize,
    ) -> Option<Groups> {
        let present = (0u32..).zip(viewers);
        let mut order: Vec<(i64, u32)> = present
            .filter_map(|(slot, state)| Some((state.as_ref()?.square?.as_long(), slot)))
            .collect();
        order.sort_unstable();
        let viewers = Side::new(
            &order,
            |slot| Some(Viewers::of(viewers.get(slot as usize)?.as_ref()?)),
            |group, one| {
                group.x = join(group.x, one.x);
                group.z = join(group.z, one.z);
                group.center_x = join(group.center_x, one.center_x);
                group.center_z = join(group.center_z, one.center_z);
                group.view_distance = join(group.view_distance, one.view_distance);
                group.sent_radius = group.sent_radius.min(one.sent_radius);
                group.plain &= one.plain;
            },
        );
        if viewers.groups.len().pow(2) * 4 > checks {
            return None;
        }
        let present = (0u32..).zip(lite).filter(|(_, entry)| entry.stamp == stamp);
        let mut order: Vec<((i64, u64), u32)> = present
            .map(|(i, Lite { target, .. })| ((target.chunk.as_long(), target.range.to_bits()), i))
            .collect();
        order.sort_unstable();
        let targets = Side::new(
            &order,
            |i| Some(Targets::of(&lite.get(i as usize)?.target)),
            |group, one| {
                group.x = join(group.x, one.x);
                group.z = join(group.z, one.z);
                group.plain &= one.plain;
            },
        );
        let pairs = viewers.groups.len() * targets.groups.len();
        if pairs * 4 > checks {
            return None;
        }
        let (mut seen_by, mut sees) = (Vec::new(), Vec::new());
        map_parts(input, pairs, &targets.groups, &mut seen_by, |part, out| {
            out.extend((part.iter()).map(|group| viewers.view(|v| sight(v, group))));
        });
        map_parts(input, pairs, &viewers.groups, &mut sees, |part, out| {
            out.extend((part.iter()).map(|group| targets.view(|t| sight(group, t))));
        });
        Some(Groups {
            viewers,
            targets,
            seen_by,
            sees,
        })
    }

    /// Puts the slots of the viewers that see the entity `i` now but are not in `seen`, or the
    /// other way round, into `out`; false if the entity has no group. `own` is the slot of its
    /// own viewer.
    pub(super) fn viewers_changed(
        &self,
        input: &TrackerInput<'_>,
        viewers: &[Option<ViewerState>],
        (i, target): (u32, &Target),
        (seen, own): (&SlotSet, u32),
        out: &mut Vec<u32>,
    ) -> bool {
        out.clear();
        let group = self.targets.group_of.get(i as usize);
        let Some(view) = group.and_then(|&g| self.seen_by.get(g as usize)) else {
            return false;
        };
        let one = Targets::of(target);
        let visible = |slot: u32| {
            let state = viewers.get(slot as usize).and_then(Option::as_ref);
            state.is_some_and(|state| is_visible(input, target, state))
        };
        (self.viewers).changes(view, (seen, own), out, |group| sight(group, &one), visible);
        true
    }

    /// Puts the entities that the viewer in `slot` sees now but did not, or the other way
    /// round, into `out`; false if it has no group.
    pub(super) fn targets_changed(
        &self,
        input: &TrackerInput<'_>,
        lite: &[Lite],
        state: &ViewerState,
        slot: u32,
        out: &mut Vec<u32>,
    ) -> bool {
        out.clear();
        let group = self.viewers.group_of.get(slot as usize);
        let Some(view) = group.and_then(|&g| self.sees.get(g as usize)) else {
            return false;
        };
        let one = Viewers::of(state);
        let own = index(state.entity);
        let visible = |i: u32| {
            let entry = lite.get(i as usize);
            entry.is_some_and(|entry| is_visible(input, &entry.target, state))
        };
        let seen = (&state.viewing, own);
        (self.targets).changes(view, seen, out, |group| sight(&one, group), visible);
        true
    }
}

/// Puts the entities in the order in which the check of each pair visits them: chunk by chunk
/// of the viewer's square, then those it sees outside of it.
pub(super) fn in_candidate_order(
    by_chunk: &FxHashMap<i64, Vec<u32>>,
    lite: &[Lite],
    radius: i32,
    state: &ViewerState,
    entities: &mut [u32],
) {
    if entities.len() < 2 {
        return;
    }
    entities.sort_by_cached_key(|&i| {
        let chunk = lite.get(i as usize).map(|entry| entry.target.chunk);
        let inside = chunk.filter(|&c| state.square.is_some_and(|s| in_square(s, radius, c)));
        let at = inside.and_then(|chunk| {
            let list = by_chunk.get(&chunk.as_long())?;
            Some((chunk.x, chunk.z, list.iter().position(|&e| e == i)?))
        });
        (at.is_none(), at, i)
    });
}
