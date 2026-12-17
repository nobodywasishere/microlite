use crate::{
    analysis::{Analysis, macro_api::MacroApi},
    document::Document,
    index::{Declaration, Parameter, ParameterKind},
    syntax::ancestors,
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

pub(crate) struct Argument<'a> {
    pub(crate) node: Node<'a>,
    pub(crate) name: Option<&'a str>,
}

impl<'a> Argument<'a> {
    pub(crate) fn value(&self) -> Node<'a> {
        if self.node.kind() == "named_expr" {
            self.node.named_child(1).unwrap_or(self.node)
        } else {
            self.node
        }
    }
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

// The same labels, required slots and splats apply to both source calls
// and symbolic calls retained by a closed declaration.
pub(crate) fn map_slots<'a>(
    d: &Declaration,
    labels: impl ExactSizeIterator<Item = Option<&'a str>>,
    complete: bool,
) -> Option<Vec<usize>> {
    match_slots(d, labels, complete).ok()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SlotError {
    Extra(usize),
    UnknownLabel(usize),
    Duplicate(usize),
    Missing(usize),
}

pub(crate) fn match_slots<'a>(
    d: &Declaration,
    labels: impl ExactSizeIterator<Item = Option<&'a str>>,
    complete: bool,
) -> Result<Vec<usize>, SlotError> {
    use ParameterKind::*;
    use SlotError::*;
    let params = &d.parameters;
    let mut result = Vec::with_capacity(labels.len());
    let mut pos = 0;
    for (arg, label) in labels.enumerate() {
        let i = if let Some(name) = label {
            params
                .iter()
                .position(|p| {
                    matches!(p.kind, Positional | Named) && p.name == name && p.name != "_"
                })
                .or_else(|| params.iter().position(|p| p.kind == Keywords))
                .ok_or(UnknownLabel(arg))?
        } else {
            match params.get(pos).ok_or(Extra(arg))?.kind {
                Positional => {
                    pos += 1;
                    pos - 1
                }
                Splat => pos,
                _ => return Err(Extra(arg)),
            }
        };
        if !matches!(params[i].kind, Splat | Keywords) && result.contains(&i) {
            return Err(Duplicate(arg));
        }
        result.push(i);
    }
    if complete
        && let Some((slot, _)) = params
            .iter()
            .enumerate()
            .find(|(i, p)| p.required && !result.contains(i))
    {
        return Err(Missing(slot));
    }
    Ok(result)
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

fn label<'a>(doc: &'a Document, node: Node<'a>) -> Option<&'a str> {
    let name = doc.source(node.child_by_field_name("name")?);
    Some(
        name.strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(name),
    )
}

pub(crate) struct Call<'a> {
    pub(crate) method: Node<'a>,
    pub(crate) args: Vec<Argument<'a>>,
    active: usize,
    pub(crate) block: Option<Node<'a>>,
}

impl<'a> Call<'a> {
    fn new(method: Node<'a>) -> Option<Self> {
        if !matches!(method.kind(), "identifier" | "operator") || method.is_missing() {
            return None;
        }
        Some(Self {
            method,
            args: vec![],
            active: 0,
            block: method
                .parent()
                .filter(|p| p.child_by_field_name("method") == Some(method))
                .and_then(|p| p.child_by_field_name("block")),
        })
    }

    pub(crate) fn from_expr(doc: &'a Document, expr: Node<'a>) -> Option<Self> {
        if expr.has_error() {
            return None;
        }
        if matches!(expr.kind(), "assign_call" | "op_assign") {
            let (method, assignment) = if expr.kind() == "op_assign" {
                // x += y sends +(y) to the old value. The short-circuit
                // assignments test truthiness and do not send operators.
                let op = expr
                    .named_children(&mut expr.walk())
                    .find(|n| n.kind() == "operator")?;
                if matches!(doc.source(op), "&&=" | "||=") {
                    return None;
                }
                (op, expr)
            } else {
                let parent = expr.parent().filter(|p| p.kind() == "assign")?;
                (expr.child_by_field_name("method")?, parent)
            };
            let mut call = Self::new(method)?;
            call.args.push(Argument {
                node: assignment.child_by_field_name("rhs")?,
                name: None,
            });
            return Some(call);
        }
        // Bracket arguments use the same parameter mapping, without
        // turning [] into a normal call for signature or parameter hints.
        if expr.kind() == "index_call" {
            let list = expr.child_by_field_name("arguments")?;
            let mut args: Vec<_> = list
                .named_children(&mut list.walk())
                .filter(|n| !n.is_extra())
                .map(|node| Argument { node, name: None })
                .collect();
            if let Some(parent) = expr.parent()
                && parent.kind() == "assign"
                && parent.child_by_field_name("lhs") == Some(expr)
            {
                let rhs = parent.child_by_field_name("rhs")?;
                args.push(Argument {
                    node: rhs,
                    name: None,
                });
            }
            return Some(Self {
                method: expr.child_by_field_name("method")?,
                args,
                active: 0,
                block: None,
            });
        }
        // While typing "foo(1) {" the unfinished block can be a sibling.
        if expr.next_named_sibling().is_some_and(|next| {
            next.is_error()
                && next.start_position().row == expr.end_position().row
                && matches!(next.child(0).map(|n| n.kind()), Some("(" | "{" | "do"))
        }) {
            return None;
        }
        // An unqualified zero-argument call is a bare identifier. Name
        // lookup has already excluded locals. Declarations are not calls.
        if expr.kind() == "identifier" {
            let parent = expr.parent()?;
            if parent.is_error() || parent.child_by_field_name("name") == Some(expr) {
                return None;
            }
        } else if !matches!(expr.kind(), "call" | "implicit_object_call") {
            return None;
        }
        if let Some(args) = expr.child_by_field_name("arguments") {
            return Self::from_list(doc, args, 0);
        }
        let mut call = Self::new(expr.child_by_field_name("method").unwrap_or(expr))?;
        if crate::analysis::super_calls::is_super(doc, expr) {
            call.forward_parameters(doc, expr)?;
        }
        Some(call)
    }

    // A literal tuple fixes the arity and preserves each argument's
    // source range. A dynamic splat may still fill any missing slot.
    pub(crate) fn expand_splats(&mut self, doc: &'a Document) -> Option<()> {
        if !self
            .args
            .iter()
            .any(|a| matches!(a.node.kind(), "splat" | "double_splat"))
        {
            return Some(());
        }
        for arg in std::mem::take(&mut self.args) {
            let kind = match arg.node.kind() {
                "splat" => "tuple",
                "double_splat" => "named_tuple",
                _ => {
                    self.args.push(arg);
                    continue;
                }
            };
            let tuple = arg.node.named_child(0).filter(|n| n.kind() == kind)?;
            for node in tuple
                .named_children(&mut tuple.walk())
                .filter(|n| !n.is_extra())
            {
                if node.kind() == "splat" {
                    return None;
                }
                self.args.push(Argument {
                    node,
                    name: label(doc, node),
                });
            }
        }
        Some(())
    }

    // The normalizer expands bare super to the enclosing method's local
    // parameters. super() is an explicit argument list and bypasses this.
    fn forward_parameters(&mut self, doc: &'a Document, expr: Node<'a>) -> Option<()> {
        let method = ancestors(expr).find(|n| n.kind() == "method_def")?;
        let Some(params) = method.child_by_field_name("params") else {
            return Some(());
        };
        let mut named = false;
        for param in params.named_children(&mut params.walk()) {
            match param.kind() {
                "param" => {
                    let node = param.child_by_field_name("name")?;
                    let name = named.then(|| {
                        let id = param.child_by_field_name("extern_name").unwrap_or(node);
                        doc.source(id).trim_start_matches('@')
                    });
                    self.args.push(Argument { node, name });
                }
                "splat_param" if param.child_by_field_name("name").is_none() => named = true,
                // An unknown number of arguments cannot select one overload.
                "splat_param" | "double_splat_param" => return None,
                _ => {}
            }
        }
        Some(())
    }

    // Only direct commas count. Commas inside a nested call, literal or
    // block belong to the expression tree under one argument.
    fn from_list(doc: &'a Document, list: Node<'a>, byte: usize) -> Option<Self> {
        let (method, start) = if list.is_error() {
            // An unfinished "fetch(" often leaves a bare identifier followed
            // by an ERROR sibling. Use its open delimiter, never a text scan.
            let open = list
                .children(&mut list.walk())
                .take_while(|n| n.end_byte() <= byte)
                .filter(|n| matches!(n.kind(), "(" | ")"))
                .last()
                .filter(|n| n.kind() == "(")?;
            let at = open.start_byte();
            let id = doc
                .tree
                .root_node()
                .named_descendant_for_byte_range(at.checked_sub(1)?, at)?;
            if id
                .parent()
                .is_some_and(|n| n.child_by_field_name("name") == Some(id))
                || id
                    .prev_sibling()
                    .is_some_and(|n| matches!(n.kind(), "def" | "macro" | "fun"))
            {
                return None;
            }
            (id, open.end_byte())
        } else {
            let call = list
                .parent()
                .filter(|n| matches!(n.kind(), "call" | "implicit_object_call"))?;
            (call.child_by_field_name("method")?, list.start_byte())
        };
        let mut call = Self::new(method)?;
        for n in list.children(&mut list.walk()) {
            if n.start_byte() < start || (list.is_error() && n.start_byte() >= byte) {
                continue;
            }
            if n.kind() == "," && n.end_byte() <= byte {
                call.active += 1;
            }
            if !n.is_named() || n.is_missing() || n.is_extra() || n.is_error() {
                continue;
            }
            // A forwarded &proc or &.method is the block, not a positional value.
            if n.kind() == "block_argument" {
                call.block = Some(n);
                continue;
            }
            let name = match n.kind() {
                "named_expr" => label(doc, n),
                // While typing "fetch(limit: )" the colon is an ERROR node.
                "identifier" if list.has_error() && doc.text[n.end_byte()..].starts_with(':') => {
                    Some(doc.source(n))
                }
                _ => None,
            };
            call.args.push(Argument { node: n, name });
        }
        Some(call)
    }

    fn at(doc: &'a Document, byte: usize) -> Option<Self> {
        let before = doc.text[..byte].trim_end().len();
        let leaf = doc
            .tree
            .root_node()
            .descendant_for_byte_range(before.checked_sub(1)?, before)?;
        if leaf.kind() == "comment" && !doc.text[before..byte].contains('\n') {
            return None;
        }
        for list in ancestors(leaf) {
            if list.kind() == "argument_list" {
                if list.end_byte() <= byte {
                    let closed = list
                        .child(list.child_count().saturating_sub(1))
                        .is_some_and(|n| n.kind() == ")" && !n.is_missing());
                    let bare = list.child(0).is_some_and(|n| n.kind() != "(");
                    if closed || (bare && doc.text[before..byte].contains('\n')) {
                        continue;
                    }
                }
                if let Some(call) = Self::from_list(doc, list, byte) {
                    return Some(call);
                }
            } else if list.is_error()
                && let Some(call) = Self::from_list(doc, list, byte)
            {
                return Some(call);
            }
        }
        None
    }

    fn block_matches(&self, d: &Declaration) -> bool {
        self.block.is_some() == d.accepts_block()
    }

    // Match shape, not types. An unknown expansion makes later positions
    // uncertain; treat the entire mapping as unavailable in that case.
    pub(crate) fn mapping(&self, d: &Declaration, complete: bool) -> Option<Vec<usize>> {
        if complete && !self.block_matches(d) {
            return None;
        }
        if self
            .args
            .iter()
            .any(|arg| matches!(arg.node.kind(), "splat" | "double_splat"))
        {
            return None;
        }
        map_slots(d, self.args.iter().map(|arg| arg.name), complete)
    }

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

    fn active_parameter(&self, d: &Declaration) -> Option<usize> {
        if self.active >= self.args.len()
            && self.block.is_some_and(|b| b.kind() == "block_argument")
        {
            return d
                .parameters
                .iter()
                .position(|p| p.kind == ParameterKind::Block);
        }
        let mapped = self.mapping(d, false)?;
        mapped.get(self.active).copied().or_else(|| {
            d.parameters
                .iter()
                .enumerate()
                .position(|(i, p)| p.kind == ParameterKind::Splat || !mapped.contains(&i))
        })
    }
}

pub(crate) fn accepts_call<'a>(doc: &'a Document, expr: Node<'a>, d: &Declaration) -> bool {
    Call::from_expr(doc, expr)
        .and_then(|call| call.mapping(d, true))
        .is_some()
}

// Use the same positional and named argument mapping for inferring a
// declaration's parameters as for the labels at its call sites.
pub(crate) fn argument_for<'a>(
    doc: &'a Document,
    expr: Node<'a>,
    d: &Declaration,
    index: usize,
) -> Option<Option<Node<'a>>> {
    let call = Call::from_expr(doc, expr)?;
    let map = call.mapping(d, true)?;
    let Some(i) = map.iter().position(|&j| j == index) else {
        return Some(None);
    };
    let arg = call.args[i].node;
    Some(Some(if arg.kind() == "named_expr" {
        arg.named_child(1)?
    } else {
        arg
    }))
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
