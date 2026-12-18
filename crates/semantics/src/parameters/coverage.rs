//! Symbolic overload coverage. One Boolean choice per runtime argument arm.
//! Check all winners against the same formula, so later queries can reuse
//! learned clauses without leaking any facts to other calls or edits.
use crate::analysis::{Outcome, Reason};
use crabsat::{Options, SolveResult, Solver};
use microlite_types::Limits;
use std::collections::BTreeMap;

type Lit = i32;
const TRUE: Lit = 1;

// All the incremental solves in a request draw from the same reserve.
pub(crate) struct Budget {
    queries: usize,
    decisions: u64,
    conflicts: u64,
}
impl Default for Budget {
    fn default() -> Self {
        Self {
            queries: Limits::SAT_QUERIES,
            decisions: Limits::SAT_DECISIONS,
            conflicts: Limits::SAT_CONFLICTS,
        }
    }
}

impl Budget {
    fn exhausted(&self) {
        Limits::hit(if self.decisions == 0 {
            "SAT_DECISIONS"
        } else if self.conflicts == 0 {
            "SAT_CONFLICTS"
        } else {
            "SAT_QUERIES"
        });
    }
}

struct Formula<'a> {
    solver: Option<Box<Solver>>,
    last: Lit,
    budget: &'a mut Budget,
}

impl<'a> Formula<'a> {
    fn new(budget: &'a mut Budget) -> Self {
        Self {
            solver: None,
            last: TRUE,
            budget,
        }
    }

    // Concrete arguments reduce to constants without starting a SAT solver.
    fn solver(&mut self) -> &mut Solver {
        self.solver.get_or_insert_with(|| {
            let mut solver = Box::new(Solver::new(Options {
                quiet: true,
                // These are small incremental queries with many assumptions.
                preprocess: false,
                simplify: false,
                luckyearly: false,
                luckylate: false,
                ..Options::default()
            }));
            solver.add_clause(&[TRUE]);
            solver
        })
    }

    fn fresh(&mut self) -> Lit {
        self.last += 1;
        self.last
    }

    fn any(&mut self, terms: &[Lit]) -> Lit {
        match terms {
            [] => -TRUE,
            [only] => *only,
            _ if terms.contains(&TRUE) => TRUE,
            _ if terms.iter().all(|&term| term == -TRUE) => -TRUE,
            _ => {
                let out = self.fresh();
                let mut clause = vec![-out];
                for &term in terms {
                    self.solver().add_clause(&[-term, out]);
                    clause.push(term);
                }
                self.solver().add_clause(&clause);
                out
            }
        }
    }

    // Linear-size exactly-one constraint. Each new alternative excludes
    // the entire prefix. A binary union needs only a single variable.
    fn choice(&mut self, count: usize) -> Vec<Lit> {
        if count == 1 {
            return vec![TRUE];
        }
        let first = self.fresh();
        if count == 2 {
            return vec![first, -first];
        }
        let mut arms = vec![first];
        let mut prefix = first;
        for _ in 1..count {
            let arm = self.fresh();
            self.solver().add_clause(&[-prefix, -arm]);
            prefix = self.any(&[prefix, arm]);
            arms.push(arm);
        }
        self.solver().add_clause(&[prefix]);
        arms
    }

    fn possible(&mut self, assumptions: &[Lit]) -> Option<bool> {
        if assumptions.contains(&-TRUE) {
            return Some(false);
        }
        if assumptions.iter().all(|&a| a == TRUE) {
            return Some(true);
        }
        // Limits on CrabSAT are per solve. Charge all assumptions against
        // the same budget, including the projections used for return types.
        let (decisions, conflicts) = (self.budget.decisions, self.budget.conflicts);
        if self.budget.queries == 0 || decisions == 0 || conflicts == 0 {
            self.budget.exhausted();
            return None;
        }
        self.budget.queries -= 1;
        let solver = self.solver();
        let before = (solver.stats().decisions, solver.stats().conflicts);
        solver.set_decision_limit(Some(decisions));
        solver.set_conflict_limit(Some(conflicts));
        for &a in assumptions {
            solver.assume(a);
        }
        let result = solver.solve();
        let stats = solver.stats();
        let used = (stats.decisions - before.0, stats.conflicts - before.1);
        self.budget.decisions = decisions.saturating_sub(used.0);
        self.budget.conflicts = conflicts.saturating_sub(used.1);
        match result {
            SolveResult::Sat => Some(true),
            SolveResult::Unsat => Some(false),
            SolveResult::Unknown => {
                self.budget.exhausted();
                None
            }
        }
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

impl Formula<'_> {
    fn choices(&mut self, candidate: &Candidate) -> Vec<Vec<Lit>> {
        candidate
            .ranks
            .iter()
            .map(|axis| self.choice(axis.len()))
            .collect()
    }

    fn conflicts(&mut self, candidate: &Candidate, choices: &[Vec<Lit>]) -> Vec<Lit> {
        let mut conflicts = vec![];
        for values in candidate.bindings.values().filter(|v| v.len() > 1) {
            let mut seen = -TRUE;
            for slots in values.values() {
                let causes = slots
                    .iter()
                    .map(|&(i, j)| choices[i][j])
                    .collect::<Vec<_>>();
                let bound = self.any(&causes);
                conflicts.push(-self.any(&[-seen, -bound]));
                seen = self.any(&[seen, bound]);
            }
        }
        conflicts
    }

    fn eligible(
        &mut self,
        candidate: &Candidate,
        choices: &[Vec<Lit>],
        conflicts: &[Lit],
        rank: u8,
    ) -> Lit {
        let mut excluded = conflicts.to_vec();
        for (axis, arms) in candidate.ranks.iter().zip(choices) {
            for (&score, &arm) in axis.iter().zip(arms) {
                if score < rank {
                    excluded.push(arm);
                }
            }
        }
        -self.any(&excluded)
    }
}

// Diagnostics need one uncovered input, never a projection of winners.
// Ranks here reject only proven mismatches. The same choices and binding
// constraints apply even if a navigation query would fall back to all defs.
pub(crate) fn check(candidates: &[Candidate], budget: &mut Budget) -> Outcome<Verdict<Vec<usize>>> {
    let Some(first) = candidates.first() else {
        return Outcome::complete(Verdict::Unknown);
    };
    let mut formula = Formula::new(budget);
    let choices = formula.choices(first);
    let mut valid = Vec::new();
    for candidate in candidates {
        let conflicts = formula.conflicts(candidate, &choices);
        valid.push(formula.eligible(candidate, &choices, &conflicts, 1));
    }
    let missing = -formula.any(&valid);
    Outcome::complete(match formula.possible(&[missing]) {
        None => return Outcome::partial(Verdict::Unknown, Reason::SolverBudget),
        Some(false) => Verdict::Satisfied,
        Some(true) => {
            // A constant contradiction needs no SAT model. An axis absent
            // from the formula is unconstrained, so any arm will do.
            let row = choices
                .iter()
                .map(|axis| {
                    axis.iter()
                        .position(|&arm| {
                            arm == TRUE
                                || formula.solver.as_ref().is_some_and(|s| s.val(arm) == arm)
                        })
                        .unwrap_or(0)
                })
                .collect();
            Verdict::Contradiction(row)
        }
    })
}

pub(super) fn solve(
    candidates: &[Candidate],
    budget: &mut Budget,
    precedes: impl Fn(usize, usize) -> bool,
) -> Option<Coverage> {
    let mut formula = Formula::new(budget);
    let choices = formula.choices(candidates.first()?);
    let mut levels = BTreeMap::new();
    for (id, candidate) in candidates.iter().enumerate() {
        let conflicts = formula.conflicts(candidate, &choices);
        // The score of a call is its weakest restriction. At each threshold
        // forbid every arm that falls below it. No argument products.
        let mut thresholds = candidate
            .ranks
            .iter()
            .flatten()
            .copied()
            .filter(|&r| r > 0)
            .collect::<Vec<_>>();
        thresholds.sort_unstable();
        thresholds.dedup();
        for rank in thresholds {
            let eligible = formula.eligible(candidate, &choices, &conflicts, rank);
            let key = (rank > 1, candidate.shape, rank);
            levels
                .entry(key)
                .or_insert_with(Vec::new)
                .push((id, eligible));
        }
    }

    // Crystal selects before considering the result. Equal scores may tie.
    let mut better = -TRUE;
    let mut selected = vec![vec![]; candidates.len()];
    for group in levels.into_values().rev() {
        let mut covered = vec![better];
        for &(id, eligible) in &group {
            let mut excluded = vec![-eligible, better];
            // A common weak argument can tie the minimum scores even
            // when another parameter is strictly more specific.
            for &(other, applies) in &group {
                if other == id || applies == -TRUE {
                    continue;
                }
                let mut stronger = vec![];
                let mut weaker = vec![];
                for (i, arms) in choices.iter().enumerate() {
                    for (j, &arm) in arms.iter().enumerate() {
                        match candidates[other].ranks[i][j].cmp(&candidates[id].ranks[i][j]) {
                            std::cmp::Ordering::Greater => stronger.push(arm),
                            std::cmp::Ordering::Less => weaker.push(arm),
                            _ => {}
                        }
                    }
                }
                if other < id && precedes(other, id) {
                    stronger.push(TRUE);
                }
                if !stronger.is_empty() {
                    let improves = formula.any(&stronger);
                    let loses = formula.any(&weaker);
                    excluded.push(-formula.any(&[-applies, -improves, loses]));
                }
            }
            selected[id].push(-formula.any(&excluded));
            covered.push(eligible);
        }
        better = formula.any(&covered);
    }

    let missing = formula.possible(&[-better])?;
    let mut winners = Vec::with_capacity(candidates.len());
    for terms in selected {
        let wins = formula.any(&terms);
        if !formula.possible(&[wins])? {
            winners.push(None);
            continue;
        }
        let mut projected = vec![];
        for axis in &choices {
            let mut arms = vec![];
            for &arm in axis {
                arms.push(arm == TRUE || formula.possible(&[wins, arm])?);
            }
            projected.push(arms);
        }
        winners.push(Some(projected));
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
        let mut budget = Budget::default();
        let mut formula = Formula::new(&mut budget);
        let arms = formula.choice(3);
        assert_eq!(formula.possible(&arms[..2]), Some(false));
        assert_eq!(formula.possible(&arms[1..2]), Some(true));
        formula.budget.queries = 0;
        assert_eq!(formula.possible(&arms[..1]), None);
        let candidate = Candidate {
            ranks: vec![vec![0, 1]],
            shape: None,
            bindings: Bindings::default(),
        };
        let result = check(&[candidate], &mut budget);
        assert!(matches!(result.value, Verdict::Unknown));
        assert_eq!(result.reason, Some(Reason::SolverBudget));
        let no_evidence = check(&[], &mut budget);
        assert!(matches!(no_evidence.value, Verdict::Unknown));
        assert!(no_evidence.is_complete());
    }
}
