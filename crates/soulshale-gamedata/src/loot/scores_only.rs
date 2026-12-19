//! Which named predicates read nothing but scores ([`LootTables::reads_only_scores`]): a test of
//! such a predicate needs neither the level nor the facts of the entities.

use super::{Cond, EntityTarget, IntProvider, IntRange, LootTables, ScoreTarget};

/// How deep named predicates and providers are followed before the answer is "no".
const MAX_DEPTH: u32 = 16;

impl LootTables {
    /// Whether testing the named predicate reads only the context's scores of `this` and of
    /// fixed holders, constants and such predicates: no level, no entity facts, no random.
    pub fn reads_only_scores(&self, id: &str) -> bool {
        self.predicate_ids
            .get(id)
            .and_then(|&i| self.scores_only.get(usize::try_from(i).ok()?))
            .copied()
            .unwrap_or(false)
    }

    /// [`LootTables::reads_only_scores`] of every named predicate, by index.
    pub(super) fn find_scores_only(&self) -> Box<[bool]> {
        self.predicates
            .iter()
            .map(|c| self.cond_scores_only(c, 0))
            .collect()
    }

    fn cond_scores_only(&self, cond: &Cond, depth: u32) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        let deeper = depth.saturating_add(1);
        match cond {
            Cond::Const(_) => true,
            Cond::Inverted(c) => self.cond_scores_only(c, deeper),
            Cond::AnyOf(all) | Cond::AllOf(all) => {
                all.iter().all(|c| self.cond_scores_only(c, deeper))
            }
            Cond::Ref(i) => usize::try_from(*i)
                .ok()
                .and_then(|i| self.predicates.get(i))
                .is_some_and(|c| self.cond_scores_only(c, deeper)),
            Cond::Scores(EntityTarget::This, scores) => scores
                .iter()
                .all(|(_, range)| self.range_scores_only(range, deeper)),
            Cond::IntValue(value, range) => {
                self.int_scores_only(value, deeper) && self.range_scores_only(range, deeper)
            }
            _ => false,
        }
    }

    fn range_scores_only(&self, range: &IntRange, depth: u32) -> bool {
        match range {
            IntRange::Point(p) => self.int_scores_only(p, depth),
            IntRange::Line(min, max) => [min, max]
                .into_iter()
                .flatten()
                .all(|p| self.int_scores_only(p, depth)),
        }
    }

    fn int_scores_only(&self, p: &IntProvider, depth: u32) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        let deeper = depth.saturating_add(1);
        match p {
            IntProvider::Const(_) => true,
            IntProvider::Aggregate(_, all) => all.iter().all(|p| self.int_scores_only(p, deeper)),
            IntProvider::Unary(_, p) => self.int_scores_only(p, deeper),
            IntProvider::Binary(_, pair) => {
                self.int_scores_only(&pair.0, deeper) && self.int_scores_only(&pair.1, deeper)
            }
            IntProvider::Score(score) => {
                let (target, _, fallback) = &**score;
                matches!(
                    target,
                    ScoreTarget::Fixed(_) | ScoreTarget::Entity(EntityTarget::This)
                ) && self.int_scores_only(fallback, deeper)
            }
            IntProvider::Conditional(c) => {
                let (cond, on_true, on_false) = &**c;
                self.cond_scores_only(cond, deeper)
                    && self.int_scores_only(on_true, deeper)
                    && self.int_scores_only(on_false, deeper)
            }
            IntProvider::Ref(i) => usize::try_from(*i)
                .ok()
                .and_then(|i| self.int_providers.get(i))
                .is_some_and(|p| self.int_scores_only(p, deeper)),
            _ => false,
        }
    }
}
