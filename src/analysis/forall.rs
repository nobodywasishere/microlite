use super::generics::{applied, applied_name, named_field};
use super::{Analysis, Declaration, Receiver, Summary, unions};
use crate::types::unions::UNKNOWN;
use crate::{
    index::ParameterKind,
    parameters::{Call, Dispatch},
};
use std::collections::BTreeMap;
use tree_sitter::Node;

// Keep a qualified name together: neither Unit nor Other::U refers to U.
pub(super) fn separator(c: char) -> bool {
    !c.is_alphanumeric() && !matches!(c, '_' | ':')
}

// Some optimized implementations (e.g. Array#map_with_index) leave the
// yielded result unrestricted. Use the inherited signature only when the
// entire call shape agrees and the parent names that result in its return.
pub(super) fn contract<'a>(matches: &[(&str, &'a Declaration)]) -> Option<&'a Declaration> {
    let [(_, implementation), (_, parent)] = matches else {
        return None;
    };
    let (block, args) = implementation.parameters.split_last()?;
    let (expected, params) = parent.parameters.split_last()?;
    let (input, output) = super::blocks::signature(block.ty.as_deref()?)?;
    let (other, var) = super::blocks::signature(expected.ty.as_deref()?)?;
    let (_, vars) = parent.signature.rsplit_once("forall")?;
    let Summary::Named(result) = parent.ty.as_ref()? else {
        return None;
    };
    // A constructor with a block identifies the container, but the
    // matching inherited contract can also bind its element type.
    let compatible = match implementation.ty.as_ref() {
        None => true,
        Some(Summary::ClassCall {
            owner,
            name,
            block: true,
        }) => {
            name == "new"
                && result
                    .split_once('(')
                    .is_some_and(|(base, _)| base == owner)
        }
        _ => false,
    };
    (implementation.owner() != parent.owner()
        && compatible
        && implementation.yields
        && block.kind == ParameterKind::Block
        && expected.kind == ParameterKind::Block
        && input == other
        && output == UNKNOWN
        && vars.split(',').any(|s| s.trim() == var)
        && result.split(separator).any(|s| s == var)
        && args.len() == params.len()
        && args.iter().zip(params).all(|(a, b)| {
            a.kind == b.kind && a.ty == b.ty && a.required == b.required && a.name == b.name
        }))
    .then_some(*parent)
}

pub(super) fn mentions(method: &Declaration, ty: &str) -> bool {
    method
        .signature
        .rsplit_once("forall")
        .is_some_and(|(_, vars)| {
            vars.split(',')
                .any(|v| ty.split(separator).any(|word| word == v.trim()))
        })
}

// Each application of a method gets its own set of type variables. A
// restriction and its result are resolved in the declaration's namespace,
// while the types assigned to those variables keep the caller's scope.
struct Bindings<'d>(BTreeMap<&'d str, Option<String>>);

impl<'d> Bindings<'d> {
    fn new(method: &'d Declaration) -> Option<Self> {
        let (_, vars) = method.signature.rsplit_once("forall")?;
        let names = vars.split(',').map(str::trim);
        Some(Self(names.map(|v| (v, None)).collect()))
    }

    fn mentions(&self, ty: &str) -> bool {
        ty.split(separator).any(|name| self.0.contains_key(name))
    }

    fn assign(slot: &mut Option<String>, actual: &str) -> Option<()> {
        if actual.len() > 4096 {
            return None;
        }
        let Some(old) = slot else {
            *slot = Some(actual.to_owned());
            return Some(());
        };
        if old == actual {
            return Some(());
        }
        // Unknown arms leave the known part of a repeated variable intact
        // regardless of which occurrence was seen first.
        let known =
            |ty: &str| unions::join(unions::members(ty).into_iter().filter(|&t| t != UNKNOWN));
        if old != UNKNOWN && actual != UNKNOWN && known(old) != known(actual) {
            return None;
        }
        *old = unions::join([old.as_str(), actual])?;
        Some(())
    }

    // Walk a constructor once for all variables, so repeated and fixed
    // slots constrain the very same argument (e.g. Pair(T, Pair(T, U))).
    fn bind(&mut self, analysis: &Analysis, pattern: &str, actual: &str, depth: u8) -> Option<()> {
        if depth >= 8 || actual.len() > 4096 {
            return None;
        }
        if pattern == UNKNOWN {
            return Some(());
        }
        if let Some(slot) = self.0.get_mut(pattern) {
            return Self::assign(slot, actual);
        }
        if actual == UNKNOWN {
            for name in pattern.split(separator) {
                if let Some(slot) = self.0.get_mut(name) {
                    Self::assign(slot, UNKNOWN)?;
                }
            }
            return Some(());
        }
        if !self.mentions(pattern) {
            return (actual == pattern).then_some(());
        }
        let alternatives = unions::members(pattern);
        if alternatives.len() > 1 {
            return self.bind_union(analysis, alternatives, actual, depth);
        }
        let members = unions::members(actual);
        if members.len() > 1 {
            let mut arms = BTreeMap::<_, unions::Results>::new();
            for member in members {
                let mut arm = Self(self.0.keys().map(|&var| (var, None)).collect());
                let success = arm.bind(analysis, pattern, member, depth + 1).is_some();
                for (var, value) in arm.0 {
                    if pattern.split(separator).any(|p| p == var) {
                        let ty = value.as_deref().filter(|_| success).unwrap_or(UNKNOWN);
                        arms.entry(var).or_default().add(ty, false)?;
                    }
                }
            }
            for (var, types) in arms {
                Self::assign(
                    self.0.get_mut(var)?,
                    types.name().as_deref().unwrap_or(UNKNOWN),
                )?;
            }
            return Some(());
        }
        if let Some(inner) = pattern.strip_suffix(".class") {
            return self.bind(analysis, inner, actual.strip_suffix(".class")?, depth + 1);
        }
        let restriction = applied_name(pattern.to_owned());
        let (owner, slots) = applied(&restriction)?;
        let concrete = analysis.as_ancestor(actual, owner)?;
        // A bare generic proves the outer constructor, leaving its
        // arguments open. It cannot disprove a matching restriction.
        if concrete == owner {
            return self.bind(analysis, pattern, UNKNOWN, depth + 1);
        }
        let (_, args) = applied(&concrete)?;
        if args.len() != slots.len() {
            return None;
        }
        if owner == "NamedTuple" {
            // The compiler checks the set of labels, independent of order.
            let mut fields = args
                .into_iter()
                .map(named_field)
                .collect::<Option<BTreeMap<_, _>>>()?;
            for slot in slots {
                let (label, ty) = named_field(slot)?;
                self.bind(analysis, ty, fields.remove(label)?, depth + 1)?;
            }
        } else {
            for (slot, arg) in slots.into_iter().zip(args) {
                self.bind(analysis, slot, arg, depth + 1)?;
            }
        }
        Some(())
    }

    // Crystal matches fixed restrictions first, then binds the remaining
    // members of a union to a single free variable. A previously bound
    // variable acts as a fixed restriction, e.g. in a block result V | W.
    fn bind_union(
        &mut self,
        analysis: &Analysis,
        alternatives: Vec<&str>,
        actual: &str,
        depth: u8,
    ) -> Option<()> {
        let mut fixed = Vec::new();
        let mut free = None;
        for part in alternatives {
            if let Some(Some(known)) = self.0.get(part) {
                fixed.extend(unions::members(known));
            } else if !self.mentions(part) {
                fixed.push(part);
            } else if free.replace(part).is_some() {
                return None;
            }
        }
        let mut arms = unions::members(actual);
        let direct = free.is_some_and(|name| self.0.contains_key(name));
        // A non-union argument can itself bind T, even if it also
        // satisfies another alternative. Only unions have a residual.
        if arms.len() > 1 || !direct {
            arms.retain(|ty| !fixed.iter().any(|f| analysis.resolved_rank(ty, f) > 0));
        }
        if arms.is_empty() {
            return (!direct).then_some(());
        }
        let Some(free) = free else {
            return arms.iter().all(|&t| t == UNKNOWN).then_some(());
        };
        let value = unions::join(arms);
        self.bind(
            analysis,
            free,
            value.as_deref().unwrap_or(UNKNOWN),
            depth + 1,
        )
    }

    // Leave parameters symbolic during pattern matching. Substitute once
    // after all the arguments and (if needed) the block result have bound.
    fn resolve(
        &self,
        analysis: &Analysis,
        recv: &Receiver,
        method: &Declaration,
        ty: &str,
        pattern: bool,
    ) -> Option<String> {
        if !self.mentions(ty) {
            return analysis.specialize(recv, method.owner(), ty);
        }
        let concrete = if method.owner().is_empty() {
            None
        } else {
            analysis.ancestor(&recv.name, recv.class, method.owner())
        };
        let name = analysis.substitute_in(concrete.as_deref(), method.owner(), ty, 0, &|var| {
            let slot = self.0.get(var)?;
            Some(
                if pattern {
                    var
                } else {
                    slot.as_deref().unwrap_or(UNKNOWN)
                }
                .to_owned(),
            )
        })?;
        (name.len() <= 4096).then_some(name)
    }

    fn constrain(
        &mut self,
        analysis: &Analysis,
        recv: &Receiver,
        method: &Declaration,
        ty: &str,
        actual: Option<Receiver>,
    ) -> Option<()> {
        let pattern = self.resolve(analysis, recv, method, ty, true)?;
        let value = match actual {
            Some(arg) if arg.class => format!("{}.class", arg.name),
            Some(arg) => arg.name,
            None => UNKNOWN.to_owned(),
        };
        self.bind(analysis, &pattern, &value, 0)
    }
}

impl Declaration {
    pub(crate) fn free_parameter(&self, slot: usize) -> bool {
        self.parameters[slot].ty.as_deref().is_some_and(|ty| {
            self.signature
                .rsplit_once("forall")
                .is_some_and(|(_, vars)| vars.split(',').any(|v| v.trim() == ty))
        })
    }
}

impl<'a> Analysis<'a> {
    // Reverse the usual substitution along an inheritance/include edge.
    // For Wrapper(U) < Reader(Array(U)), Reader(Array(Int32)) selects
    // Wrapper(Int32). Repeated variables must agree, as in a forall call.
    pub(super) fn implementing_type(&self, child: &str, parent: &str) -> Option<String> {
        let Some((base, _)) = applied(parent) else {
            return Some(child.to_owned());
        };
        let Some(params) = self.type_parameters(child) else {
            return (self.resolved_rank(child, parent) > 0).then(|| child.to_owned());
        };
        let pattern = self.as_ancestor(&traced_type!(format!("{child}({params})")), base)?;
        let mut vars = Bindings(params.split(',').map(|p| (p.trim(), None)).collect());
        vars.bind(self, &pattern, parent, 0)?;
        let args = params
            .split(',')
            .map(|p| vars.0[p.trim()].as_deref().unwrap_or(UNKNOWN))
            .collect::<Vec<_>>();
        Some(traced_type!(format!("{child}({})", args.join(", "))))
    }

    // Calling new on a bare generic gives the initializer its owner's
    // free variables. An explicit instantiation already has concrete ones.
    fn constructor_parameters(&self, recv: &Receiver, d: &Declaration) -> Option<&'a str> {
        if !recv.class
            || recv.name != d.owner()
            || !(d.name == "initialize" || d.class_method && d.name == "new")
            || d.signature.contains("forall")
        {
            return None;
        }
        self.type_parameters(d.owner())
            .filter(|params| !params.contains('*'))
    }

    fn input_variables<'d>(&self, recv: &Receiver, d: &'d Declaration) -> Option<Bindings<'d>>
    where
        'a: 'd,
    {
        Bindings::new(d).or_else(|| {
            let names = self.constructor_parameters(recv, d)?;
            Some(Bindings(
                names.split(',').map(|v| (v.trim(), None)).collect(),
            ))
        })
    }

    pub(super) fn constructed_type(
        &self,
        node: Node<'a>,
        target: &Receiver,
        ctor: &Declaration,
        dispatch: &Dispatch,
        depth: u8,
    ) -> Option<String> {
        let params = self.constructor_parameters(target, ctor)?;
        let vars = self.bind_inputs(node, target, ctor, dispatch, depth)?;
        if vars.0.values().all(Option::is_none) {
            return None;
        }
        let args = params
            .split(',')
            .map(|name| vars.0[name.trim()].as_deref().unwrap_or(UNKNOWN))
            .collect::<Vec<_>>();
        Some(traced_type!(format!(
            "{}({})",
            target.name,
            args.join(", ")
        )))
    }

    // Dispatch can require that different argument positions agree on
    // shared variables. Partial bindings cannot disprove a candidate.
    pub(crate) fn forall_match(
        &self,
        receiver: impl FnOnce() -> Receiver,
        decl: &Declaration,
        actual: &str,
        wanted: &str,
        whole: Option<&str>,
    ) -> Option<(u8, Vec<(usize, String)>)> {
        if !decl.signature.contains("forall") && decl.name != "initialize" && decl.name != "new" {
            return None;
        }
        let recv = receiver();
        let mut vars = self.input_variables(&recv, decl)?;
        if !vars.mentions(wanted) {
            return None;
        }
        let score = if let Some(slot) = vars.0.get_mut(wanted) {
            *slot = Some(actual.to_owned());
            2
        } else {
            let pattern = vars.resolve(self, &recv, decl, wanted, true)?;
            let alternatives = unions::members(&pattern);
            // A top-level free variable captures all residual types together,
            // even while dispatch ranks a single arm of the input union.
            let actual = whole
                .filter(|_| {
                    alternatives.len() > 1 && alternatives.iter().any(|t| vars.0.contains_key(t))
                })
                .unwrap_or(actual);
            if vars.bind(self, &pattern, actual, 0).is_none() {
                return Some((0, vec![]));
            }
            4
        };
        // The ordered map gives each variable a stable slot within this
        // declaration, including variables unbound by this argument.
        let known = vars
            .0
            .into_values()
            .enumerate()
            .filter_map(|(var, ty)| {
                let ty = ty?;
                (!ty.split(separator).any(|s| s == UNKNOWN)).then_some((var, ty))
            })
            .collect();
        Some((score, known))
    }

    fn bind_inputs<'d>(
        &self,
        node: Node<'a>,
        recv: &Receiver,
        method: &'d Declaration,
        dispatch: &Dispatch,
        depth: u8,
    ) -> Option<Bindings<'d>>
    where
        'a: 'd,
    {
        if depth >= 24 {
            return None;
        }
        let mut vars = self.input_variables(recv, method)?;
        let call = Call::from_expr(self.doc, node)?;
        let mapping = call.mapping(method, true)?;
        for (arg, i) in call.args.iter().zip(mapping) {
            let Some(ty) = method.parameters[i]
                .ty
                .as_deref()
                .filter(|ty| vars.mentions(ty))
            else {
                continue;
            };
            let value = if let Some(ty) = dispatch.argument(method, i) {
                Some(Receiver::from_member(&ty))
            } else {
                let expr = if arg.node.kind() == "named_expr" {
                    arg.node.named_child(1)?
                } else {
                    arg.node
                };
                self.receiver(expr, depth + 1)
            };
            vars.constrain(self, recv, method, ty, value)?;
        }
        Some(vars)
    }

    pub(super) fn bound_return(
        &self,
        target: &Receiver,
        method: &Declaration,
        result: &str,
        dispatch: &Dispatch,
    ) -> Option<Receiver> {
        let mut vars = Bindings::new(method)?;
        for (slot, param) in method.parameters.iter().enumerate() {
            if let Some(ty) = param.ty.as_deref().filter(|ty| vars.mentions(ty))
                && let Some(actual) = dispatch.argument(method, slot)
            {
                vars.constrain(
                    self,
                    target,
                    method,
                    ty,
                    Some(Receiver::from_member(&actual)),
                )?;
            }
        }
        let result = vars.resolve(self, target, method, result, false)?;
        (result != UNKNOWN).then(|| Receiver::from_member(&result))
    }

    pub(super) fn yielded_type(
        &self,
        node: Node<'a>,
        recv: &Receiver,
        method: &Declaration,
        input: &str,
        depth: u8,
    ) -> Option<String> {
        if input.is_empty() || input == UNKNOWN {
            return None;
        }
        if !mentions(method, input) {
            return self.specialize(recv, method.owner(), input);
        }
        let vars = self.bind_inputs(node, recv, method, &Dispatch::default(), depth)?;
        let ty = vars.resolve(self, recv, method, input, false)?;
        (ty != UNKNOWN).then_some(ty)
    }

    pub(super) fn forall_result(
        &self,
        node: Node<'a>,
        target: &Receiver,
        method: &Declaration,
        dispatch: &Dispatch,
        depth: u8,
    ) -> Option<Receiver> {
        if depth >= 24 {
            return None;
        }
        let Some(Summary::Named(result)) = &method.ty else {
            return self.call_summary_result(target, method, (node, dispatch), depth);
        };
        let mut vars = self.bind_inputs(node, target, method, dispatch, depth)?;
        if let Some(ty) = method
            .parameters
            .iter()
            .find(|p| p.kind == ParameterKind::Block)
            .and_then(|p| p.ty.as_deref())
            && let Some((inputs, output)) = super::blocks::signature(ty)
            && vars.mentions(output)
        {
            let actual = if let Some(block) = node.child_by_field_name("block") {
                self.block_result(block)
            } else {
                let args = node.child_by_field_name("arguments")?;
                let block = args
                    .named_children(&mut args.walk())
                    .find(|n| n.kind() == "block_argument")?;
                let input = *inputs.first()?;
                let source = vars.resolve(self, target, method, input, false)?;
                self.project_member(Receiver::from_member(&source), block.named_child(0)?, depth)
            };
            vars.constrain(self, target, method, output, actual)?;
        }
        let name = vars.resolve(self, target, method, result, false)?;
        (name != UNKNOWN).then(|| Receiver::from_member(&name))
    }

    // &.field is a call on the first value yielded to the block. Each link
    // can take arguments and a block of its own, as in &.first?.try(&.doc).
    pub(super) fn project_member(
        &self,
        source: Receiver,
        call: Node<'a>,
        depth: u8,
    ) -> Option<Receiver> {
        if depth >= 24 || call.kind() != "implicit_object_call" {
            return None;
        }
        let recv = if let Some(inner) = call.child_by_field_name("receiver") {
            self.project_member(source, inner, depth + 1)?
        } else {
            source
        };
        let call = call
            .named_child(0)
            .filter(|n| n.kind() == "index_call")
            .unwrap_or(call);
        let name = self.read_name(call, call.child_by_field_name("method")?);
        recv.distribute(|arm| self.call_on(call, arm, name, true, depth))
    }
}
