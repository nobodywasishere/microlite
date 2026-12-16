use super::{Analysis, Declaration, Receiver, Summary};
use crate::{index::ParameterKind, parameters::argument_for};
use tree_sitter::Node;

// Keep a qualified name together: neither Unit nor Other::U refers to U.
pub(super) fn separator(c: char) -> bool {
    !c.is_alphanumeric() && !matches!(c, '_' | ':')
}

impl<'a> Analysis<'a> {
    pub(super) fn forall_result(
        &self,
        node: Node<'a>,
        target: &Receiver,
        method: &Declaration,
        depth: u8,
    ) -> Option<Receiver> {
        if depth >= 24 {
            return None;
        }
        if let Some(Summary::Argument { index, .. }) = method.ty {
            return self.receiver(argument_for(self.doc, node, method, index)??, depth);
        }
        let mut result = self.method_result(target, method, &mut (24 - depth))?;
        let (_, vars) = method.signature.rsplit_once("forall")?;
        let vars = vars.trim();
        if !vars
            .split(',')
            .any(|v| result.name.split(separator).any(|part| part == v.trim()))
        {
            return Some(result);
        }
        // Bind one method variable from direct restrictions. A conflicting
        // argument or a missing block result must not escape as Array(U).
        if vars.contains(',') || node.has_error() {
            return None;
        }
        let mut binding = None;
        for (i, param) in method.parameters.iter().enumerate() {
            let Some(ty) = param.ty.as_deref() else {
                continue;
            };
            let actual = match param.kind {
                ParameterKind::Positional | ParameterKind::Named if ty == vars => {
                    self.receiver(argument_for(self.doc, node, method, i)??, depth)?
                }
                ParameterKind::Block => {
                    let Some((input, output)) = ty.split_once("->") else {
                        continue;
                    };
                    if output.trim() != vars {
                        continue;
                    }
                    // Validate arity, named arguments and block presence even when
                    // lookup produced a single method.
                    argument_for(self.doc, node, method, i)?;
                    let args = node.child_by_field_name("arguments")?;
                    let block = args
                        .named_children(&mut args.walk())
                        .find(|n| n.kind() == "block_argument")?;
                    let element = self.specialize(target, &method.owner, input.trim())?;
                    let source = Receiver {
                        name: self.resolve_type(node, &element),
                        class: false,
                    };
                    self.project_member(source, block.named_child(0)?, depth)?
                }
                _ => continue,
            };
            if actual.class
                || actual.name.len() > 4096
                || binding.as_ref().is_some_and(|old| old != &actual.name)
            {
                return None;
            }
            binding = Some(actual.name);
        }
        let actual = binding?;
        let mut name = String::new();
        for token in result.name.split_inclusive(separator) {
            if token.trim_end_matches(separator) == vars {
                name.push_str(&actual);
                let suffix = &token[vars.len()..];
                if suffix != "?" || !actual.ends_with('?') {
                    name.push_str(suffix);
                }
            } else {
                name.push_str(token);
            }
            // A repeated variable can otherwise double the type on each nested call.
            if name.len() > 4096 {
                return None;
            }
        }
        result.name = name;
        Some(result)
    }

    // &.field is a call on the element yielded to the block. Only follow
    // unambiguous public readers without arguments or a further block.
    fn project_member(&self, source: Receiver, call: Node<'a>, depth: u8) -> Option<Receiver> {
        if depth >= 24
            || call.kind() != "implicit_object_call"
            || call.child_by_field_name("arguments").is_some()
        {
            return None;
        }
        let recv = if let Some(inner) = call.child_by_field_name("receiver") {
            self.project_member(source, inner, depth + 1)?
        } else {
            source
        };
        let name = self
            .doc
            .source(call.child_by_field_name("method")?)
            .trim_start_matches('.');
        let mut matches = self.lookup(&recv, name, true);
        matches.retain(|(_, d)| {
            !d.yields
                && d.parameters
                    .iter()
                    .all(|p| !p.required && p.kind != ParameterKind::Block)
        });
        let [(_, member)] = matches.as_slice() else {
            return None;
        };
        if member.signature.contains("forall") {
            return None;
        }
        self.method_result(&recv, member, &mut (24 - depth))
    }
}
