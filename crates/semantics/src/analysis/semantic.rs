//! A lookup failure is not a contradiction. Check complete calls against
//! all available declarations before navigation applies its fallbacks.
use super::{
    Ctx, Declaration, Node, Outcome, Receiver, ancestors, declared_checks, forall,
    literal_spelling, numbers, unions,
};
use crate::{
    analysis::Problem,
    index::flow::Flow,
    parameters::coverage::{self, Candidate, Verdict},
    parameters::{Call, SlotError},
};
use microlite_index::DeclarationKind;
use microlite_types::Limits;

impl<'a> Ctx<'a> {
    pub fn semantic_problems(
        &self,
        issues: &mut Vec<Problem>,
        limit: usize,
        edit: Option<usize>,
    ) -> Outcome<()> {
        let dependencies = &self.queries.dependencies;
        let prior = dependencies.status();
        if !prior.is_complete() {
            return prior;
        }
        let root = self.doc.tree.root_node();
        let focus = edit.and_then(|at| {
            let leaf = root.named_descendant_for_byte_range(at, at)?;
            if ancestors(leaf).any(|n| n.is_error() || n.kind().starts_with("macro_")) {
                return None;
            }
            ancestors(leaf).find(|n| {
                matches!(
                    n.kind(),
                    "call" | "method_def" | "const_assign" | "type_declaration"
                )
            })
        });
        // The changed expression gets first use of the request budget, even
        // after hundreds of other calls. Skip it on the full-buffer pass.
        let syntax = issues.len();
        let mut remaining = Limits::DIAGNOSTIC_CALLS;
        'tree: for (start, skip) in focus.map(|n| (n, None)).into_iter().chain([(root, focus)]) {
            let mut cursor = start.walk();
            while issues.len() < limit {
                if (self.cancelled)() {
                    return Outcome::partial((), super::Reason::Cancelled);
                }
                let n = cursor.node();
                let ignore = Some(n) == skip || n.is_error() || n.kind().starts_with("macro_");
                if !ignore && !n.has_error() {
                    let checked = match n.kind() {
                        "method_def" | "type_declaration" | "const_assign" => {
                            dependencies.capture(|| self.check_declared(n))
                        }
                        "constant" if self.program.method_evidence.is_some() => dependencies
                            .capture(|| {
                                self.unresolved_annotation(n).then(|| {
                                    Problem::new(
                                        n.byte_range(),
                                        "unresolved-type",
                                        format!(
                                            "Cannot resolve type '{}' in any entrypoint",
                                            self.doc.source(n)
                                        ),
                                    )
                                })
                            }),
                        "call" if !issues[..syntax].iter().any(|p| p.within(n)) => dependencies
                            .capture(|| {
                                if remaining == 0 {
                                    Limits::hit("DIAGNOSTIC_CALLS");
                                    return None;
                                }
                                match self.check_call(n, &mut remaining) {
                                    Verdict::Contradiction(p) if !self.skipped_expression(n) => {
                                        Some(p)
                                    }
                                    _ => None,
                                }
                            }),
                        _ => Outcome::complete(None),
                    };
                    // Keep earlier proven diagnostics. An incomplete check
                    // cannot justify a new one or seed a cached report.
                    if !checked.is_complete() {
                        let _ = dependencies.read(checked);
                    } else if let Some(issue) = checked.value {
                        issues.push(issue);
                    }
                }
                if !ignore && cursor.goto_first_child() {
                    continue;
                }
                while !cursor.goto_next_sibling() {
                    if !cursor.goto_parent() {
                        continue 'tree;
                    }
                }
            }
        }
        dependencies.status()
    }

    // Recheck only the candidate span in another program. A partial lookup
    // cannot establish that a name is missing.
    pub fn missing_annotation(&self, span: crate::document::Span) -> bool {
        let Some(start) = self.doc.byte_offset(span.start) else {
            return false;
        };
        let Some(end) = self.doc.byte_offset(span.end) else {
            return false;
        };
        let Some(n) = self
            .doc
            .tree
            .root_node()
            .named_descendant_for_byte_range(start, end)
        else {
            return false;
        };
        let checked = self
            .queries
            .dependencies
            .capture(|| n.kind() == "constant" && self.unresolved_annotation(n));
        checked.is_complete() && checked.value
    }

    fn unresolved_annotation(&self, n: Node<'a>) -> bool {
        let Some(evidence) = &self.program.method_evidence else {
            return false;
        };
        let Some(parent) = n.parent() else {
            return false;
        };
        if !matches!(
            parent.kind(),
            "param"
                | "splat_param"
                | "double_splat_param"
                | "block_param"
                | "method_def"
                | "abstract_method_def"
                | "type_declaration"
        ) || parent.has_error()
            || !parent
                .children_by_field_name("type", &mut parent.walk())
                .any(|child| child == n)
        {
            return false;
        }
        let name = self.doc.source(n).trim_start_matches("::");
        if crate::macros::builtin(name).is_some()
            || crate::target::predefined(name)
            || self.type_variable(n)
        {
            return false;
        }
        let owner = self.owner(n);
        let path = self.resolve_leaf(&owner, self.doc.source(n));
        !self.has_constant(&path)
            && evidence.complete_for(&path)
            && evidence.complete_for(&owner)
            && !self.skipped_expression(n)
    }

    fn check_call(&self, expr: Node<'a>, remaining: &mut usize) -> Verdict<Problem> {
        // Restrictions on parameters admit subclasses with more overloads.
        // A structural receiver is even less constrained.
        let receiver = expr.child_by_field_name("receiver");
        if receiver.is_some_and(|r| self.type_variable(r)) {
            return Verdict::Unknown;
        }
        let check_arguments = match receiver {
            Some(r) => r.kind() == "constant" || literal_spelling(self.doc, r).is_some(),
            None => crate::index::lexical_owner(self.doc, expr).is_empty(),
        };
        if !check_arguments && (self.program.method_evidence.is_none() || receiver.is_none()) {
            return Verdict::Unknown;
        }
        let Some(mut call) = Call::from_expr(self.doc, expr) else {
            return Verdict::Unknown;
        };
        if self.doc.macro_context(expr)
            || call.method.kind() != "identifier"
            || matches!(
                self.doc.source(call.method),
                // Crystal's pseudo-calls are aliased to ordinary calls in the grammar.
                "as" | "as?"
                    | "nil?"
                    | "is_a?"
                    | "responds_to?"
                    | "new"
                    | "initialize"
                    | "super"
                    | "previous_def"
            )
            || call.expand_splats(self.doc).is_none()
            || call
                .args
                .iter()
                .any(|a| a.name.is_some_and(|s| s.contains(['\\', '#', '%'])))
            || self
                .doc
                .incomplete_dots()
                .any(|dot| expr.byte_range().contains(&dot))
        {
            return Verdict::Unknown;
        }
        if call.args.len() > Limits::DIAGNOSTIC_ARGUMENTS {
            Limits::hit("DIAGNOSTIC_ARGUMENTS");
            return Verdict::Unknown;
        }
        *remaining -= 1;
        if !check_arguments {
            return self.check_name(receiver.unwrap(), call.method);
        }
        let Some((target, name, external)) = self.dispatch(expr, 0) else {
            return Verdict::Unknown;
        };
        if self.has_missing_hooks() && self.missing_hook(&target).is_some() {
            return Verdict::Unknown;
        }
        let candidates = self.call_targets(expr, &target, &name, external);
        if candidates.is_empty() {
            return receiver.map_or(Verdict::Unknown, |r| self.check_name(r, call.method));
        }
        // A possible reopening may add a compatible overload, even when
        // ordinary lookup already found a method with the right name.
        if self
            .program
            .method_evidence
            .as_ref()
            .is_some_and(|evidence| {
                self.implicit_scopes(&target)
                    .iter()
                    .any(|(scope, _)| !evidence.complete_for(&scope.name))
            })
        {
            return Verdict::Unknown;
        }
        if candidates.len() > Limits::DIAGNOSTIC_OVERLOADS {
            Limits::hit("DIAGNOSTIC_OVERLOADS");
            return Verdict::Unknown;
        }
        if candidates.iter().any(|(_, d)| {
            d.kind != DeclarationKind::Method
                || d.generated
                || d.is_abstract()
                || d.macro_scope.is_some()
        }) {
            return Verdict::Unknown;
        }

        let mut mapped = vec![];
        let mut errors = vec![];
        for (_, d) in candidates {
            match call.match_arguments(d, true) {
                Ok(slots) => mapped.push((d, slots)),
                Err(error) => errors.push((d, error)),
            }
        }
        if mapped.is_empty() {
            return Verdict::Contradiction(shape_problem(&call, &name, &errors));
        }
        mapped.retain(|(d, _)| call.block_matches(d));
        if mapped.is_empty() {
            let reason = if call.block.is_some() {
                "does not accept a block"
            } else {
                "requires a block"
            };
            return Verdict::Contradiction(Problem::new(
                call.method.byte_range(),
                "block-mismatch",
                format!("{name} {reason}"),
            ));
        }
        // A block's declared input count alone is not an arity bound.
        // Only a single explicit result contract can establish this error.
        if let (Some(block), [(d, _)]) = (call.block, mapped.as_slice())
            && let Some(p) = d
                .parameters
                .iter()
                .find(|p| p.kind == crate::index::ParameterKind::Block)
            && let Some((_, expected)) = p.ty.as_deref().and_then(super::blocks::signature)
            && !forall::mentions(d, expected)
            && let Some(issue) = self.block_mismatch(d.owner(), expected, block)
        {
            return Verdict::Contradiction(issue);
        }
        self.check_arguments(&call, &name, &mapped)
    }

    // Name existence precedes access, overload and block filtering. Each
    // live receiver arm needs a provider, even in an uncalled method body.
    fn check_name(&self, receiver: Node<'a>, method: Node<'a>) -> Verdict<Problem> {
        if self.program.method_evidence.is_none()
            || !self.queries.dependencies.status().is_complete()
        {
            return Verdict::Unknown;
        }
        let name = self.doc.source(method);
        let Some(arms) = self.required_receivers(receiver) else {
            return Verdict::Unknown;
        };
        let mut uncertain = false;
        for arm in arms {
            if self.methods(&arm).any(|(_, d)| d.name == name)
                || arm.class
                    && method
                        .parent()
                        .is_some_and(|call| self.may_call_macro(call))
            {
                continue;
            }
            if !self.closed_lookup(&arm)
                // Crystal installs allocate directly on the metaclass.
                || arm.class && name == "allocate"
            {
                uncertain = true;
                continue;
            }
            let owner = if arm.class {
                format!("{}.class", arm.name)
            } else {
                arm.name.to_string()
            };
            return Verdict::Contradiction(Problem::new(
                method.byte_range(),
                "undefined-method",
                format!("Undefined method '{name}' for {owner}"),
            ));
        }
        if uncertain {
            Verdict::Unknown
        } else {
            Verdict::Satisfied
        }
    }

    fn closed_lookup(&self, target: &Receiver) -> bool {
        let Some(evidence) = &self.program.method_evidence else {
            return false;
        };
        let scopes = self.implicit_scopes(target);
        scopes.len() < Limits::OWNER_SCOPES
            && (!target.class || scopes.iter().any(|(s, _)| !s.class && s.name == "Class"))
            && scopes.into_iter().all(|(scope, _)| {
                evidence.complete_for(&scope.name)
                    && self
                        .constant_targets(&scope.name)
                        .iter()
                        .any(|(_, d)| d.is_type())
                    && !(self.has_missing_hooks()
                        && self
                            .owner_methods(scope.name, scope.class, true)
                            .any(|(_, d)| d.name == "method_missing" && d.macro_scope.is_some()))
            })
    }

    // A type variable can shadow an indexed type of the same name.
    pub fn type_variable(&self, path: Node) -> bool {
        if path.kind() != "constant" {
            return false;
        }
        let name = self.doc.source(path).split("::").next().unwrap();
        if name.is_empty() {
            return false;
        }
        if ancestors(path)
            .filter_map(|n| n.child_by_field_name("forall"))
            .any(|vars| {
                vars.named_children(&mut vars.walk())
                    .any(|n| self.doc.source(n) == name)
            })
        {
            return true;
        }
        let owner = crate::index::lexical_owner(self.doc, path);
        self.method_scopes(&self.paths.instance(&owner))
            .iter()
            .any(|scope| self.type_parameter(&scope.name, name).is_some())
    }

    fn required_receivers(&self, receiver: Node<'a>) -> Option<Vec<Receiver>> {
        let source = self.single_write(receiver)?;
        // An unmodified parameter has an exact provider only when its
        // restriction cannot admit a subtype. Splat bindings always have
        // the tuple's methods, regardless of the unknown elements.
        if super::hints::parameter(source.kind()) {
            let target = match source.kind() {
                "splat_param" => self.paths.member("Tuple"),
                "double_splat_param" => self.paths.member("NamedTuple"),
                "param" => {
                    let ty = source
                        .children_by_field_name("type", &mut source.walk())
                        .find(Node::is_named)?;
                    if ty.kind() != "constant"
                        || self.type_variable(ty)
                        || super::declared_spelling(self.doc, source)? != self.doc.source(ty)
                    {
                        return None;
                    }
                    let target = self
                        .paths
                        .member(&self.resolve_type(source, self.doc.source(ty)));
                    let declarations = self.constant_targets(&target.name);
                    if declarations.is_empty()
                        || !declarations.iter().all(|(_, d)| {
                            !d.generated
                                && !d.is_abstract()
                                && (d.kind == DeclarationKind::Enum || d.is_struct())
                        })
                    {
                        return None;
                    }
                    target
                }
                _ => return None,
            };
            return Some(vec![target]);
        }
        if source.kind() == "constant" && receiver == source {
            let ty = self.receiver(source, 0)?;
            // A constant value and a type literal have different providers.
            return (ty.class
                && self.constant_targets(&ty.name).iter().any(|(_, d)| {
                    d.is_type()
                        && !d.generated
                        && matches!(
                            d.kind,
                            DeclarationKind::Class
                                | DeclarationKind::Struct
                                | DeclarationKind::Module
                        )
                        && !d.is_alias()
                }))
            .then_some(vec![ty]);
        }
        if source.kind() == "call" {
            let instance = self.constructed(source)?;
            if receiver != source && self.receiver(receiver, 0)? != instance {
                return None;
            }
            return Some(vec![instance]);
        }
        let arms = self.grounded_source(receiver, source)?;
        arms.into_iter()
            .map(|ty| declared_checks::scalar(ty).then(|| self.paths.member(ty)))
            .collect()
    }

    // Only a compiler-created constructor establishes the exact instance.
    // A custom factory can return a subtype, even with an explicit : self.
    pub(super) fn implicit_constructor(&self, expr: Node<'a>) -> Option<(Receiver, Call<'a>)> {
        let call = Call::from_expr(self.doc, expr)?;
        let path = expr.child_by_field_name("receiver")?;
        if self.doc.source(call.method) != "new"
            || path.kind() != "constant"
            || self.type_variable(path)
            || self.may_call_macro(expr)
        {
            return None;
        }
        let (class, _, _) = self.dispatch(expr, 0)?;
        if !class.class
            || self.methods(&class).any(|(_, d)| d.name == "new")
            || !self
                .constant_targets(&class.name)
                .iter()
                .any(|(_, d)| !d.is_abstract() && !d.generated && (d.is_class() || d.is_struct()))
        {
            return None;
        }
        Some((class, call))
    }

    fn constructed(&self, expr: Node<'a>) -> Option<Receiver> {
        let (class, call) = self.implicit_constructor(expr)?;
        // A diagnostic also requires complete lookup and compatible arguments.
        if !self.closed_lookup(&class) {
            return None;
        }
        let viable = self.lookup(&class, "new", false).into_iter().any(|(_, d)| {
            !d.private
                && !d.protected
                && !d.generated
                && !d.is_abstract()
                && (d.is_type() || d.name == "initialize")
                && call.mapping(d, true).is_some_and(|slots| {
                    slots.iter().zip(&call.args).all(|(&i, arg)| {
                        d.parameters[i].ty.as_deref().is_none_or(|ty| {
                            declared_checks::scalar(ty)
                                && literal_spelling(self.doc, arg.value()) == Some(ty)
                        })
                    })
                })
        });
        viable.then_some(Receiver {
            name: class.name,
            class: false,
        })
    }

    pub(super) fn single_write(&self, value: Node<'a>) -> Option<Node<'a>> {
        if value.kind() != "identifier" {
            return Some(value);
        }
        let id = self.local(value)?;
        let assign = id.parent()?;
        let (source, scope, incoming) = if super::hints::parameter(assign.kind()) {
            if assign.kind() == "param" && assign.child_by_field_name("type").is_none() {
                return None;
            }
            let method = assign.parent()?.parent()?;
            if method.kind() != "method_def" {
                return None;
            }
            (assign, method.child_by_field_name("body")?, None)
        } else {
            let source = match assign.kind() {
                "assign" if assign.named_child_count() == 2 => assign.child_by_field_name("rhs")?,
                "type_declaration" => assign.child_by_field_name("value")?,
                _ => return None,
            };
            let scope = assign
                .parent()
                .filter(|n| matches!(n.kind(), "expressions" | "then" | "else"))?;
            (source, scope, Some(id))
        };
        let mut writes = crate::index::Steps::new(Limits::DIAGNOSTIC_WRITES, "DIAGNOSTIC_WRITES");
        if !scope.byte_range().contains(&value.start_byte())
            || crate::index::conditions::writes(self.doc, scope, value, &mut writes, false)?
                .as_slice()
                != [incoming]
        {
            return None;
        }
        Some(source)
    }

    // Only trust arms backed by actual literal writes. Use the existing
    // expression query for flow narrowing at the read, never a caller's
    // specialization or the set of structurally compatible receivers.
    fn grounded(&self, value: Node<'a>) -> Option<Vec<&'static str>> {
        self.grounded_source(value, self.single_write(value)?)
    }

    fn grounded_source(&self, value: Node<'a>, source: Node<'a>) -> Option<Vec<&'static str>> {
        if let Some(ty) = literal_spelling(self.doc, value) {
            return Some(vec![ty]);
        }
        if !matches!(source.kind(), "if" | "conditional" | "unless")
            && literal_spelling(self.doc, source).is_none()
        {
            return None;
        }
        let flow = Flow::collect_with(
            self.doc,
            source,
            crate::index::Steps::new(Limits::DIAGNOSTIC_FLOW, "DIAGNOSTIC_FLOW"),
        )?;
        if flow.incomplete {
            return None;
        }
        let ty = self.argument_type(value, 0)?;
        let live = unions::members(&ty);
        let mut arms = vec![];
        for exit in flow.values {
            let arm = match exit {
                None => "Nil",
                Some(n) => literal_spelling(self.doc, n).unwrap_or(unions::UNKNOWN),
            };
            if (arm == unions::UNKNOWN || live.contains(&arm)) && !arms.contains(&arm) {
                arms.push(arm);
            }
        }
        (!arms.is_empty()).then_some(arms)
    }

    // A first T bound to a union or a superclass can accept different
    // later values. Only bind bare variables from direct scalar literals.
    fn literal_bindings(
        &self,
        call: &Call<'a>,
        d: &Declaration,
        slots: &[usize],
    ) -> Option<coverage::Bindings> {
        let vars = forall::variables(d)?;
        let mut bindings = coverage::Bindings::default();
        for (i, &slot) in slots.iter().enumerate() {
            let Some(expected) = d.parameters[slot].ty.as_deref() else {
                continue;
            };
            if !forall::any_name(expected, |part| vars.contains(&part)) {
                continue;
            }
            let key = vars.iter().position(|&var| var == expected)?;
            let ty = literal_spelling(self.doc, call.args[i].value())
                .filter(|ty| declared_checks::scalar(ty))?;
            // A fitting literal can be converted to the earlier numeric type.
            let family = if numbers::parent(ty).is_some() {
                "Number"
            } else {
                ty
            };
            bindings
                .entry(key)
                .or_default()
                .entry(family.into())
                .or_default()
                .push((i, 0));
        }
        Some(bindings)
    }

    fn check_arguments(
        &self,
        call: &Call<'a>,
        name: &str,
        mapped: &[(&Declaration, Vec<usize>)],
    ) -> Verdict<Problem> {
        if call.args.is_empty() {
            return Verdict::Satisfied;
        }
        let types: Vec<_> = call
            .args
            .iter()
            .map(|a| {
                self.grounded(a.value())
                    .unwrap_or_else(|| vec![unions::UNKNOWN])
            })
            .collect();
        let mut uncertain = false;
        let mut candidates = Vec::new();
        for (d, slots) in mapped {
            let mut candidate = Candidate {
                bindings: self.literal_bindings(call, d, slots).unwrap_or_default(),
                shape: None,
                ranks: vec![],
            };
            for (i, (&slot, arms)) in slots.iter().zip(&types).enumerate() {
                let param = &d.parameters[slot];
                let mut axis = vec![1; arms.len()];
                if let Some(expected) = param.ty.as_deref() {
                    for (j, &actual) in arms.iter().enumerate() {
                        if !forall::mentions(d, expected)
                            && self.argument_mismatch(
                                call.args[i].value(),
                                d.owner(),
                                expected,
                                actual,
                            )
                        {
                            axis[j] = 0;
                        } else {
                            uncertain |= actual != expected;
                        }
                    }
                }
                candidate.ranks.push(axis);
            }
            candidates.push(candidate);
        }
        let result = coverage::check(&candidates, &mut self.queries.solver_budget.borrow_mut());
        let row = match self.queries.dependencies.read(result) {
            Verdict::Satisfied if !uncertain => return Verdict::Satisfied,
            Verdict::Contradiction(row) => row,
            _ => return Verdict::Unknown,
        };
        let actual: Vec<_> = types.iter().zip(&row).map(|(arms, &j)| arms[j]).collect();
        if let [(d, slots)] = mapped
            && let Some(i) = row
                .iter()
                .enumerate()
                .position(|(i, &arm)| candidates[0].ranks[i][arm] == 0)
        {
            let expected = d.parameters[slots[i]].ty.as_deref().unwrap();
            return Verdict::Contradiction(Problem::new(
                call.args[i].value().byte_range(),
                "argument-type",
                format!("Expected {expected} for {name}, got {}", actual[i]),
            ));
        }
        Verdict::Contradiction(Problem::new(
            call.method.byte_range(),
            "argument-type",
            format!("No overload accepts {name}({})", actual.join(", ")),
        ))
    }
}

fn shape_problem(call: &Call, name: &str, errors: &[(&Declaration, SlotError)]) -> Problem {
    use SlotError::*;
    let (d, error) = errors[0];
    let span = call.method.byte_range();
    if errors.iter().any(|(_, e)| *e != error) {
        return Problem::new(
            span,
            "argument-count",
            format!("No overload of {name} accepts these arguments"),
        );
    }
    match error {
        Missing(slot)
            if errors
                .iter()
                .all(|(other, _)| other.parameters[slot].name == d.parameters[slot].name) =>
        {
            Problem::new(
                span,
                "argument-count",
                format!("Missing argument '{}' for {name}", d.parameters[slot].name),
            )
        }
        Missing(_) => Problem::new(
            span,
            "argument-count",
            format!("Missing required argument for {name}"),
        ),
        Extra(i) => Problem::new(
            call.args[i].node.byte_range(),
            "argument-count",
            format!("Too many positional arguments for {name}"),
        ),
        Duplicate(i) | UnknownLabel(i) => {
            let arg = &call.args[i];
            let span = arg
                .node
                .child_by_field_name("name")
                .unwrap_or(arg.node)
                .byte_range();
            let label = arg.name.unwrap_or_default();
            let message = if matches!(error, Duplicate(_)) {
                format!("Argument '{label}' already supplied to {name}")
            } else {
                format!("Unknown named argument '{label}' for {name}")
            };
            Problem::new(span, "argument-label", message)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{analysis::Reason, document::Document, target::DEFAULT_TARGET};

    fn check(source: String) -> (Option<Reason>, usize) {
        let doc = Document::new(&mut crate::parser(), source, 1);
        let ctx = Ctx::new("file:///main.cr", &doc, vec![], &DEFAULT_TARGET);
        let mut issues = Vec::new();
        let result = ctx.semantic_problems(&mut issues, 100, None);
        (result.reason, issues.len())
    }

    #[test]
    fn only_a_skipped_call_makes_a_full_report_partial() {
        let source = "take(1)\n".repeat(Limits::DIAGNOSTIC_CALLS);
        assert_eq!(check(source.clone()), (None, 0));
        assert_eq!(
            check(source + "take(1)"),
            (Some(Reason::Limit("DIAGNOSTIC_CALLS")), 0)
        );
    }

    #[test]
    fn a_distant_exit_is_distinct_from_a_long_list_of_ordinary_siblings() {
        for first in ["return", "1"] {
            let preceding = "  1\n".repeat(350);
            let source = format!("def f\n  {first}\n{preceding}  target(0)\nend");
            let start = source.find("target").unwrap();
            let doc = Document::new(&mut crate::parser(), source, 1);
            let ctx = Ctx::new("file:///main.cr", &doc, vec![], &DEFAULT_TARGET);
            let leaf = doc
                .tree
                .root_node()
                .named_descendant_for_byte_range(start, start + 1)
                .unwrap();
            let call = ancestors(leaf).find(|n| n.kind() == "call").unwrap();
            let check = ctx
                .queries
                .dependencies
                .capture(|| ctx.skipped_expression(call));
            assert_eq!(check, Outcome::complete(first == "return"));
        }
    }

    #[test]
    fn a_wide_call_cannot_hide_a_later_declared_type_error() {
        let args = vec!["1"; Limits::DIAGNOSTIC_ARGUMENTS + 1].join(", ");
        let result = check(format!("take({args})\ndef bad : Int32\n true\nend"));
        assert_eq!(result, (Some(Reason::Limit("DIAGNOSTIC_ARGUMENTS")), 1));
    }
}
