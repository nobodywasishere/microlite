pub(crate) use crate::index::calls::{Call, SlotError, accepts_call, argument_for, map_slots};
use crate::{
    analysis::{Ctx, Outcome, Reason, free_parameter, macro_api::MacroApi},
    document::Position,
    index::{Declaration, Parameter, ParameterKind},
    types::{
        Interner, Limits, Receiver, TypeRef,
        unions::{self, UNKNOWN},
    },
};
use std::collections::BTreeMap;
use tree_sitter::Node;

pub struct Signature<'a> {
    pub declaration: &'a Declaration,
    pub active_parameter: Option<usize>,
}

pub struct InlayHint {
    pub position: Position,
    pub label: HintLabel,
}

pub enum HintLabel {
    Compact,
    Type(String),
    Parameter(String),
}

/// One decision per receiver arm. Navigation can retain fallback targets
/// while inference consults the associated incompatibility and coverage.
pub(crate) struct ResolvedCall<'d> {
    pub targets: Vec<(&'d str, &'d Declaration)>,
    pub dispatch: Dispatch<'d>,
}

#[derive(Default)]
pub(crate) struct Dispatch<'a> {
    bindings: Vec<(&'a Declaration, usize, TypeRef)>,
    pub distributed: bool,
    // Unknown inputs can affect selection even if every concrete
    // alternative was covered. Keep that distinct from a real gap.
    pub open_input: bool,
    pub uncovered: bool,
    pub incompatible: bool,
    // Navigation retains declarations when no argument mapping survived.
    pub navigation_only: bool,
}

impl<'d> Dispatch<'d> {
    pub(crate) fn bind(&mut self, method: &'d Declaration, slot: usize, ty: TypeRef) {
        self.bindings.push((method, slot, ty));
    }

    // A detached call or a method pointer has no argument expressions to
    // evaluate later. Preserve any projections and conversions from selection.
    pub(crate) fn supply_arguments(
        &mut self,
        method: &'d Declaration,
        slots: &[usize],
        types: &[Option<TypeRef>],
    ) {
        for (&slot, ty) in slots.iter().zip(types) {
            if let Some(ty) = ty
                && !self
                    .bindings
                    .iter()
                    .any(|(d, s, _)| std::ptr::eq(*d, method) && *s == slot)
            {
                self.bind(method, slot, ty.clone());
            }
        }
    }

    // A method returning its argument sees only the runtime types that
    // actually selected it, including when it is the fallback overload.
    pub(crate) fn argument(
        &self,
        paths: &Interner,
        method: &Declaration,
        index: usize,
    ) -> Option<Receiver> {
        let name = unions::join(self.bindings.iter().filter_map(|(d, slot, ty)| {
            (std::ptr::eq(*d, method) && *slot == index).then_some(ty)
        }))?;
        Some(paths.member(&name))
    }
}

pub(crate) mod coverage;

// Crystal's standalone underscore imposes no type restriction. Retain
// the written type in the index for signatures and macro reflection.
pub(crate) fn restriction(param: &Parameter) -> Option<&str> {
    let ty = param.ty.as_ref()?;
    (!ty.is_unknown()).then(|| ty.as_str())
}

// A normal splat repeats one restriction. A splatted tuple restriction
// instead specifies both the arity and the type at each position.
fn packed(param: &Parameter) -> Option<&str> {
    restriction(param).filter(|ty| param.kind == ParameterKind::Splat && ty.starts_with('*'))
}

fn accepts_pack(
    d: &Declaration,
    slots: &[usize],
    resolve: impl Fn(&str) -> Option<String>,
) -> bool {
    d.parameters.iter().enumerate().all(|(slot, param)| {
        let Some(ty) = packed(param).and_then(&resolve) else {
            return true;
        };
        ty.strip_prefix('*')
            .and_then(crate::types::generics::tuple_fields)
            .is_none_or(|fields| fields.len() == slots.iter().filter(|&&i| i == slot).count())
    })
}

pub(crate) fn slot_restriction<'t>(
    d: &Declaration,
    slot: usize,
    position: usize,
    resolved: &'t str,
) -> Option<&'t str> {
    if packed(&d.parameters[slot]).is_some()
        && let Some(fields) = resolved
            .strip_prefix('*')
            .and_then(crate::types::generics::tuple_fields)
    {
        return fields.get(position.checked_sub(slot)?).copied();
    }
    Some(resolved)
}

// Crystal orders viable non-splat overloads ahead of variadic fallbacks.
// Among splats, a longer fixed prefix wins. A bare * is represented by
// the first named-only parameter in the declaration index.
fn specificity(d: &Declaration) -> (bool, usize) {
    use ParameterKind::*;
    let keywords = d.parameters.iter().any(|p| p.kind == Keywords);
    let splat = d
        .parameters
        .iter()
        .position(|p| matches!(p.kind, Splat | Named));
    (!keywords, splat.unwrap_or(usize::MAX))
}

pub(crate) type Mapped<'d> = (&'d str, &'d Declaration, Vec<usize>);

fn zero_argument_matches(mut candidates: Vec<Mapped<'_>>) -> Vec<Mapped<'_>> {
    let best = candidates.iter().map(|(_, d, _)| specificity(d)).max();
    candidates.retain(|(_, d, _)| Some(specificity(d)) == best);
    candidates
}

// Keep inferred bindings with the rank that justified them. A losing
// candidate must not change the type read by the selected method.
#[derive(Default)]
pub(crate) struct Rank {
    score: u8,
    bindings: Vec<(usize, String)>,
    cast: Option<TypeRef>,
}

impl Rank {
    pub fn direct(score: u8) -> Self {
        Self {
            score,
            ..Self::default()
        }
    }

    pub fn generic((score, bindings): (u8, Vec<(usize, String)>)) -> Self {
        Self {
            score,
            bindings,
            cast: None,
        }
    }
}

// Share the exact same precedence, coverage and projection rules between
// open expressions and calls in an indexed method contract.
pub(crate) fn select<'d>(
    analysis: &Ctx,
    mut result: Vec<Mapped<'d>>,
    types: &[Option<TypeRef>],
    dispatch: &mut Dispatch<'d>,
    resolve: impl Fn(&'d Declaration, &str) -> Option<String>,
    rank: impl Fn(usize, &'d Declaration, usize, &str, bool) -> Rank,
) -> Outcome<Vec<Mapped<'d>>> {
    let had_candidates = !result.is_empty();
    result.retain(|(_, d, slots)| accepts_pack(d, slots, |ty| resolve(d, ty)));
    if had_candidates && result.is_empty() {
        dispatch.incompatible = true;
    }
    if types.is_empty() {
        return Outcome::complete(zero_argument_matches(result));
    }
    if result.is_empty() {
        return Outcome::complete(result);
    }
    // Distinct receivers in a union dispatch independently. If an
    // unknown argument could rule out the fixed overload, keep the
    // variadic candidate too.
    let (_, first, slots) = &result[0];
    let compare_shapes = result.iter().skip(1).all(|(_, d, map)| {
        d.owner() == first.owner()
            && types.iter().enumerate().all(|(i, ty)| {
                ty.is_some()
                    || restriction(&first.parameters[slots[i]])
                        == restriction(&d.parameters[map[i]])
            })
    });
    // Expand abstract inputs here so indexed calls and open expressions
    // explore the same reachable restrictions, without inspecting callers.
    let mut expanded = std::borrow::Cow::Borrowed(types);
    for (i, ty) in types.iter().enumerate() {
        let Some(actual) = ty else { continue };
        let restrictions = result
            .iter()
            .filter_map(|(_, d, map)| Some((*d, map[i], restriction(&d.parameters[map[i]])?)));
        if let Some(ty) =
            analysis.dispatch_types(actual, restrictions, &resolve, |d, slot, bound| {
                rank(i, d, slot, bound, false).score > 0
            })
        {
            expanded.to_mut()[i] = Some(ty);
        }
    }
    let types = expanded.as_ref();

    // An argument with no restrictions never affects selection.
    // Keep its whole type for substitution without splitting it.
    let axes: Vec<Vec<_>> = types
        .iter()
        .enumerate()
        .map(|(i, ty)| {
            let Some(name) = ty else { return vec![None] };
            if result
                .iter()
                .all(|(_, d, map)| restriction(&d.parameters[map[i]]).is_none())
            {
                return vec![None];
            }
            // A free variable on a single declaration binds the
            // entire argument. Keep unknowns inside that slot.
            if result.len() == 1 && free_parameter(first, slots[i]) {
                return vec![Some(name.as_str())];
            }
            let arms = unions::members(name);
            dispatch.distributed |= arms.len() > 1;
            dispatch.open_input |= arms.contains(&UNKNOWN);
            arms.into_iter()
                .filter(|&t| t != UNKNOWN)
                .map(Some)
                .collect()
        })
        .collect();

    // Pairwise precedence depends on the sum of the arm counts,
    // never their product. Limit work on very large overload sets.
    let cells = axes.iter().map(Vec::len).sum::<usize>();
    let comparisons = cells
        .saturating_mul(result.len())
        .saturating_mul(result.len());
    if comparisons > Limits::DISPATCH_COMPARISONS || axes.iter().any(Vec::is_empty) {
        dispatch.uncovered = true;
        let reason = if comparisons > Limits::DISPATCH_COMPARISONS {
            Limits::hit("DISPATCH_COMPARISONS");
            Reason::DispatchWidth
        } else {
            Reason::UnknownArgument
        };
        return Outcome::partial(result, reason);
    }
    let mut uncertain = Vec::new();
    let mut casts = BTreeMap::new();
    let mut candidates: Vec<_> = result
        .iter()
        .enumerate()
        .map(|(id, (_, d, map))| {
            let mut bindings = coverage::Bindings::default();
            let ranks = axes
                .iter()
                .enumerate()
                .map(|(i, arms)| {
                    arms.iter()
                        .enumerate()
                        .map(|(j, &arm)| {
                            let Some(ty) = arm else {
                                return 6;
                            };
                            let Rank {
                                score,
                                bindings: vars,
                                cast,
                            } = rank(i, d, map[i], ty, false);
                            if let Some(cast) = cast {
                                casts.insert((id, i), cast);
                            }
                            // An unknown element can still satisfy a concrete
                            // restriction. Retry only the unproven cell, keeping
                            // every known sibling and the outer type intact.
                            if score == 0
                                && ty.contains(UNKNOWN)
                                && rank(i, d, map[i], ty, true).score > 0
                            {
                                uncertain.push((id, i, j));
                                return 2;
                            }
                            for (var, value) in vars {
                                bindings
                                    .entry(var)
                                    .or_default()
                                    .entry(value)
                                    .or_default()
                                    .push((i, j));
                            }
                            score
                        })
                        .collect()
                })
                .collect();
            coverage::Candidate {
                bindings,
                shape: compare_shapes.then(|| specificity(d)),
                ranks,
            }
        })
        .collect();
    // With an unresolved slot, both a constrained overload and a
    // fallback may win. Keep ranking on the other arguments.
    for &(_, i, j) in &uncertain {
        for candidate in &mut candidates {
            let score = &mut candidate.ranks[i][j];
            if *score != 0 {
                *score = 2;
            }
        }
    }
    // Two ancestors can accept a concrete argument at the same rank.
    // Prefer the stricter restriction only if no other slot disagrees.
    let precedes = |candidate: usize, other: usize| {
        let (file, a, left) = &result[candidate];
        let (other_file, b, right) = &result[other];
        if a.owner() != b.owner() || a.name != b.name {
            return false;
        }
        let mut distinct = false;
        for (i, (&lhs, &rhs)) in left.iter().zip(right).enumerate() {
            let l = restriction(&a.parameters[lhs]);
            let r = restriction(&b.parameters[rhs]);
            if l == r {
                continue;
            }
            let (Some(l), Some(r), Some(ty)) = (l, r, &types[i]) else {
                return false;
            };
            if ty.contains(UNKNOWN) {
                return false;
            }
            if let (Some((x, _)), Some((y, _))) = (
                crate::types::generics::applied(l),
                crate::types::generics::applied(r),
            ) {
                // Different generic constructors do not subsume each
                // other in Crystal. Known, tied inputs use source order.
                if x == y || file != other_file || candidate > other {
                    return false;
                }
            } else {
                let (Some(l), Some(r)) = (resolve(a, l), resolve(b, r)) else {
                    return false;
                };
                if analysis.resolved_rank(&l, &r) == 0 || analysis.resolved_rank(&r, &l) != 0 {
                    return false;
                }
            }
            distinct = true;
        }
        distinct
    };
    let Some(coverage) = coverage::solve(
        &candidates,
        &mut analysis.queries.solver_budget.borrow_mut(),
        precedes,
    ) else {
        dispatch.uncovered = true;
        return Outcome::partial(result, Reason::SolverBudget);
    };
    if uncertain.iter().any(|&(id, i, j)| {
        coverage.winners[id]
            .as_ref()
            .is_some_and(|selected| selected[i][j])
    }) {
        dispatch.open_input = true;
        dispatch.distributed = true;
    }
    dispatch.uncovered |= coverage.missing;
    if coverage.missing && !dispatch.distributed {
        // A missing restriction (e.g. an unindexed enum) does not
        // invalidate argument labels or block shape for navigation.
        dispatch.incompatible = true;
        return Outcome::complete(result);
    }
    let mut winners = coverage.winners.into_iter().enumerate();
    let mut destinations = BTreeMap::new();
    result.retain(|(_, method, map)| {
        let Some((id, Some(projected))) = winners.next() else {
            return false;
        };
        if !dispatch.distributed && casts.is_empty() {
            return true;
        }
        for (i, ((arms, selected), &slot)) in axes.iter().zip(projected).zip(map).enumerate() {
            if let Some(ty) = casts.get(&(id, i)) {
                // Crystal casts a whole argument exactly once. Two distinct
                // destinations among viable overloads are ambiguous.
                if destinations.insert(i, ty).is_some_and(|prev| prev != ty) {
                    dispatch.incompatible = true;
                }
                dispatch.bind(method, slot, ty.clone());
                continue;
            }
            if !dispatch.distributed {
                continue;
            }
            for (ty, keep) in arms.iter().zip(selected) {
                if keep && let Some(ty) = ty {
                    dispatch.bind(method, slot, analysis.paths.typed(ty));
                }
            }
        }
        true
    });
    dispatch.incompatible |= result.is_empty();
    Outcome::complete(result)
}

impl<'a> Ctx<'a> {
    fn call_macro_api(&self, call: &Call<'a>) -> Option<&'a MacroApi> {
        self.macro_api
            .filter(|_| self.doc.macro_context(call.method))
    }

    // Keep useful evidence even when the next argument is still being typed.
    fn call_evidence(&self, call: &Call<'a>, depth: u8, syntax: bool) -> Vec<Option<TypeRef>> {
        let pointer = call.method_pointer();
        call.args
            .iter()
            .map(|arg| {
                let node = arg.value();
                if pointer {
                    self.type_expression(node)
                        .map(|name| self.paths.typed(&name))
                } else if syntax {
                    self.macro_type(node, depth + 1)
                        .map(|name| self.paths.typed(&name))
                } else {
                    self.argument_type(node, depth + 1)
                }
            })
            .collect()
    }

    fn call_rank(
        &self,
        call: &Call<'a>,
        types: &[Option<&str>],
        d: &Declaration,
        map: &[usize],
        api: Option<&MacroApi>,
    ) -> u8 {
        let mut bound = BTreeMap::new();
        types
            .iter()
            .zip(map)
            .enumerate()
            .filter_map(|(i, (ty, &slot))| {
                let ty = (*ty)?;
                let rank = self.argument_rank(call, (d, slot), i, (ty, None, true), api, None);
                for (var, value) in rank.bindings {
                    if bound.get(&var).is_some_and(|prior| prior != &value) {
                        return Some(0);
                    }
                    bound.insert(var, value);
                }
                Some(rank.score)
            })
            .min()
            .unwrap_or(0)
    }

    fn argument_rank(
        &self,
        call: &Call<'a>,
        (d, slot): (&Declaration, usize),
        position: usize,
        (ty, whole, open): (&str, Option<&str>, bool),
        api: Option<&MacroApi>,
        receiver: Option<&Receiver>,
    ) -> Rank {
        let arg = call.args[position].value();
        // Direct matches (including unrestricted arguments) precede
        // Crystal's implicit casts.
        let rank = match (restriction(&d.parameters[slot]), api) {
            (None, _) => 2,
            // Macro arguments are syntax nodes. Use only the SDK's
            // inheritance graph when matching their restrictions.
            (Some(wanted), Some(api)) => {
                let arms = unions::members(wanted);
                if ty == wanted {
                    6
                } else if arms.contains(&ty) {
                    5
                } else if arms.iter().any(|arm| api.is_a(ty, arm)) {
                    4
                } else {
                    0
                }
            }
            (Some(restriction), None) => {
                if let Some(rank) = self.forall_match(
                    || {
                        if let Some(receiver) = receiver {
                            return receiver.clone();
                        }
                        call.method
                            .parent()
                            .and_then(|expr| expr.child_by_field_name("receiver"))
                            .and_then(|node| self.receiver(node, 0))
                            .unwrap_or_else(|| self.implicit(call.method))
                    },
                    d,
                    ty,
                    restriction,
                    whole,
                ) {
                    return Rank::generic(rank);
                }
                // Implementation search tests each possible concrete receiver.
                // Its bindings can differ from the static type of the expression.
                let wanted = if let Some(receiver) = receiver {
                    let Some(wanted) = self.specialize(receiver, d.owner(), restriction) else {
                        return Rank::direct(3);
                    };
                    wanted
                } else {
                    self.restriction_type(call.method, d.owner(), restriction)
                };
                let Some(wanted) = slot_restriction(d, slot, position, &wanted) else {
                    return Rank::direct(0);
                };
                if wanted == UNKNOWN {
                    return Rank::direct(3);
                }
                let rank = self.argument_type_rank(ty, wanted, open);
                if rank > 0 {
                    rank + 2
                } else if self.lib_conversion(d, arg, ty, restriction) {
                    1
                } else if whole.is_none_or(|actual| actual == ty)
                    && let Some(cast) = self.implicit_cast(arg, ty, wanted)
                {
                    return Rank {
                        cast: Some(cast),
                        ..Rank::direct(1)
                    };
                } else {
                    0
                }
            }
        };
        Rank::direct(rank)
    }

    // When deciding whether to invoke a fallback, unknown evidence must
    // leave a real method viable. Reject only incompatible call shapes or
    // concrete arguments that fail the existing overload restrictions.
    pub(crate) fn viable(&self, call: &Call<'a>, d: &Declaration, depth: u8) -> bool {
        let Some(map) = call.mapping(d, true) else {
            return false;
        };
        if !accepts_pack(d, &map, |ty| {
            Some(self.restriction_type(call.method, d.owner(), ty))
        }) {
            return false;
        }
        if map.iter().all(|&i| restriction(&d.parameters[i]).is_none()) {
            return true;
        }
        let api = self.call_macro_api(call);
        let types = self.call_evidence(call, depth, api.is_some());
        let row: Vec<_> = types
            .iter()
            .map(|ty| ty.as_deref().filter(|t| unions::members(t).len() == 1))
            .collect();
        row.iter().all(Option::is_none) || self.call_rank(call, &row, d, &map, api) > 0
    }

    fn matching<'b>(
        &self,
        call: &Call<'a>,
        candidates: impl Iterator<Item = (&'b str, &'b Declaration)>,
        depth: u8,
        dispatch: &mut Dispatch<'b>,
        receiver: Option<&Receiver>,
    ) -> Vec<(&'b str, &'b Declaration, Vec<usize>)> {
        let has_out = call.args.iter().any(|arg| arg.value().kind() == "out");
        let mut result: Vec<_> = candidates
            .filter(|(_, d)| !has_out || d.foreign || d.macro_scope.is_some())
            .filter_map(|(uri, d)| Some((uri, d, call.mapping(d, true)?)))
            .collect();
        let pointer = call.method_pointer();
        if (has_out || pointer) && result.is_empty() {
            dispatch.incompatible = true;
        }
        if pointer
            || result
                .iter()
                .any(|(_, d, _)| d.parameters.iter().any(|p| packed(p).is_some()))
            || !call.args.is_empty()
                && (result.len() > 1
                    || result.first().is_some_and(|(_, d, map)| {
                        d.foreign
                            || map
                                .iter()
                                .any(|&slot| restriction(&d.parameters[slot]).is_some())
                    }))
        {
            let api = self.call_macro_api(call);
            let types = self.call_evidence(call, depth, api.is_some());
            result.retain(|(_, d, slots)| !d.foreign || self.lib_arguments(call, d, slots, &types));
            if api.is_none() && result.len() > 1 {
                self.exclude_instances(call, &mut result, depth);
            }
            let selected = select(
                self,
                result,
                &types,
                dispatch,
                |d, pattern| {
                    api.is_none()
                        .then(|| self.restriction_type(call.method, d.owner(), pattern))
                },
                |i, d, slot, ty, open| {
                    self.argument_rank(
                        call,
                        (d, slot),
                        i,
                        (ty, types[i].as_deref(), open),
                        api,
                        receiver,
                    )
                },
            );
            let selected = self.queries.dependencies.read(selected);
            if pointer {
                for (_, d, slots) in &selected {
                    dispatch.supply_arguments(d, slots, &types);
                }
            }
            return selected;
        }
        if call.args.is_empty() && result.len() > 1 {
            return zero_argument_matches(result);
        }
        result
    }

    // `load(Note)` passes the class itself. Its type isn't ranked, but an
    // overload that only takes instances of a class can't accept it.
    fn exclude_instances<'b>(
        &self,
        call: &Call<'a>,
        result: &mut Vec<(&'b str, &'b Declaration, Vec<usize>)>,
        depth: u8,
    ) {
        for (i, arg) in call.args.iter().enumerate() {
            let arg = arg.value();
            if !matches!(arg.kind(), "constant" | "generic_instance_type")
                || !self
                    .receiver(arg, depth)
                    .is_some_and(|ty| ty.class && ty.name != UNKNOWN)
            {
                continue;
            }
            let accepts = |d: &Declaration, slot: usize| {
                restriction(&d.parameters[slot])
                    .is_none_or(|wanted| self.accepts_class(call.method, d, wanted))
            };
            if result.iter().any(|(_, d, slots)| accepts(d, slots[i])) {
                result.retain(|(_, d, slots)| accepts(d, slots[i]));
            }
        }
    }

    // Normal navigation can show the signature of an invalid call to help
    // fix it. A conflicting signature is not a possible implementation.
    pub(crate) fn applicable_overloads<'b>(
        &self,
        expr: Node<'a>,
        receiver: &Receiver,
        targets: Vec<(&'b str, &'b Declaration)>,
    ) -> Vec<(&'b str, &'b Declaration)> {
        let Some(call) = Call::expanded(self.doc, expr) else {
            return vec![];
        };
        let mut dispatch = Dispatch::default();
        let matches = self.matching(&call, targets.into_iter(), 0, &mut dispatch, Some(receiver));
        if dispatch.incompatible {
            return vec![];
        }
        matches.into_iter().map(|(uri, d, _)| (uri, d)).collect()
    }

    pub(crate) fn narrow_overloads<'b>(
        &self,
        expr: Node<'a>,
        targets: Vec<(&'b str, &'b Declaration)>,
        depth: u8,
    ) -> Vec<(&'b str, &'b Declaration)> {
        self.resolve_call(expr, targets, depth).targets
    }

    pub(crate) fn resolve_call<'b>(
        &self,
        expr: Node<'a>,
        targets: Vec<(&'b str, &'b Declaration)>,
        depth: u8,
    ) -> ResolvedCall<'b> {
        let mut dispatch = Dispatch::default();
        if targets.is_empty() || targets.iter().any(|(_, d)| !d.callable()) {
            return ResolvedCall { targets, dispatch };
        }
        let expr = expr
            .parent()
            .filter(|parent| parent.child_by_field_name("method") == Some(expr))
            .unwrap_or(expr);
        let Some(call) = Call::expanded(self.doc, expr) else {
            return ResolvedCall { targets, dispatch };
        };
        let mut matches = self.matching(&call, targets.iter().copied(), depth, &mut dispatch, None);
        // Array#[](range) and Indexable#[](index) have the same arity.
        // A variable index is common in loops. Keep both when its type
        // is unknown, and don't treat any user-defined index as an Int.
        if expr.kind() == "index_call"
            && matches.len() > 1
            && let [arg] = call.args.as_slice()
            && let Some(range) = self.range_or_integer(arg.node, depth + 1)
        {
            matches.retain(|(_, d, map)| match d.parameters[map[0]].ty.as_deref() {
                Some("Range") => range,
                Some("Int") => !range,
                _ => true,
            });
        }
        let targets = if matches.is_empty() && !dispatch.distributed {
            dispatch.navigation_only = true;
            // Retain navigation targets without supplying a return type
            // for a failed foreign call or an incompatible block shape.
            if targets
                .iter()
                .all(|(_, d)| d.foreign || !call.block_matches(d))
            {
                dispatch.incompatible = true;
            }
            targets
        } else {
            matches.into_iter().map(|(uri, d, _)| (uri, d)).collect()
        };
        ResolvedCall { targets, dispatch }
    }

    fn candidates(&self, call: &Call<'a>) -> impl Iterator<Item = (&str, &Declaration)> {
        // A missing ')' can flatten "user.search(" into ERROR children.
        // The field names vanish but the dot still identifies the receiver.
        let method = call.method;
        let syntax = self.doc.macro_context(method);
        let targets = if method.parent().is_some_and(|p| p.is_error())
            && let Some(dot) = method.prev_sibling().filter(|n| n.kind() == ".")
        {
            dot.prev_named_sibling()
                .and_then(|obj| {
                    if syntax {
                        let mut methods = self.macro_members(obj);
                        methods.retain(|(_, d)| d.name == self.doc.source(method));
                        return Some(methods);
                    }
                    Some(self.call_targets(
                        method,
                        &self.receiver(obj, 0)?,
                        self.doc.source(method),
                        obj.kind() != "self",
                    ))
                })
                .unwrap_or_default()
        } else if syntax {
            self.macro_targets(method).unwrap_or_default()
        } else {
            self.targets(method, method.start_byte())
        };
        targets.into_iter().filter(|(_, d)| d.callable())
    }

    pub fn signatures(&self, call: Call<'a>) -> (Vec<Signature<'_>>, Option<usize>) {
        let mut signatures = Vec::new();
        let mut best = None;
        let api = self.call_macro_api(&call);
        let evidence = self.call_evidence(&call, 0, api.is_some());
        let types: Vec<_> = evidence.iter().map(Option::as_deref).collect();
        for (_, d) in self.candidates(&call) {
            let active = call.active_parameter(d);
            if active.is_some() || (d.parameters.is_empty() && call.args.is_empty()) {
                let score = call
                    .mapping(d, false)
                    .map_or(0, |map| self.call_rank(&call, &types, d, &map, api));
                let rank = (
                    call.block_matches(d),
                    score > 0,
                    score > 1,
                    call.mapping(d, true).is_some(),
                    specificity(d),
                    score,
                );
                if best.is_none_or(|(_, old)| rank > old) {
                    best = Some((signatures.len(), rank));
                }
            }
            signatures.push(Signature {
                declaration: d,
                active_parameter: active,
            });
        }
        (signatures, best.map(|(index, _)| index))
    }
}
