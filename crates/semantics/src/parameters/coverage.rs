//! Overload coverage for union arguments. Each row of the argument product
//! picks one member per argument, and every row is scored the way Crystal
//! selects an overload. Calls rarely have more than a few union arguments,
//! so plain enumeration under a shared budget is enough.
use crate::analysis::{Outcome, Reason};
use microlite_types::Limits;
use std::collections::BTreeMap;

// All the overload checks in a request draw from the same reserve of
// overload scores, counted as rows times candidates.
pub(crate) struct Budget {
    scores: usize,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            scores: Limits::DISPATCH_SCORES,
        }
    }
}

impl Budget {
    fn charge(&mut self, work: usize) -> bool {
        if work > self.scores {
            Limits::hit("DISPATCH_SCORES");
            return false;
        }
        self.scores -= work;
        true
    }
}

// Each observed binding is guarded by the argument arm that produced it.
// Sharing a variable across arguments only constrains this one overload.
pub(crate) type Bindings = BTreeMap<usize, BTreeMap<String, Vec<(usize, usize)>>>;

pub(crate) struct Candidate {
    pub bindings: Bindings,
    pub shape: Option<(bool, usize)>,
    // ranks[argument][arm]. Zero means incompatible, one is a literal cast.
    pub ranks: Vec<Vec<u8>>,
}

pub(super) struct Coverage {
    pub missing: bool,
    // Reachable argument arms for each winning declaration, in argument order.
    pub winners: Vec<Option<Vec<Vec<bool>>>>,
}

pub(crate) enum Verdict<T> {
    Satisfied,
    Contradiction(T),
    Unknown,
}

// Every row of the argument product, varying the last argument fastest.
// No arguments still means one row.
fn rows(sizes: &[usize]) -> impl Iterator<Item = Vec<usize>> + '_ {
    let mut next = (!sizes.contains(&0)).then(|| vec![0; sizes.len()]);
    std::iter::from_fn(move || {
        let row = next.take()?;
        let mut following = row.clone();
        for i in (0..sizes.len()).rev() {
            following[i] += 1;
            if following[i] < sizes[i] {
                next = Some(following);
                break;
            }
            following[i] = 0;
        }
        Some(row)
    })
}

impl Candidate {
    // A free variable bound to two different types in the same row.
    fn conflicts(&self, row: &[usize]) -> bool {
        self.bindings
            .values()
            .filter(|v| v.len() > 1)
            .any(|values| {
                values
                    .values()
                    .filter(|slots| slots.iter().any(|&(i, j)| row[i] == j))
                    .nth(1)
                    .is_some()
            })
    }

    fn rank(&self, i: usize, row: &[usize]) -> u8 {
        self.ranks[i][row[i]]
    }

    // The score of a call is its weakest restriction.
    fn score(&self, row: &[usize]) -> u8 {
        if self.conflicts(row) {
            return 0;
        }
        (0..self.ranks.len())
            .map(|i| self.rank(i, row))
            .min()
            .unwrap_or(0)
    }
}

// Diagnostics need one uncovered input, never a projection of winners.
// Ranks here reject only proven mismatches.
pub(crate) fn check(candidates: &[Candidate], budget: &mut Budget) -> Outcome<Verdict<Vec<usize>>> {
    let Some(first) = candidates.first() else {
        return Outcome::complete(Verdict::Unknown);
    };
    let sizes: Vec<_> = first.ranks.iter().map(Vec::len).collect();
    let accepts = |c: &Candidate, row: &[usize]| {
        !c.conflicts(row) && (0..c.ranks.len()).all(|i| c.rank(i, row) > 0)
    };
    'rows: for row in rows(&sizes) {
        for candidate in candidates {
            if !budget.charge(1) {
                return Outcome::partial(Verdict::Unknown, Reason::DispatchBudget);
            }
            if accepts(candidate, &row) {
                continue 'rows;
            }
        }
        return Outcome::complete(Verdict::Contradiction(row));
    }
    Outcome::complete(Verdict::Satisfied)
}

pub(super) fn solve(
    candidates: &[Candidate],
    budget: &mut Budget,
    precedes: impl Fn(usize, usize) -> bool,
) -> Option<Coverage> {
    let sizes: Vec<_> = candidates.first()?.ranks.iter().map(Vec::len).collect();
    // Selecting winners requires the full product. Reserve its cost before
    // scanning any rows.
    let work = sizes
        .iter()
        .fold(candidates.len(), |n, &size| n.saturating_mul(size));
    if !budget.charge(work) {
        return None;
    }
    let mut missing = false;
    let mut winners: Vec<Option<Vec<Vec<bool>>>> = vec![None; candidates.len()];
    for row in rows(&sizes) {
        // Crystal selects before considering the result. Equal scores may tie.
        let keys: Vec<_> = candidates
            .iter()
            .map(|c| {
                let score = c.score(&row);
                (score > 0).then_some((score > 1, c.shape, score))
            })
            .collect();
        let best = keys.iter().copied().max().flatten();
        if best.is_none() {
            missing = true;
            continue;
        }
        for (id, winner) in winners.iter_mut().enumerate() {
            if keys[id] != best {
                continue;
            }
            // A common weak argument can tie the minimum scores even when
            // another parameter is strictly more specific.
            let dominated = (0..candidates.len()).any(|other| {
                if other == id || keys[other] != best {
                    return false;
                }
                let (a, b) = (&candidates[other], &candidates[id]);
                let loses = (0..sizes.len()).any(|i| a.rank(i, &row) < b.rank(i, &row));
                let improves = (0..sizes.len()).any(|i| a.rank(i, &row) > b.rank(i, &row));
                !loses && (improves || precedes(other, id))
            });
            if !dominated {
                let axes =
                    winner.get_or_insert_with(|| sizes.iter().map(|&n| vec![false; n]).collect());
                for (axis, &arm) in axes.iter_mut().zip(&row) {
                    axis[arm] = true;
                }
            }
        }
    }
    Some(Coverage { missing, winners })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Independent small-domain oracle. In particular a SAT witness for
    // one overload must not hide an uncovered row or another winner.
    #[test]
    fn agrees_with_exhaustive_dispatch_and_argument_projection() {
        let mut seed = 1234_u32;
        let mut next = |limit| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as usize % limit
        };
        for case in 0..512 {
            let sizes = [1 + next(4), 1 + next(3), 1 + next(2)];
            let candidates = (0..1 + next(5))
                .map(|_| Candidate {
                    bindings: Bindings::default(),
                    shape: (case % 2 == 0).then(|| (next(2) == 1, next(3))),
                    ranks: sizes
                        .iter()
                        .map(|&n| (0..n).map(|_| next(7) as u8).collect())
                        .collect(),
                })
                .collect::<Vec<_>>();
            let mut missing = false;
            let mut winners = vec![None; candidates.len()];
            for x in 0..sizes[0] {
                for y in 0..sizes[1] {
                    for z in 0..sizes[2] {
                        let row = [x, y, z];
                        let scores = candidates
                            .iter()
                            .map(|c| {
                                let rank = (0..3).map(|i| c.ranks[i][row[i]]).min().unwrap();
                                (rank > 0).then_some((rank > 1, c.shape, rank))
                            })
                            .collect::<Vec<_>>();
                        let best = scores.iter().copied().max().unwrap();
                        if best.is_none() {
                            missing = true;
                            continue;
                        }
                        for (id, winner) in winners.iter_mut().enumerate() {
                            let ranks =
                                |n: usize| [0, 1, 2].map(|i| candidates[n].ranks[i][row[i]]);
                            let dominated = scores.iter().enumerate().any(|(j, &score)| {
                                score == best
                                    && ranks(j) != ranks(id)
                                    && ranks(j).iter().zip(ranks(id)).all(|(&a, b)| a >= b)
                            });
                            if scores[id] == best && !dominated {
                                let axes = winner
                                    .get_or_insert_with(|| sizes.map(|n| vec![false; n]).to_vec());
                                for (axis, index) in axes.iter_mut().zip(row) {
                                    axis[index] = true;
                                }
                            }
                        }
                    }
                }
            }
            let actual = solve(&candidates, &mut Budget::default(), |_, _| false).unwrap();
            assert_eq!(actual.missing, missing, "case {case}");
            match check(&candidates, &mut Budget::default()).value {
                Verdict::Satisfied => assert!(!missing, "case {case}"),
                Verdict::Contradiction(row) => {
                    assert!(missing && row.len() == sizes.len(), "case {case}");
                    assert!(
                        candidates
                            .iter()
                            .all(|c| row.iter().enumerate().any(|(i, &arm)| c.ranks[i][arm] == 0)),
                        "case {case}: {row:?}"
                    );
                }
                Verdict::Unknown => panic!("unexpected exhaustion in case {case}"),
            }
            assert_eq!(actual.winners, winners, "case {case}");
        }
    }

    #[test]
    fn exhaustion_is_distinct_from_proven_unreachability() {
        let candidate = |ranks| Candidate {
            ranks: vec![ranks],
            shape: None,
            bindings: Bindings::default(),
        };
        let mut budget = Budget { scores: 1 };
        assert!(solve(&[candidate(vec![0, 1])], &mut budget, |_, _| false).is_none());
        assert_eq!(budget.scores, 1);

        let proven = check(&[candidate(vec![0, 1])], &mut budget);
        assert!(matches!(proven.value, Verdict::Contradiction(ref row) if row == &[0]));
        assert!(proven.is_complete());
        assert_eq!(budget.scores, 0);

        budget.scores = 1;
        let result = check(&[candidate(vec![1, 0])], &mut budget);
        assert!(matches!(result.value, Verdict::Unknown));
        assert_eq!(result.reason, Some(Reason::DispatchBudget));
        assert_eq!(budget.scores, 0);

        let no_evidence = check(&[], &mut budget);
        assert!(matches!(no_evidence.value, Verdict::Unknown));
        assert!(no_evidence.is_complete());
    }
}
