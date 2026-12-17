//! A lookup failure is not a contradiction. Check complete calls against
//! all available declarations before navigation applies its fallbacks.
use super::{Analysis, Declaration, Node, literal_type};
use crate::{
    diagnostics::Problem,
    parameters::{Call, SlotError, match_slots},
};

enum Verdict {
    Satisfied,
    Contradiction(Problem),
    Unknown,
}

impl<'a> Analysis<'a> {
    pub(crate) fn semantic_problems(&self, issues: &mut Vec<Problem>, limit: usize) {
        let mut cursor = self.doc.tree.walk();
        let mut remaining = 256;
        while issues.len() < limit && !self.exhausted.get() {
            let n = cursor.node();
            let skip = n.is_error() || n.kind().starts_with("macro_");
            if !skip && !n.has_error() {
                match n.kind() {
                    "method_def" | "type_declaration" | "const_assign" => {
                        if let Some(p) = self.check_declared(n) {
                            issues.push(p);
                        }
                    }
                    "call" if remaining > 0 => {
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
            if !skip && cursor.goto_first_child() {
                continue;
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return;
                }
            }
        }
    }

    fn check_call(&self, expr: Node<'a>, remaining: &mut usize) -> Verdict {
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
                d.kind != 6
                    || d.generated
                    || d.is_abstract()
                    || d.macro_scope.is_some()
                    || d.signature.contains("forall")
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
        // One unexplained overload is enough to withhold an error. An
        // unknown argument cannot rescue a different, impossible slot.
        let mut first = None;
        let mut uncertain = false;
        for (d, slots) in &mapped {
            let mut rejected = false;
            for (arg, &slot) in call.args.iter().zip(slots) {
                let p = &d.parameters[slot];
                let Some(expected) = p.ty.as_deref() else {
                    continue;
                };
                let value = arg.value();
                let Some(actual) = literal_type(self.doc, value) else {
                    uncertain = true;
                    continue;
                };
                if self.scalar_mismatch(&d.owner, expected, actual) {
                    first.get_or_insert((value, expected, actual));
                    rejected = true;
                    break;
                }
                uncertain |= expected != actual;
            }
            if !rejected {
                return if uncertain {
                    Verdict::Unknown
                } else {
                    Verdict::Satisfied
                };
            }
        }
        let Some((value, expected, actual)) = first else {
            return Verdict::Unknown;
        };
        let (span, message) = if mapped.len() == 1 {
            (
                value.byte_range(),
                format!("Expected {expected} for {name}, got {actual}"),
            )
        } else {
            (
                call.method.byte_range(),
                format!("No overload of {name} accepts these argument types"),
            )
        };
        Verdict::Contradiction(Problem::new(span, "argument-type", message))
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
