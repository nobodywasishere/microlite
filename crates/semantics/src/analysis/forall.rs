use super::generics::{any_part, applied, expanded_arms, match_slots};
use super::{Ctx, Declaration, Receiver, Summary, TypeRef, unions};
use crate::types::generics::application;
use crate::types::parse::{Kind, Syntax};
use crate::types::unions::UNKNOWN;
use crate::{
    index::ParameterKind,
    parameters::{Call, Dispatch},
};
use microlite_types::Limits;
use microlite_types::traced_type;
use std::collections::BTreeMap;
use tree_sitter::Node;

// Visit complete type names. A tuple label, a typeof operand or the last
// segment of Other::T cannot bind the method variable T.
fn has_name(syntax: &Syntax<'_>, test: &dyn Fn(&str) -> bool) -> bool {
    any_part(syntax, &|kind| match kind {
        Kind::Path { name, .. } => test(name),
        Kind::SelfTy => test("self"),
        Kind::Unknown | Kind::Partial(_) => test(UNKNOWN),
        _ => false,
    })
}

pub(super) fn any_name(ty: &str, test: impl Fn(&str) -> bool) -> bool {
    Syntax::parse(ty).is_some_and(|syntax| has_name(&syntax, &test))
}

pub(super) fn variables(method: &Declaration) -> Option<Vec<&str>> {
    method.forall_variables()
}

// Some optimized implementations (e.g. Array#map_with_index) leave the
// yielded result unrestricted. Use the inherited signature only when the
// entire call shape agrees and the parent names that result in its return.
pub(super) fn contract<'a>(
    ctx: &'a Ctx<'_>,
    target: &Receiver,
    implementation: &Declaration,
) -> Option<&'a Declaration> {
    let (block, args) = implementation.parameters.split_last()?;
    if block.kind != ParameterKind::Block {
        return None;
    }
    let (input, output) = super::blocks::signature(block.ty.as_deref()?)?;
    if output != UNKNOWN {
        return None;
    }
    // A hidden ancestor can still supply a return contract. It should
    // not be another jump target for a fully overridden signature.
    let mut parents = ctx.methods(target).filter_map(|(_, parent)| {
        (parent.name == implementation.name
            && parent.owner() != implementation.owner()
            && parent.accepts_block()
            && !parent.private
            && parent.macro_scope.is_none()
            && parent.has_forall()
            && parent.parameters.len() == implementation.parameters.len())
        .then_some(parent)
    });
    let parent = parents.next()?;
    if parents.next().is_some() {
        return None;
    }
    let (expected, params) = parent.parameters.split_last()?;
    let (other, var) = super::blocks::signature(expected.ty.as_deref()?)?;
    let vars = variables(parent)?;
    let Summary::Named(result) = parent.summary().0? else {
        return None;
    };
    // A constructor with a block identifies the container, but the
    // matching inherited contract can also bind its element type.
    let compatible = match implementation.summary().0 {
        None => true,
        Some(Summary::ClassCall { owner, name, call }) => {
            call.block
                && name == "new"
                && applied(result).is_some_and(|(base, _)| base == owner.as_str())
        }
        _ => false,
    };
    (compatible
        && expected.kind == ParameterKind::Block
        && input == other
        && vars.contains(&var)
        && any_name(result, |s| s == var)
        && args.len() == params.len()
        && args.iter().zip(params).all(|(a, b)| {
            a.kind == b.kind && a.ty == b.ty && a.required == b.required && a.name == b.name
        }))
    .then_some(parent)
}

pub(super) fn mentions(method: &Declaration, ty: &str) -> bool {
    variables(method).is_some_and(|vars| any_name(ty, |name| vars.contains(&name)))
}

// Each application of a method gets its own set of type variables. A
// restriction and its result are resolved in the declaration's namespace,
// while the types assigned to those variables keep the caller's scope.
pub(super) struct Bindings<'d>(BTreeMap<&'d str, Option<TypeRef>>);

impl<'d> Bindings<'d> {
    pub(super) fn arguments_at_call(&self) -> impl Iterator<Item = (&'d str, Option<String>)> + '_ {
        self.0.iter().map(|(&name, value)| {
            (
                name,
                value
                    .as_ref()
                    .filter(|ty| !ty.has_unknown_arm())
                    .map(ToString::to_string),
            )
        })
    }

    fn new(method: &'d Declaration) -> Option<Self> {
        Some(Self::empty(&variables(method)?))
    }

    fn empty(names: &[&'d str]) -> Self {
        Self(names.iter().map(|&name| (name, None)).collect())
    }

    fn arguments(&self, params: &[&str]) -> Option<String> {
        let args = params
            .iter()
            .map(|&name| Some(self.0.get(name)?.as_deref().unwrap_or(UNKNOWN)))
            .collect::<Option<Vec<_>>>()?;
        Some(args.join(", "))
    }

    fn mentions(&self, ty: &str) -> bool {
        any_name(ty, |name| self.0.contains_key(name))
    }

    fn assign(analysis: &Ctx, slot: &mut Option<TypeRef>, actual: &str) -> Option<()> {
        if !Limits::fits_type(actual) {
            return None;
        }
        let Some(old) = slot else {
            *slot = Some(analysis.paths.typed(actual));
            return Some(());
        };
        if old.as_str() == actual {
            return Some(());
        }
        // Unknown arms leave the known part of a repeated variable intact
        // regardless of which occurrence was seen first.
        let actual = analysis.paths.typed(actual);
        if !old.is_unknown() && !actual.is_unknown() && !old.same_known_arms(&actual)? {
            return None;
        }
        if !old.has_unknown_arm() && !actual.has_unknown_arm() {
            return Some(());
        }
        *old = analysis
            .paths
            .typed(&unions::join([old.as_str(), actual.as_str()])?);
        Some(())
    }

    // Walk a constructor once for all variables, so repeated and fixed
    // slots constrain the very same argument (e.g. Pair(T, Pair(T, U))).
    fn bind(&mut self, analysis: &Ctx, pattern: &str, actual: &str, depth: u8) -> Option<()> {
        self.bind_syntax(analysis, &Syntax::parse(pattern)?, actual, depth)
    }

    fn bind_syntax(
        &mut self,
        analysis: &Ctx,
        pattern: &Syntax<'_>,
        actual: &str,
        depth: u8,
    ) -> Option<()> {
        if Limits::generic(depth) || !Limits::fits_type(actual) {
            return None;
        }
        if matches!(pattern.kind, Kind::Unknown) {
            return Some(());
        }
        if let Some(slot) = self.0.get_mut(pattern.text()) {
            return Self::assign(analysis, slot, actual);
        }
        if actual == UNKNOWN {
            for (&name, slot) in &mut self.0 {
                if has_name(pattern, &|part| part == name) {
                    Self::assign(analysis, slot, UNKNOWN)?;
                }
            }
            return Some(());
        }
        if !has_name(pattern, &|name| self.0.contains_key(name)) {
            return (actual == pattern.text()).then_some(());
        }
        if let Some(alternatives) = expanded_arms(pattern)
            && alternatives.len() > 1
        {
            return self.bind_union(analysis, alternatives, actual, depth);
        }
        let members = unions::members(actual);
        if members.len() > 1 {
            let mut arms = BTreeMap::<_, unions::Results>::new();
            for member in members {
                let mut arm = Self(self.0.keys().map(|&var| (var, None)).collect());
                let success = arm
                    .bind_syntax(analysis, pattern, member, depth + 1)
                    .is_some();
                for (var, value) in arm.0 {
                    if has_name(pattern, &|p| p == var) {
                        let ty = value.as_deref().filter(|_| success).unwrap_or(UNKNOWN);
                        arms.entry(var)
                            .or_insert_with(|| unions::Results::new(&analysis.paths))
                            .add(ty, false)?;
                    }
                }
            }
            for (var, types) in arms {
                Self::assign(
                    analysis,
                    self.0.get_mut(var)?,
                    types.name().as_deref().unwrap_or(UNKNOWN),
                )?;
            }
            return Some(());
        }
        let (owner, fields) = match &pattern.kind {
            Kind::Metaclass(inner) => {
                let Kind::Metaclass(instance) = Syntax::parse(actual)?.kind else {
                    return None;
                };
                return self.bind_syntax(analysis, inner, instance.text(), depth + 1);
            }
            _ => application(pattern)?,
        };
        let concrete = analysis.as_ancestor(actual, owner)?;
        // A bare generic proves the outer constructor, leaving its
        // arguments open. It cannot disprove a matching restriction.
        if concrete == owner {
            return self.bind_syntax(analysis, pattern, UNKNOWN, depth + 1);
        }
        let syntax = Syntax::parse(&concrete)?;
        let (_, args) = application(&syntax)?;
        match_slots(owner, args, fields, |arg, slot| {
            self.bind_syntax(analysis, slot, arg.text(), depth + 1)
        })
    }

    // Crystal matches fixed restrictions first, then binds the remaining
    // members of a union to a single free variable. A previously bound
    // variable acts as a fixed restriction, e.g. in a block result V | W.
    fn bind_union(
        &mut self,
        analysis: &Ctx,
        alternatives: Vec<&Syntax<'_>>,
        actual: &str,
        depth: u8,
    ) -> Option<()> {
        let mut fixed = Vec::new();
        let mut free = None;
        for part in alternatives {
            if let Some(Some(known)) = self.0.get(part.text()) {
                fixed.extend(unions::members(known));
            } else if !has_name(part, &|name| self.0.contains_key(name)) {
                fixed.push(part.text());
            } else if free.replace(part).is_some() {
                return None;
            }
        }
        let mut arms = unions::members(actual);
        let direct = free.is_some_and(|part| self.0.contains_key(part.text()));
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
        self.bind_syntax(
            analysis,
            free,
            value.as_deref().unwrap_or(UNKNOWN),
            depth + 1,
        )
    }

    // Leave parameters symbolic during pattern matching. Substitute once
    // after all the arguments and (if needed) the block result have bound.
    pub(super) fn resolve(
        &self,
        analysis: &Ctx,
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
        Limits::fits_type(&name).then_some(name)
    }

    fn constrain(
        &mut self,
        analysis: &Ctx,
        recv: &Receiver,
        method: &Declaration,
        ty: &str,
        actual: Option<Receiver>,
    ) -> Option<()> {
        let pattern = self.resolve(analysis, recv, method, ty, true)?;
        let value = match actual {
            Some(arg) if arg.class => format!("{}.class", arg.name),
            Some(arg) => arg.name.to_string(),
            None => UNKNOWN.to_owned(),
        };
        self.bind(analysis, &pattern, &value, 0)
    }
}

pub(crate) fn free_parameter(method: &Declaration, slot: usize) -> bool {
    method.parameters[slot]
        .ty
        .as_ref()
        .is_some_and(|ty| ty.is_parameter())
}

impl<'a> Ctx<'a> {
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
        let pattern = self.as_ancestor(
            &traced_type!(format!("{child}({})", params.join(", "))),
            base,
        )?;
        let mut vars = Bindings::empty(&params);
        vars.bind(self, &pattern, parent, 0)?;
        Some(traced_type!(format!(
            "{child}({})",
            vars.arguments(&params)?
        )))
    }

    // Calling new on a bare generic gives the initializer its owner's
    // free variables. An explicit instantiation already has concrete ones.
    // A class method called on an uninstantiated generic type, such as
    // `Array.new(3) { |i| i.to_s }` or `Crate.from("x")`, binds the type's
    // parameters from its arguments and block, as Crystal does.
    fn constructor_parameters(&self, recv: &Receiver, d: &Declaration) -> Option<Vec<&'a str>> {
        if !recv.class
            || recv.name != d.owner()
            || !(d.name == "initialize" || d.class_method)
            || d.has_forall()
        {
            return None;
        }
        let params = self.type_parameters(d.owner())?;
        params
            .iter()
            .all(|p| {
                matches!(
                    Syntax::parse(p).map(|s| s.kind),
                    Some(Kind::Path { args: None, .. })
                )
            })
            .then_some(params)
    }

    fn input_variables<'d>(&self, recv: &Receiver, d: &'d Declaration) -> Option<Bindings<'d>>
    where
        'a: 'd,
    {
        Bindings::new(d).or_else(|| {
            let names = self.constructor_parameters(recv, d)?;
            Some(Bindings::empty(&names))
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
        Some(traced_type!(format!(
            "{}({})",
            target.name,
            vars.arguments(&params)?
        )))
    }

    // A closed method's constructor call has no syntax node at the
    // caller. Bind the owner's variables from its mapped indexed inputs.
    pub(super) fn constructed_from_dispatch(
        &self,
        target: &Receiver,
        ctor: &Declaration,
        dispatch: &Dispatch,
    ) -> Option<String> {
        let params = self.constructor_parameters(target, ctor)?;
        let mut vars = Bindings::empty(&params);
        for (slot, param) in ctor.parameters.iter().enumerate() {
            if let Some(ty) = param.ty.as_deref().filter(|ty| vars.mentions(ty))
                && let Some(actual) = dispatch.argument(&self.paths, ctor, slot)
            {
                vars.constrain(self, target, ctor, ty, Some(actual))?;
            }
        }
        if vars.0.values().all(Option::is_none) {
            return None;
        }
        let name = traced_type!(format!("{}({})", target.name, vars.arguments(&params)?));
        Limits::fits_type(&name).then_some(name)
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
        if !decl.has_forall() && decl.name != "initialize" && !decl.class_method {
            return None;
        }
        let recv = receiver();
        let mut vars = self.input_variables(&recv, decl)?;
        if !vars.mentions(wanted) {
            return None;
        }
        let score = if let Some(slot) = vars.0.get_mut(wanted) {
            *slot = Some(self.paths.typed(actual));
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
                (!any_name(&ty, |s| s == UNKNOWN)).then(|| (var, ty.to_string()))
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
        if Limits::expression(depth) {
            return None;
        }
        let mut vars = self.input_variables(recv, method)?;
        let call = Call::expanded(self.doc, node)?;
        let mapping = call.mapping(method, true)?;
        for (arg, i) in call.args.iter().zip(mapping) {
            let Some(ty) = method.parameters[i]
                .ty
                .as_deref()
                .filter(|ty| vars.mentions(ty))
            else {
                continue;
            };
            let value = if let Some(ty) = dispatch.argument(&self.paths, method, i) {
                Some(ty)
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
        // A block's declared result binds variables too, as the T in
        // `def self.new(size : Int, & : Int32 -> T)`.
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
                let source = vars.resolve(self, recv, method, input, false)?;
                self.project_member(self.paths.member(&source), block.named_child(0)?, depth)
            };
            vars.constrain(self, recv, method, output, actual)?;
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
                && let Some(actual) = dispatch.argument(&self.paths, method, slot)
            {
                vars.constrain(self, target, method, ty, Some(actual))?;
            }
        }
        let result = vars.resolve(self, target, method, result, false)?;
        (result != UNKNOWN).then(|| self.paths.member(&result))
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
        if Limits::expression(depth) {
            return None;
        }
        // A block may bind variables used inside a nested call, such as
        // the K and V in a typed hash passed as an accumulator.
        let Some(
            summary @ (Summary::Named(_)
            | Summary::Send { .. }
            | Summary::Projection { .. }
            | Summary::InlineMacro(_)
            | Summary::ClassCall { .. }),
        ) = self.indexed_summary(method)
        else {
            return self.call_summary_result(target, method, (node, dispatch), depth);
        };
        let vars = self.bind_inputs(node, target, method, dispatch, depth)?;
        self.summary_result(
            target,
            method,
            summary,
            Some(super::returns::Inputs {
                node: Some(node),
                dispatch,
                vars: Some(&vars),
                block_result: None,
            }),
            &mut Limits::summary_budget(depth)?,
        )
    }

    // &.field is a call on the first value yielded to the block. Each link
    // can take arguments and a block of its own, as in &.first?.try(&.doc).
    pub(super) fn project_member(
        &self,
        source: Receiver,
        call: Node<'a>,
        depth: u8,
    ) -> Option<Receiver> {
        if Limits::expression(depth) || call.kind() != "implicit_object_call" {
            return None;
        }
        if let Some(ty) = self.cast_result(call) {
            return Some(ty);
        }
        let recv = if let Some(inner) = call.child_by_field_name("receiver") {
            self.project_member(source, inner, depth + 1)?
        } else {
            source
        };
        if let Some(field) = self.field_read(call) {
            let name = self.read_field(field);
            return recv.distribute(&self.paths, |arm| self.field_type(arm, name));
        }
        let call = call
            .named_child(0)
            .filter(|n| n.kind() == "index_call")
            .unwrap_or(call);
        let name = self.read_name(call, call.child_by_field_name("method")?);
        recv.distribute(&self.paths, |arm| {
            self.call_on(call, arm, name, true, depth)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{document::Document, target::DEFAULT_TARGET};

    #[test]
    fn declaration_variables_keep_their_order_after_nested_commas() {
        let text = "def project(value : Hash(K, V)) : {V, K} forall K, V; end";
        let doc = Document::new(&mut crate::parser(), text.into(), 0);
        let index = crate::index::Index::collect(&doc);
        let method = &index.declarations[0];
        assert_eq!(variables(method).unwrap(), ["K", "V"]);
        assert!(mentions(method, "Array(V)"));
        assert!(!mentions(method, "Other::K"));
    }

    #[test]
    fn mentions_follow_type_positions_only() {
        let bindings = Bindings::empty(&["T"]);
        assert!(bindings.mentions("Array({value: T.class | Nil})"));
        assert!(bindings.mentions("(Int32, U) -> T?"));
        assert!(bindings.mentions("StaticArray(UInt8, T)"));
        assert!(!bindings.mentions("{T: UInt8, other: Foo::T}"));
        assert!(!bindings.mentions("typeof(T.new)"));
        assert!(bindings.mentions("Array((A -> (B -> C | T)))"));
        assert!(!bindings.mentions("Array((A -> (B -> C | typeof(f(T, T.new)))))"));
        assert!(!bindings.mentions(r#"(typeof(f("T | U")), V) -> Foo::T"#));
        assert!(!bindings.mentions("Tuple(T,"));
    }

    #[test]
    fn named_fields_match_by_label_and_bind_nested_types() {
        let doc = Document::new(&mut crate::parser(), String::new(), 0);
        let analysis = Ctx::new("main", &doc, vec![], &DEFAULT_TARGET);
        let params = ["T", "U"];
        let mut vars = Bindings::empty(&params);
        vars.bind(
            &analysis,
            "{item: Array(T?), klass: U.class}",
            "{klass: String.class, item: Array(Int32?)}",
            0,
        )
        .unwrap();
        assert_eq!(vars.arguments(&params).as_deref(), Some("Int32, String"));
        assert_eq!(vars.bind(&analysis, "{item: T}", "{other: Int32}", 0), None);
    }
}
