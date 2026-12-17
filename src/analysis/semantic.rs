//! A lookup failure is not a contradiction. Check complete calls against
//! all available declarations before navigation applies its fallbacks.
use super::{
    Analysis, Declaration, Node, ancestors, declared_checks, forall, literal_type, numbers, unions,
};
use crate::{
    diagnostics::Problem,
    index::flow::Flow,
    parameters::coverage::{self, Candidate, Verdict},
    parameters::{Call, SlotError, match_slots},
};

impl<'a> Analysis<'a> {
    pub(crate) fn semantic_problems(
        &self,
        issues: &mut Vec<Problem>,
        limit: usize,
        edit: Option<usize>,
    ) {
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
        let mut remaining = 256;
        for (start, skip) in focus.map(|n| (n, None)).into_iter().chain([(root, focus)]) {
            let mut cursor = start.walk();
            while issues.len() < limit && !self.exhausted.get() {
                let n = cursor.node();
                let ignore = Some(n) == skip || n.is_error() || n.kind().starts_with("macro_");
                if !ignore && !n.has_error() {
                    match n.kind() {
                        "method_def" | "type_declaration" | "const_assign" => {
                            if let Some(p) = self.check_declared(n)
                                && !self.exhausted.get()
                            {
                                issues.push(p);
                            }
                        }
                        "call"
                            if remaining > 0 && !issues[..syntax].iter().any(|p| p.within(n)) =>
                        {
                            if let Verdict::Contradiction(p) = self.check_call(n, &mut remaining)
                                && !self.inside_macro_argument(n)
                                && !self.exhausted.get()
                            {
                                issues.push(p);
                            }
                        }
                        _ => {}
                    }
                }
                if !ignore && cursor.goto_first_child() {
                    continue;
                }
                while !cursor.goto_next_sibling() {
                    if !cursor.goto_parent() {
                        break;
                    }
                }
                if cursor.node() == start {
                    break;
                }
            }
        }
    }

    fn check_call(&self, expr: Node<'a>, remaining: &mut usize) -> Verdict<Problem> {
        // Restrictions on parameters admit subclasses with more overloads.
        // A structural receiver is even less constrained.
        match expr.child_by_field_name("receiver") {
            Some(r) if r.kind() != "constant" && literal_type(self.doc, r).is_none() => {
                return Verdict::Unknown;
            }
            None if !self.doc.lexical_owner(expr).is_empty() => return Verdict::Unknown,
            _ => {}
        }
        let Some(mut call) = Call::from_expr(self.doc, expr) else {
            return Verdict::Unknown;
        };
        if self.doc.macro_context(expr)
            || call.method.kind() != "identifier"
            || matches!(
                self.doc.source(call.method),
                "new" | "initialize" | "super" | "previous_def"
            )
            || call.expand_splats(self.doc).is_none()
            || call.args.len() > 64
            || call
                .args
                .iter()
                .any(|a| a.name.is_some_and(|s| s.contains(['\\', '#', '%'])))
            || self
                .doc
                .recovered_dots
                .iter()
                .any(|&dot| expr.byte_range().contains(&dot))
        {
            return Verdict::Unknown;
        }
        *remaining -= 1;
        let Some((target, name, external)) = self.dispatch(expr, 0) else {
            return Verdict::Unknown;
        };
        if self.has_missing_hooks() && self.missing_hook(&target).is_some() {
            return Verdict::Unknown;
        }
        let candidates = self.call_targets(expr, &target, &name, external);
        if candidates.is_empty()
            || candidates.len() > 64
            || candidates.iter().any(|(_, d)| {
                d.kind != 6 || d.generated || d.is_abstract() || d.macro_scope.is_some()
            })
        {
            return Verdict::Unknown;
        }

        let mut mapped = vec![];
        let mut errors = vec![];
        for (_, d) in candidates {
            match match_slots(d, call.args.iter().map(|a| a.name), true) {
                Ok(slots) => mapped.push((d, slots)),
                Err(error) => errors.push((d, error)),
            }
        }
        if mapped.is_empty() {
            return Verdict::Contradiction(call.shape_problem(&name, &errors));
        }
        mapped.retain(|(d, _)| d.accepts_block() == call.block.is_some());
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
            && let Some(issue) = self.block_mismatch(&d.owner, expected, block)
        {
            return Verdict::Contradiction(issue);
        }
        self.check_arguments(&call, &name, &mapped)
    }

    // Only trust arms backed by actual literal writes. Use the existing
    // expression query for flow narrowing at the read, never a caller's
    // specialization or the set of structurally compatible receivers.
    fn grounded(&self, value: Node<'a>) -> Option<Vec<&'static str>> {
        if let Some(ty) = literal_type(self.doc, value) {
            return Some(vec![ty]);
        }
        let source = if value.kind() == "identifier" {
            let id = self.local(value)?;
            let assign = id
                .parent()
                .filter(|n| n.kind() == "assign" && n.named_child_count() == 2)?;
            let scope = assign
                .parent()
                .filter(|n| matches!(n.kind(), "expressions" | "then" | "else"))?;
            if !scope.byte_range().contains(&value.start_byte())
                || self.doc.writes_before(scope, value, &mut 128)?.as_slice() != [Some(id)]
            {
                return None;
            }
            assign.child_by_field_name("rhs")?
        } else {
            value
        };
        if !matches!(source.kind(), "if" | "conditional" | "unless")
            && literal_type(self.doc, source).is_none()
        {
            return None;
        }
        if source
            .child_by_field_name("cond")
            .is_some_and(|n| literal_type(self.doc, n).is_some())
        {
            return None;
        }
        let flow = Flow::collect(self.doc, source, 64)?;
        if flow.incomplete {
            return None;
        }
        let ty = self.argument_type(value, 0)?;
        let live = unions::members(&ty);
        let mut arms = vec![];
        for exit in flow.values {
            let arm = match exit {
                None => "Nil",
                Some(n) => literal_type(self.doc, n).unwrap_or(unions::UNKNOWN),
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
        let (_, vars) = d.signature.rsplit_once("forall")?;
        let mut bindings = coverage::Bindings::default();
        for (i, &slot) in slots.iter().enumerate() {
            let Some(expected) = d.parameters[slot].ty.as_deref() else {
                continue;
            };
            if !forall::mentions(d, expected) {
                continue;
            }
            let key = vars.split(',').position(|var| var.trim() == expected)?;
            let ty = literal_type(self.doc, call.args[i].value())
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
                                &d.owner,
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
        let result = coverage::check(&candidates, &mut self.solver_budget.borrow_mut());
        let row = match result {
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

impl Call<'_> {
    fn shape_problem(&self, name: &str, errors: &[(&Declaration, SlotError)]) -> Problem {
        use SlotError::*;
        let (d, error) = errors[0];
        let span = self.method.byte_range();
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
                self.args[i].node.byte_range(),
                "argument-count",
                format!("Too many positional arguments for {name}"),
            ),
            Duplicate(i) | UnknownLabel(i) => {
                let arg = &self.args[i];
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
}
