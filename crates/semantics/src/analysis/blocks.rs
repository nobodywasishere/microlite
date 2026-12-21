use super::{Ctx, Declaration, Receiver, Summary, unions};
use crate::index::{ParameterKind, YieldSite};
pub(super) use crate::types::generics::proc_signature as signature;
use crate::types::generics::tuple_fields;
use crate::types::unions::UNKNOWN;
use microlite_types::Limits;
use microlite_types::traced_type;
use tree_sitter::Node;

// Crystal compares each element of a tuple pattern against the subject
// at the same position. A normal condition compares the whole subject.
fn case_subject(call: Node) -> Option<Node> {
    let mut pattern = call;
    let mut position = None;
    if let Some(tuple) = call.parent().filter(|node| node.kind() == "tuple") {
        pattern = tuple;
        position = Some(
            tuple
                .named_children(&mut tuple.walk())
                .filter(|node| !node.is_extra())
                .position(|node| node == call)?,
        );
    }
    let arm = pattern
        .parent()
        .filter(|node| matches!(node.kind(), "when" | "in"))?;
    if !arm
        .children_by_field_name("cond", &mut arm.walk())
        .any(|cond| cond == pattern)
    {
        return None;
    }
    let subject = arm
        .parent()
        .filter(|node| node.kind() == "case")?
        .child_by_field_name("cond")?;
    match position {
        None => Some(subject),
        Some(i) if subject.kind() == "tuple" => subject
            .named_children(&mut subject.walk())
            .filter(|node| !node.is_extra())
            .nth(i),
        _ => None,
    }
}

fn tuple_field(name: &str, pos: usize, count: usize) -> Option<String> {
    crate::types::generics::destructure(name, pos, count, None)
}

// A spread expands in place before the compiler binds any block parameters.
// Keep a tuple yielded without a star intact until the final unpacking step.
fn spread_input(
    paths: &crate::types::Interner,
    site: &YieldSite,
    count: usize,
    pos: usize,
    mut infer: impl FnMut(usize) -> Option<Receiver>,
) -> Option<Receiver> {
    let mut expanded = Vec::new();
    for (i, input) in site.values.iter().enumerate() {
        // A later, possibly unknown spread cannot shift the prefix.
        if expanded.len() >= count {
            break;
        }
        let value = infer(i);
        if input.splat {
            let tuple = value?;
            if tuple.class || unions::members(&tuple.name).len() != 1 {
                return None;
            }
            let fields = tuple_fields(&tuple.name)?;
            if Limits::reached(
                "BLOCK_FIELDS",
                expanded.len() + fields.len() > Limits::BLOCK_FIELDS,
            ) {
                return None;
            }
            expanded.extend(fields.into_iter().map(|field| Some(paths.member(field))));
        } else {
            expanded.push(value);
        }
    }
    if expanded.len() == 1 && count > 1 {
        let tuple = expanded.pop()??;
        return Some(paths.member(&tuple_field(&tuple.name, pos, count)?));
    }
    if expanded.len() < count {
        return None;
    }
    expanded.get(pos)?.clone()
}

// Both overloads use the same SDK contract: one collection pack, with
// either an unrestricted block or a returned array of the yielded tuples.
pub(super) fn enumerable_zip(method: &Declaration) -> bool {
    if method.owner() != "Enumerable"
        || !matches!(method.name.as_str(), "zip" | "zip?")
        || method.class_method
        || method.generated
    {
        return false;
    }
    let Some((pack, rest)) = method.parameters.split_first() else {
        return false;
    };
    pack.kind == ParameterKind::Splat
        && pack.ty.as_deref().is_some_and(|ty| {
            unions::members(ty)
                .iter()
                .all(|name| matches!(*name, "Indexable" | "Iterable" | "Iterator"))
        })
        && match rest {
            [] => !method.yields && !matches!(method.summary().0, Some(Summary::Named(_))),
            [block] => block.kind == ParameterKind::Block && block.ty.is_none(),
            _ => false,
        }
}

// The grammar flattens |a, (b, c)| into one parameter list. Track the
// position and arity at each level so (b, c) consumes one yielded value.
fn block_slots(list: Node, param: Node) -> Option<Vec<(usize, usize)>> {
    let mut groups = vec![(None, 0)];
    let mut path = Vec::new();
    for child in list.children(&mut list.walk()).filter(|n| !n.is_extra()) {
        match child.kind() {
            "(" => groups.push((None, 0)),
            ")" => {
                let (index, count) = groups.pop()?;
                let outer = groups.last_mut()?;
                if let Some(index) = index {
                    path.push((index, count));
                    outer.0 = Some(outer.1);
                }
                outer.1 += 1;
            }
            "param" => {
                let group = groups.last_mut()?;
                if child == param {
                    group.0 = Some(group.1);
                }
                group.1 += 1;
            }
            "," => {}
            _ => return None,
        }
    }
    let [(Some(index), count)] = groups.as_slice() else {
        return None;
    };
    path.push((*index, *count));
    Some(path)
}

impl<'a> Ctx<'a> {
    pub(super) fn block_parameter_type(
        &self,
        param: Node<'a>,
        depth: u8,
    ) -> Option<super::TypeRef> {
        let list = param.parent()?;
        let call = list
            .parent()?
            .parent()
            .filter(|n| matches!(n.kind(), "call" | "implicit_object_call"))?;
        if Limits::expression(depth) {
            return None;
        }
        let mut slots = block_slots(list, param)?;
        let (pos, count) = slots.pop()?;
        let mut ty = self.block_input(call, count, pos, depth)?;
        for (pos, count) in slots.into_iter().rev() {
            ty = self.paths.typed(&tuple_field(&ty, pos, count)?);
        }
        Some(ty)
    }

    // Both &.a.b and when .a.b start from an implicit value and dispatch
    // subsequent calls on the result of the preceding one.
    pub fn shorthand_receiver(&self, expr: Node<'a>, depth: u8) -> Option<Receiver> {
        if Limits::expression(depth) {
            return None;
        }
        let mut outer = expr;
        while let Some(parent) = outer
            .parent()
            .filter(|n| n.kind() == "implicit_object_call")
        {
            outer = parent;
        }
        if let Some(subject) = case_subject(outer) {
            return self.receiver(
                expr.child_by_field_name("receiver").unwrap_or(subject),
                depth + 1,
            );
        }
        // Until a method name is typed, the parser can put &. directly
        // in the argument list without a block_argument wrapper.
        let arg = if outer.is_error() && self.doc.source(outer) == "&." {
            outer
        } else {
            outer.parent().filter(|n| n.kind() == "block_argument")?
        };
        let call = arg
            .parent()
            .filter(|n| n.kind() == "argument_list")?
            .parent()
            .filter(|n| matches!(n.kind(), "call" | "implicit_object_call"))?;
        let source = if let Some(name) = self.block_input(call, 1, 0, depth + 1) {
            Receiver { name, class: false }
        } else if arg.is_error() {
            return None;
        } else {
            // A forwarded send can have one declaration even though the
            // untyped parameter has several possible implementations.
            let id = self.open_parameter(call)?;
            let mut first = expr;
            while let Some(inner) = first.child_by_field_name("receiver") {
                first = inner;
            }
            self.solve_receiver(id, super::structural::Goal::Operation(first))?
        };
        if let Some(inner) = expr.child_by_field_name("receiver") {
            self.project_member(source, inner, depth + 1)
        } else {
            Some(source)
        }
    }

    fn forwarded_block(&self, call: Node<'a>, depth: u8) -> Option<(Receiver, String, bool)> {
        let (_, wrapper) = self.macro_at_call(call)?;
        let (object, name) = wrapper.macro_scope.as_ref()?.block_call.as_ref()?;
        let recv = if object == "self" {
            self.implicit(call)
        } else if object.starts_with(':') || object.starts_with(char::is_uppercase) {
            self.paths.class(&self.resolve_type(call, object))
        } else {
            let id = self.binding(call, object)?;
            self.receiver(id, depth + 1)?
        };
        Some((recv, name.clone(), object != "self"))
    }

    pub(super) fn block_input(
        &self,
        call: Node<'a>,
        count: usize,
        pos: usize,
        depth: u8,
    ) -> Option<super::TypeRef> {
        let forwarded = self.forwarded_block(call, depth);
        let direct = forwarded.is_none();
        let (recv, name, external) = forwarded.or_else(|| self.dispatch(call, depth))?;
        recv.distribute(&self.paths, |recv| {
            let mut methods = self.call_targets(call, recv, &name, external);
            if direct {
                methods = self.narrow_overloads(call, methods, depth);
            } else {
                // Splices can rearrange arguments. Only trust block annotations
                // independent of the wrapper's call shape, across all overloads.
                methods.retain(|(_, d)| d.accepts_block());
                if methods.iter().any(|(_, d)| {
                    d.signature.contains("forall")
                        || !d
                            .parameters
                            .iter()
                            .any(|p| p.kind == ParameterKind::Block && p.ty.is_some())
                }) {
                    return None;
                }
            }
            self.block_input_for(Some(call), recv, methods, count, pos, depth)
        })
        .filter(|ty| ty.name != "NoReturn")
        .map(|ty| ty.name)
    }

    // A detached inner call can use its receiver and declaration. The
    // outer wrapper's argument expressions must not bind its parameters.
    pub(super) fn block_input_for(
        &self,
        call: Option<Node<'a>>,
        recv: &Receiver,
        candidates: Vec<(&str, &Declaration)>,
        count: usize,
        pos: usize,
        depth: u8,
    ) -> Option<Receiver> {
        self.block_input_with_budget(
            call,
            recv,
            candidates,
            count,
            pos,
            &mut Limits::summary_budget(depth)?,
        )
    }

    // Nested forwarding may branch at each yield site or overload. Share
    // the remaining work across all branches, even without a call node.
    pub(super) fn block_input_with_budget(
        &self,
        call: Option<Node<'a>>,
        recv: &Receiver,
        mut candidates: Vec<(&str, &Declaration)>,
        count: usize,
        pos: usize,
        budget: &mut u8,
    ) -> Option<Receiver> {
        let depth = Limits::depth_from_budget(*budget);
        // An abstract requirement on an included module (e.g. Enumerable(T))
        // can have a less specific block restriction than its implementation.
        if candidates
            .iter()
            .any(|(_, d)| !d.signature.starts_with("abstract def "))
        {
            candidates.retain(|(_, d)| !d.signature.starts_with("abstract def "));
        }
        if let [(_, method)] = candidates.as_slice()
            && method.macro_scope.is_some()
        {
            let call = call?;
            let list = call
                .child_by_field_name("block")?
                .child_by_field_name("params")?;
            let param = list
                .named_children(&mut list.walk())
                .filter(|p| !p.is_extra())
                .nth(pos)?;
            let name = self.doc.source(param.child_by_field_name("name")?);
            return self
                .expanded(call, Some((recv, method)), depth, Some(name))
                .filter(|ty| !ty.class);
        }
        if let [(_, wrapper)] = candidates.as_slice()
            && matches!(wrapper.summary().0, Some(Summary::Forward { .. }))
            && !wrapper
                .parameters
                .iter()
                .any(|p| p.kind == ParameterKind::Block && p.ty.is_some())
        {
            let call = call?;
            return self.forwarded_call(
                recv,
                wrapper,
                call,
                &mut Limits::summary_budget(depth.saturating_add(1))?,
                |arm, name, depth| {
                    let methods = self.narrow_overloads(call, self.lookup(arm, name, true), depth);
                    self.block_input_for(Some(call), arm, methods, count, pos, depth)
                },
            );
        }
        let mut result: Option<String> = None;
        for (uri, method) in candidates {
            let block = method
                .parameters
                .iter()
                .find(|p| p.kind == ParameterKind::Block);
            if block.is_none() && !method.yields {
                continue;
            }
            let ty = if let Some(restriction) = block.and_then(|p| p.ty.as_deref()) {
                let (inputs, _) = signature(restriction)?;
                let unpack = count > 1 && inputs.len() == 1;
                let input = *inputs.get(if unpack { 0 } else { pos })?;
                let ty = match call {
                    Some(call) => self.yielded_type(call, recv, method, input, depth)?,
                    // A detached call still binds receiver variables. Only
                    // inputs that need a method variable require its arguments.
                    None if !super::forall::mentions(method, input) => {
                        self.specialize(recv, method.owner(), input)?
                    }
                    None => return None,
                };
                if unpack {
                    tuple_field(&ty, pos, count)?
                } else {
                    ty
                }
            } else if method.owner() == "Enumerable" && method.name == "each_with_index" {
                // The SDK yields T and a counter starting at offset = 0
                // through an unrestricted block.
                match pos {
                    0 => {
                        let element = self.specialize(recv, "Enumerable", "T")?;
                        if element == "T" {
                            return None;
                        }
                        element
                    }
                    1 => match call
                        .and_then(|node| node.child_by_field_name("arguments"))
                        .and_then(|a| a.named_child(0))
                    {
                        None => "Int32".into(),
                        Some(offset) if self.range_or_integer(offset, depth + 1) == Some(false) => {
                            self.receiver(offset, depth + 1)?.name.to_string()
                        }
                        _ => return None,
                    },
                    _ => return None,
                }
            } else if recv.class
                && method.name == "build"
                && pos == 0
                && matches!(method.owner(), "String" | "JSON")
            {
                // These stdlib overloads all forward an untyped & block to a builder.
                let builder = format!("{}::Builder", method.owner());
                if !self
                    .program
                    .files
                    .iter()
                    .any(|(_, idx)| idx.constants.contains_key(&builder))
                {
                    return None;
                }
                builder
            } else {
                self.inferred_block_input((uri, method), call, recv, pos, count, budget)?
            };
            if let Some(prior) = result
                && prior != ty
            {
                // Overloads must agree on every known input. A missing
                // yield path in either overload keeps that input open.
                let known = |name: &str| {
                    unions::join(unions::members(name).into_iter().filter(|&t| t != UNKNOWN))
                };
                if known(&prior)? != known(&ty)? {
                    return None;
                }
                result = Some(unions::join([prior, ty])?);
            } else {
                result = Some(ty);
            }
        }
        Some(self.paths.instance(&result?))
    }

    // A splat parameter is a tuple of the arguments mapped to that slot.
    // Keep fixed and named arguments out, and retain unknown tuple fields.
    pub(super) fn variadic_tuple(
        &self,
        call: Node<'a>,
        method: &Declaration,
        slot: usize,
        depth: u8,
        zip: Option<&Receiver>,
    ) -> Option<Receiver> {
        if Limits::expression(depth) {
            return None;
        }
        let call = crate::parameters::Call::expanded(self.doc, call)?;
        if Limits::reached("BLOCK_ARGUMENTS", call.args.len() > Limits::BLOCK_ARGUMENTS) {
            return None;
        }
        let mapping = call.mapping(method, true)?;
        let values = call
            .args
            .iter()
            .zip(mapping)
            .filter(|(_, position)| *position == slot)
            .map(|(arg, _)| (arg, self.receiver(arg.value(), depth + 1)));
        let mut fields = Vec::new();
        if let Some(main) = zip {
            // The primary enumerable sets the length. Only secondary
            // collections can run short and produce Nil in zip?.
            let owners = unions::members(method.parameters[slot].ty.as_deref()?);
            fields.push(self.specialize(main, method.owner(), "T")?);
            for (_, actual) in values {
                let element = actual.and_then(|value| {
                    value.distribute(&self.paths, |arm| {
                        if arm.class {
                            return None;
                        }
                        let ty = owners.iter().find_map(|owner| {
                            self.specialize(arm, owner, "T").filter(|name| name != "T")
                        })?;
                        Some(self.paths.member(&ty))
                    })
                });
                let name = crate::types::display(element);
                fields.push(if method.name == "zip?" {
                    unions::optional(&name)?
                } else {
                    name
                });
            }
        } else {
            let named = method.parameters.get(slot)?.kind == ParameterKind::Keywords;
            for (arg, value) in values {
                let ty = crate::types::display(value);
                fields.push(if named {
                    // Preserve the spelling of quoted labels in the type.
                    let key = self.doc.source(arg.node.child_by_field_name("name")?);
                    format!("{key}: {ty}")
                } else {
                    ty
                });
            }
            if named && fields.is_empty() {
                return Some(self.paths.instance("NamedTuple()"));
            }
        }
        let name = traced_type!(format!("{{{}}}", fields.join(", ")));
        Limits::fits_type(&name).then(|| self.paths.instance(&name))
    }

    fn inferred_block_input(
        &self,
        (uri, method): (&str, &Declaration),
        call: Option<Node<'a>>,
        recv: &Receiver,
        pos: usize,
        count: usize,
        budget: &mut u8,
    ) -> Option<String> {
        use crate::index::BlockInputs;
        let (inputs, limited) = method.yield_inputs();
        self.queries.dependencies.read_summary(limited);
        let sites = match inputs {
            BlockInputs::Unknown => return None,
            BlockInputs::Unused => return Some("NoReturn".into()),
            BlockInputs::Sites(sites) => sites,
        };
        let mut result = unions::Results::new(&self.paths);
        let depth = Limits::depth_from_budget(*budget);
        *budget = Limits::consume_summary(*budget)?;
        for site in sites {
            let mut infer = |slot: usize| {
                let summary = &site.values.get(slot)?.value;
                let dispatch = Default::default();
                let value = self.summary_result(
                    recv,
                    method,
                    summary,
                    call.map(|node| super::returns::Inputs {
                        node: Some(node),
                        dispatch: &dispatch,
                        vars: None,
                        block_result: None,
                    }),
                    budget,
                );
                if value.is_none()
                    && call.is_some()
                    && uri == self.uri
                    && !method.generated
                    && self.expansion.is_none()
                    && matches!(
                        summary,
                        Summary::Unknown | Summary::Projection { .. } | Summary::Yielded { .. }
                    )
                {
                    // The index can lose the block body or the arguments
                    // needed to select a forwarded call's overload. Both
                    // are available at the original yield in this document.
                    self.local_yield_value(site.start, slot)
                } else {
                    value
                }
            };
            if site.values.iter().any(|input| input.splat) {
                result.add_type(spread_input(&self.paths, site, count, pos, infer))?;
                continue;
            }
            let unpack = count > 1 && site.values.len() == 1;
            let slot = if unpack { 0 } else { pos };
            // Enumerable forwards one tuple from its macro-generated loop.
            let value = infer(slot).or_else(|| {
                if site.values.len() == 1 && enumerable_zip(method) {
                    self.variadic_tuple(call?, method, 0, depth, Some(recv))
                } else {
                    None
                }
            });
            if unpack {
                let field = value.and_then(|ty| tuple_field(&ty.name, pos, count));
                result.add(field.as_deref().unwrap_or(UNKNOWN), false)?;
            } else {
                result.add_type(value)?;
            }
        }
        result.name()
    }

    fn local_yield_value(&self, start: usize, slot: usize) -> Option<Receiver> {
        let site = self
            .doc
            .tree
            .root_node()
            .named_descendant_for_byte_range(start, start + 1)?;
        if site.kind() != "yield" {
            return None;
        }
        let args = site
            .named_children(&mut site.walk())
            .find(|n| n.kind() == "argument_list")?;
        let expr = args
            .named_children(&mut args.walk())
            .filter(|n| !n.is_extra())
            .nth(slot)?;
        self.hint_type(if expr.kind() == "splat" {
            expr.named_child(0)?
        } else {
            expr
        })
    }
}

#[cfg(test)]
mod type_tests {
    use super::*;
    #[test]
    fn block_signatures_keep_nested_arrows_and_grouped_inputs() {
        assert_eq!(
            signature("(Array(A | B), (C -> D)) -> {E, F}"),
            Some((vec!["Array(A | B)", "(C -> D)"], "{E, F}"))
        );
        assert_eq!(
            signature("Proc(Proc(A, B), C)"),
            Some((vec!["Proc(A, B)"], "C"))
        );
        assert_eq!(signature("->"), Some((vec![], "")));
        assert_eq!(signature("Proc("), None);
    }
}
