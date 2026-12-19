//! Compare actual literals with explicitly declared scalar types. A missing
//! lookup or one open union member leaves the declaration undecided.
use super::{Ctx, Node, ancestors, declared_spelling, generics, literal_spelling, numbers, unions};
use crate::{analysis::Problem, index::flow::Flow};
use microlite_types::Limits;

pub(super) fn scalar(name: &str) -> bool {
    matches!(name, "Bool" | "Nil" | "Char" | "String" | "Symbol")
        || matches!(numbers::parent(name), Some("Int" | "Float"))
}

impl<'a> Ctx<'a> {
    // Even a built-in spelling may name a type parameter, a private alias,
    // or a constant inherited from a superclass or an included module.
    fn builtin(&self, owner: &str, arm: &str) -> bool {
        let name = arm.trim_start_matches("::");
        if !scalar(name) && name != "Array" {
            return false;
        }
        if arm.starts_with("::") {
            return true;
        }
        if self.contributing(name).any(|(_, index)| {
            index
                .constants
                .get(name)
                .is_some_and(|ids| ids.iter().any(|&i| index.declarations[i].ty.is_some()))
        }) {
            return false;
        }
        if owner.is_empty() {
            return true;
        }
        let recv = self.paths.member(generics::base(owner));
        self.lineage(&recv).iter().all(|scope| {
            self.type_parameter(scope, name).is_none() && self.resolve_in(scope, name) == name
        })
    }

    pub(super) fn argument_mismatch(
        &self,
        value: Node<'a>,
        owner: &str,
        expected: &str,
        actual: &str,
    ) -> bool {
        if self.disjoint(owner, expected, actual, false) {
            return true;
        }
        let name = expected.trim_start_matches("::");
        match value.kind() {
            "integer" if numbers::parent(name) == Some("Int") && self.builtin(owner, expected) => {
                numbers::integer_out_of_range(self.doc.source(value), name)
            }
            "symbol"
                if self
                    .doc
                    .source(value)
                    .strip_prefix(':')
                    .is_some_and(|s| s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')) =>
            {
                let path = self.resolve_in(owner, expected);
                matches!(self.constant_targets(&path).as_slice(), [(_, d)] if d.literal_enum && !d.generated)
                    && self.implicit_cast(value, "Symbol", &path).is_none()
            }
            "array" if value.child_by_field_name("of").is_none() => {
                let Some((outer, params)) = generics::applied(expected) else {
                    return false;
                };
                let [element] = params.as_slice() else {
                    return false;
                };
                // A literal array can match an abstract element type or a
                // wider union. Only reject disjoint concrete elements.
                outer.trim_start_matches("::") == "Array"
                    && self.builtin(owner, outer)
                    && value
                        .named_children(&mut value.walk())
                        .filter(|n| !n.is_extra())
                        .all(|n| {
                            literal_spelling(self.doc, n)
                                .is_some_and(|ty| self.disjoint(owner, element, ty, false))
                        })
                    && value.named_child_count() > 0
            }
            _ => false,
        }
    }

    pub(super) fn block_mismatch(
        &self,
        owner: &str,
        expected: &str,
        block: Node<'a>,
    ) -> Option<Problem> {
        if block.kind() != "block" {
            return None;
        }
        // A break or non-local return exits the call's enclosing context.
        // A simple literal tail is unambiguous even for an unused block.
        let body = block.child_by_field_name("body")?;
        let mut values = body
            .named_children(&mut body.walk())
            .filter(|n| !n.is_extra())
            .collect::<Vec<_>>();
        if values.len() != 1 {
            return None;
        }
        let value = values.pop()?;
        let actual = literal_spelling(self.doc, value)?;
        self.disjoint(owner, expected, actual, true).then(|| {
            Problem::new(
                value.byte_range(),
                "block-return",
                format!("Expected block to return {expected}, got {actual}"),
            )
        })
    }

    fn disjoint(&self, owner: &str, expected: &str, actual: &str, returning: bool) -> bool {
        if !scalar(actual) {
            return false;
        }
        let arms = unions::members(expected);
        // A Nil return annotation discards the result. Assignments and
        // arguments can autocast numeric literals, method results cannot.
        if returning && arms.iter().all(|arm| arm.trim_start_matches("::") == "Nil") {
            return false;
        }
        arms.iter().all(|arm| {
            let name = arm.trim_start_matches("::");
            scalar(name)
                && name != actual
                && (returning
                    || numbers::parent(actual).is_none()
                    || numbers::parent(name).is_none())
                && self.builtin(owner, arm)
        })
    }

    // Check even uncalled bodies, but ignore expressions that cannot
    // execute inside them and syntax a macro may discard.
    pub(super) fn skipped_expression(&self, node: Node<'a>) -> bool {
        ancestors(node).any(|n| {
            if n.kind().starts_with("macro_") {
                return true;
            }
            let Some(parent) = n.parent() else {
                return false;
            };
            match parent.kind() {
                "call" if matches!(n.kind(), "argument_list" | "block") => {
                    self.may_call_macro(parent)
                }
                // Only proven contradictions reach this check. A forward
                // cursor sees distant exits without a fixed lookback window.
                "expressions" | "then" => parent
                    .named_children(&mut parent.walk())
                    .take_while(|&s| s != n)
                    .any(|stmt| Flow::exits(self.doc, stmt)),
                _ => false,
            }
        })
    }

    pub(crate) fn check_declared(&self, node: Node<'a>) -> Option<Problem> {
        let expected = declared_spelling(self.doc, node)?;
        if ancestors(node).any(|n| {
            n.kind() == "argument_list"
                || (n.kind() == "method_def" && n.child_by_field_name("forall").is_some())
        }) {
            return None;
        }
        let returning = node.kind() == "method_def";
        let name = node.child_by_field_name(match node.kind() {
            "method_def" => "name",
            "const_assign" => "lhs",
            "type_declaration" => "var",
            _ => return None,
        })?;
        let owner = if node.kind() == "const_assign" {
            match self.doc.source(name).rsplit_once("::") {
                Some((path, _)) => self.resolve_type(node, path),
                None => self.owner(node),
            }
        } else {
            self.implicit(node).name.to_string()
        };
        let check = |value: Node<'a>| {
            let actual = literal_spelling(self.doc, value)?;
            if self.doc.text[value.end_byte()..].starts_with('.')
                || !self.disjoint(&owner, expected, actual, returning)
                || self.skipped_expression(value)
            {
                return None;
            }
            let name = self.doc.source(name);
            let message = if returning {
                format!("Method '{name}' must return {expected}, got {actual}")
            } else {
                format!("Expected {expected} for '{name}', got {actual}")
            };
            Some(Problem::new(value.byte_range(), "type-mismatch", message))
        };
        if !returning {
            return check(node.child_by_field_name(if node.kind() == "const_assign" {
                "rhs"
            } else {
                "value"
            })?);
        }
        if unions::members(expected)
            .iter()
            .any(|arm| !scalar(arm.trim_start_matches("::")))
        {
            return None;
        }
        let flow = Flow::collect_with(
            self.doc,
            node,
            crate::index::Steps::new(Limits::DECLARED_FLOW, "DECLARED_FLOW"),
        )?;
        if flow.incomplete {
            return None;
        }
        flow.values.into_iter().flatten().find_map(|value| {
            // Flow follows the RHS of tail assignments. The target can
            // convert the literal before the method returns it.
            if ancestors(value)
                .take_while(|&n| n != node)
                .any(|n| n.kind() == "assign")
            {
                return None;
            }
            check(value)
        })
    }
}
