pub(crate) use crate::index::calls::{
    Call, SlotError, accepts_call, argument_for, map_slots, match_slots,
};
use crate::{
    analysis::{Analysis, macro_api::MacroApi},
    index::{Declaration, Parameter, ParameterKind},
    types::{
        Receiver,
        unions::{self, UNKNOWN},
    },
};
use serde_json::{Value, json};
use tree_sitter::Node;

#[derive(Default)]
pub(crate) struct Dispatch<'a> {
    bindings: Vec<(&'a Declaration, usize, String)>,
    pub distributed: bool,
    // Unknown inputs can affect selection even if every concrete
    // alternative was covered. Keep that distinct from a real gap.
    pub open_input: bool,
    pub uncovered: bool,
    pub incompatible: bool,
}

impl<'d> Dispatch<'d> {
    pub(crate) fn bind(&mut self, method: &'d Declaration, slot: usize, ty: &str) {
        self.bindings.push((method, slot, ty.to_owned()));
    }

    // A method returning its argument sees only the runtime types that
    // actually selected it, including when it is the fallback overload.
    pub(crate) fn argument(&self, method: &Declaration, index: usize) -> Option<String> {
        unions::join(
            self.bindings.iter().filter_map(|(d, slot, ty)| {
                (std::ptr::eq(*d, method) && *slot == index).then_some(ty)
            }),
        )
    }
}

pub(crate) mod coverage;

// Crystal's standalone underscore imposes no type restriction. Retain
// the written type in the index for signatures and macro reflection.
fn restriction(param: &Parameter) -> Option<&str> {
    let ty = param.ty.as_ref()?;
    (!ty.is_unknown()).then(|| ty.as_str())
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

type Mapped<'d> = (&'d str, &'d Declaration, Vec<usize>);

fn zero_argument_matches(mut candidates: Vec<Mapped<'_>>) -> Vec<Mapped<'_>> {
    let best = candidates.iter().map(|(_, d, _)| specificity(d)).max();
    candidates.retain(|(_, d, _)| Some(specificity(d)) == best);
    candidates
}

// Share the exact same precedence, coverage and projection rules between
// open expressions and calls in an indexed method contract.
pub(crate) fn select<'d>(
    analysis: &Analysis,
    mut result: Vec<Mapped<'d>>,
    types: &[Option<String>],
    dispatch: &mut Dispatch<'d>,
    rank: impl Fn(usize, &'d Declaration, usize, &str) -> (u8, Vec<(usize, String)>),
) -> Vec<Mapped<'d>> {
    if types.is_empty() {
        return zero_argument_matches(result);
    }
    if result.is_empty() {
        return result;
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
            if result.len() == 1 && first.free_parameter(slots[i]) {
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
    if comparisons > 65_536 || axes.iter().any(Vec::is_empty) {
        analysis.exhausted.set(true);
        dispatch.uncovered = true;
        return result;
    }
    let candidates: Vec<_> = result
        .iter()
        .map(|(_, d, map)| {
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
                            let (rank, vars) = rank(i, d, map[i], ty);
                            for (var, value) in vars {
                                bindings
                                    .entry(var)
                                    .or_default()
                                    .entry(value)
                                    .or_default()
                                    .push((i, j));
                            }
                            rank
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
    let Some(coverage) = coverage::solve(&candidates, &mut analysis.solver_budget.borrow_mut())
    else {
        analysis.exhausted.set(true);
        dispatch.uncovered = true;
        return result;
    };
    dispatch.uncovered |= coverage.missing;
    if coverage.missing && !dispatch.distributed {
        // A missing restriction (e.g. an unindexed enum) does not
        // invalidate argument labels or block shape for navigation.
        dispatch.incompatible = true;
        return result;
    }
    let mut winners = coverage.winners.into_iter();
    result.retain(|(_, method, map)| {
        let Some(projected) = winners.next().flatten() else {
            return false;
        };
        if !dispatch.distributed {
            return true;
        }
        for ((arms, selected), &slot) in axes.iter().zip(projected).zip(map) {
            for (ty, keep) in arms.iter().zip(selected) {
                if keep && let Some(ty) = ty {
                    dispatch.bind(method, slot, ty);
                }
            }
        }
        true
    });
    dispatch.incompatible = result.is_empty();
    result
}

impl<'a> Call<'a> {
    fn macro_api(&self, analysis: &Analysis<'a>) -> Option<&'a MacroApi> {
        analysis
            .macro_api
            .filter(|_| analysis.doc.macro_context(self.method))
    }

    // Keep useful evidence even when the next argument is still being typed.
    fn evidence(&self, analysis: &Analysis<'a>, depth: u8, syntax: bool) -> Vec<Option<String>> {
        self.args
            .iter()
            .map(|arg| {
                let node = if arg.node.kind() == "named_expr" {
                    arg.node.named_child(1)?
                } else {
                    arg.node
                };
                if syntax {
                    analysis.macro_type(node, depth + 1)
                } else {
                    analysis.argument_type(node, depth + 1)
                }
            })
            .collect()
    }

    fn rank(
        &self,
        analysis: &Analysis<'a>,
        types: &[Option<&str>],
        d: &Declaration,
        map: &[usize],
        api: Option<&MacroApi>,
    ) -> u8 {
        let mut bound = std::collections::BTreeMap::new();
        types
            .iter()
            .zip(map)
            .zip(&self.args)
            .filter_map(|((ty, &slot), arg)| {
                let ty = (*ty)?;
                let (rank, bindings) =
                    self.argument_rank(analysis, (d, slot), arg.node, (ty, None), api, None);
                for (var, value) in bindings {
                    if bound.get(&var).is_some_and(|prior| prior != &value) {
                        return Some(0);
                    }
                    bound.insert(var, value);
                }
                Some(rank)
            })
            .min()
            .unwrap_or(0)
    }

    fn argument_rank(
        &self,
        analysis: &Analysis<'a>,
        (d, slot): (&Declaration, usize),
        arg: Node<'a>,
        (ty, whole): (&str, Option<&str>),
        api: Option<&MacroApi>,
        receiver: Option<&Receiver>,
    ) -> (u8, Vec<(usize, String)>) {
        // Direct matches (including unrestricted arguments) precede
        // Crystal's implicit casts, which only apply to literals.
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
                if let Some(rank) = analysis.forall_match(
                    || {
                        if let Some(receiver) = receiver {
                            return receiver.clone();
                        }
                        self.method
                            .parent()
                            .and_then(|expr| expr.child_by_field_name("receiver"))
                            .and_then(|node| analysis.receiver(node, 0))
                            .unwrap_or_else(|| analysis.implicit(self.method))
                    },
                    d,
                    ty,
                    restriction,
                    whole,
                ) {
                    return rank;
                }
                // Implementation search tests each possible concrete receiver.
                // Its bindings can differ from the static type of the expression.
                let rank = if let Some(receiver) = receiver {
                    match analysis
                        .specialize(receiver, d.owner(), restriction)
                        .as_deref()
                    {
                        None | Some(UNKNOWN) => 1,
                        Some(wanted) => analysis.resolved_rank(ty, wanted),
                    }
                } else {
                    analysis.restriction_rank(self.method, d.owner(), ty, restriction)
                };
                match rank {
                    0 if ty == "Symbol" && analysis.enum_cast(arg, d.owner(), restriction) => 1,
                    0 if analysis.lib_conversion(d, arg, ty, restriction) => 1,
                    0 => 0,
                    rank => rank + 2,
                }
            }
        };
        (rank, vec![])
    }

    // When deciding whether to invoke a fallback, unknown evidence must
    // leave a real method viable. Reject only incompatible call shapes or
    // concrete arguments that fail the existing overload restrictions.
    pub(crate) fn viable(&self, analysis: &Analysis<'a>, d: &Declaration, depth: u8) -> bool {
        let Some(map) = self.mapping(d, true) else {
            return false;
        };
        if map.iter().all(|&i| restriction(&d.parameters[i]).is_none()) {
            return true;
        }
        let api = self.macro_api(analysis);
        let types = self.evidence(analysis, depth, api.is_some());
        let row: Vec<_> = types
            .iter()
            .map(|ty| ty.as_deref().filter(|t| unions::members(t).len() == 1))
            .collect();
        row.iter().all(Option::is_none) || self.rank(analysis, &row, d, &map, api) > 0
    }

    fn matching<'b>(
        &self,
        analysis: &Analysis<'a>,
        candidates: impl Iterator<Item = (&'b str, &'b Declaration)>,
        depth: u8,
        dispatch: &mut Dispatch<'b>,
        receiver: Option<&Receiver>,
    ) -> Vec<(&'b str, &'b Declaration, Vec<usize>)> {
        let result: Vec<_> = candidates
            .filter_map(|(uri, d)| Some((uri, d, self.mapping(d, true)?)))
            .collect();
        if !self.args.is_empty()
            && (result.len() > 1
                || result.first().is_some_and(|(_, d, map)| {
                    map.iter()
                        .any(|&slot| restriction(&d.parameters[slot]).is_some())
                }))
        {
            let api = self.macro_api(analysis);
            let mut types = self.evidence(analysis, depth, api.is_some());
            for (i, ty) in types.iter_mut().enumerate() {
                let Some(actual) = ty else { continue };
                let restrictions = result.iter().filter_map(|(_, d, map)| {
                    Some((d.owner(), restriction(&d.parameters[map[i]])?))
                });
                if api.is_none()
                    && let Some(expanded) =
                        analysis.dispatch_types(self.method, actual, restrictions)
                {
                    *actual = expanded;
                }
            }
            return select(analysis, result, &types, dispatch, |i, d, slot, ty| {
                self.argument_rank(
                    analysis,
                    (d, slot),
                    self.args[i].node,
                    (ty, types[i].as_deref()),
                    api,
                    receiver,
                )
            });
        }
        if self.args.is_empty() && result.len() > 1 {
            return zero_argument_matches(result);
        }
        result
    }
}

impl<'a> Analysis<'a> {
    // Normal navigation can show the signature of an invalid call to help
    // fix it. A conflicting signature is not a possible implementation.
    pub(crate) fn applicable_overloads<'b>(
        &self,
        expr: Node<'a>,
        receiver: &Receiver,
        targets: Vec<(&'b str, &'b Declaration)>,
    ) -> Vec<(&'b str, &'b Declaration)> {
        let Some(call) = Call::from_expr(self.doc, expr) else {
            return vec![];
        };
        let mut dispatch = Dispatch::default();
        let matches = call.matching(self, targets.into_iter(), 0, &mut dispatch, Some(receiver));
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
        self.select_overloads(expr, targets, depth, &mut Dispatch::default())
    }

    pub(crate) fn select_overloads<'b>(
        &self,
        expr: Node<'a>,
        targets: Vec<(&'b str, &'b Declaration)>,
        depth: u8,
        dispatch: &mut Dispatch<'b>,
    ) -> Vec<(&'b str, &'b Declaration)> {
        if targets.is_empty() || targets.iter().any(|(_, d)| !d.callable()) {
            return targets;
        }
        let expr = expr
            .parent()
            .filter(|parent| parent.child_by_field_name("method") == Some(expr))
            .unwrap_or(expr);
        let Some(call) = Call::from_expr(self.doc, expr) else {
            return targets;
        };
        let mut matches = call.matching(self, targets.iter().copied(), depth, dispatch, None);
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
        if matches.is_empty() && !dispatch.distributed {
            targets
        } else {
            matches.into_iter().map(|(uri, d, _)| (uri, d)).collect()
        }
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

    pub fn signature_help(&self, byte: usize) -> Value {
        let Some(call) = Call::at(self.doc, byte) else {
            return Value::Null;
        };
        if call.method.kind() == "operator" {
            return Value::Null;
        }
        let mut signatures = Vec::new();
        let mut best = None;
        let api = call.macro_api(self);
        let evidence = call.evidence(self, 0, api.is_some());
        let types: Vec<_> = evidence.iter().map(Option::as_deref).collect();
        for (_, d) in self.candidates(&call) {
            let parameters: Vec<_> = d
                .parameters
                .iter()
                .map(|p| json!({"label":p.label}))
                .collect();
            let mut signature = json!({"label":d.signature,"parameters":parameters});
            if let Some(docs) = &d.documentation {
                signature["documentation"] = json!({"kind":"markdown","value":docs});
            }
            let active = call.active_parameter(d);
            if let Some(i) = active {
                signature["activeParameter"] = json!(i);
            }
            if active.is_some() || (d.parameters.is_empty() && call.args.is_empty()) {
                let score = call
                    .mapping(d, false)
                    .map_or(0, |map| call.rank(self, &types, d, &map, api));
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
            signatures.push(signature);
        }
        if signatures.is_empty() {
            return Value::Null;
        }
        let mut result = json!({"signatures":signatures,"activeSignature":0});
        if let Some((index, _)) = best {
            result["activeSignature"] = json!(index);
            if let Some(active) = result["signatures"][index]["activeParameter"].as_u64() {
                result["activeParameter"] = json!(active);
            }
        }
        result
    }

    pub fn inlay_hints(&self, start: usize, end: usize) -> Value {
        let mut hints = Vec::new();
        let mut cursor = self.doc.tree.walk();
        loop {
            let node = cursor.node();
            if node.start_byte() < end && node.end_byte() > start {
                if node.is_named() && !node.is_missing() {
                    self.type_hints_for(node, start, end, &mut hints);
                }
                if node.kind() == "argument_list"
                    && !node.has_error()
                    && let Some(call) = Call::from_list(self.doc, node, 0)
                    && call.method.kind() != "operator"
                    && call.args.iter().any(|arg| arg.name.is_none())
                {
                    self.hints_for_call(&call, start, end, &mut hints);
                }
                if cursor.goto_first_child() {
                    continue;
                }
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    // The outer call can contribute hints on both sides of a nested call.
                    hints.sort_by_key(|(byte, _)| *byte);
                    return Value::Array(hints.into_iter().map(|(_, hint)| hint).collect());
                }
            }
        }
    }

    fn hints_for_call(
        &self,
        call: &Call<'a>,
        start: usize,
        end: usize,
        hints: &mut Vec<(usize, Value)>,
    ) {
        let matches: Vec<_> = self
            .resolved_targets(call.method, call.method.start_byte(), false)
            .into_iter()
            .filter(|(_, d)| d.callable())
            .filter_map(|(_, d)| Some((d, call.mapping(d, true)?)))
            .collect();
        let Some((first, indices)) = matches.first() else {
            return;
        };
        for (i, arg) in call.args.iter().enumerate() {
            let byte = arg.node.start_byte();
            if !(start..end).contains(&byte) || arg.name.is_some() {
                continue;
            }
            let param = &first.parameters[indices[i]];
            if param.kind != ParameterKind::Positional
                || matches!(param.name.as_str(), "" | "_")
                || matches.iter().any(|(d, map)| {
                    let p = &d.parameters[map[i]];
                    p.kind != param.kind || p.name != param.name
                })
            {
                continue;
            }
            let expr = arg.node.child_by_field_name("method").unwrap_or(arg.node);
            if self.doc.source(expr).trim_start_matches('@') == param.name {
                continue;
            }
            hints.push((
                byte,
                json!({
                    "kind":2, "label":format!("{}:",param.name), "paddingRight":true,
                    "position":self.doc.range(arg.node)["start"]
                }),
            ));
        }
    }
}
