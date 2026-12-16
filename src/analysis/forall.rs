use super::{Analysis, Declaration, Receiver, Summary, unions};
use crate::analysis::unions::UNKNOWN;
use crate::{index::ParameterKind, parameters::argument_for};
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
    let (input, output) = block.ty.as_deref()?.split_once("->")?;
    let (other, var) = expected.ty.as_deref()?.split_once("->")?;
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
    (implementation.owner != parent.owner
        && compatible
        && implementation.yields
        && block.kind == ParameterKind::Block
        && expected.kind == ParameterKind::Block
        && input.trim() == other.trim()
        && output.trim() == "_"
        && var.trim() == vars.trim()
        && result.split(separator).any(|s| s == var.trim())
        && args.len() == params.len()
        && args.iter().zip(params).all(|(a, b)| {
            a.kind == b.kind && a.ty == b.ty && a.required == b.required && a.name == b.name
        }))
    .then_some(*parent)
}

impl<'a> Analysis<'a> {
    pub(super) fn forall_result(
        &self,
        node: Node<'a>,
        target: &Receiver,
        method: &Declaration,
        dispatch: &crate::parameters::Dispatch,
        depth: u8,
    ) -> Option<Receiver> {
        if depth >= 24 {
            return None;
        }
        let actual_argument = |index| {
            if let Some(ty) = dispatch.argument(method, index) {
                return Some(Receiver::from_member(&ty));
            }
            self.receiver(argument_for(self.doc, node, method, index)??, depth)
        };
        if let Some(Summary::Argument { index, .. }) = method.ty {
            return actual_argument(index);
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
        // Bind one method variable from argument or block restrictions. A conflicting
        // argument or a missing block result must not escape as Array(U).
        if vars.contains(',') || node.has_error() {
            return None;
        }
        let mut binding = None;
        let mut unknown = false;
        for (i, param) in method.parameters.iter().enumerate() {
            let Some(ty) = param.ty.as_deref() else {
                continue;
            };
            let actual = match param.kind {
                ParameterKind::Positional | ParameterKind::Named if ty == vars => {
                    actual_argument(i)
                }
                ParameterKind::Positional | ParameterKind::Named
                    if ty.split(separator).any(|part| part == vars) =>
                {
                    let restriction = self.specialize(target, &method.owner, ty)?;
                    actual_argument(i)
                        .and_then(|arg| self.method_binding(&arg, &restriction, vars, 0))
                }
                ParameterKind::Block => {
                    let Some((_, output)) = ty.split_once("->") else {
                        continue;
                    };
                    if output.trim() != vars {
                        continue;
                    }
                    // Validate arity, named arguments and block presence even when
                    // lookup produced a single method.
                    argument_for(self.doc, node, method, i)?;
                    if let Some(block) = node.child_by_field_name("block") {
                        self.block_result(block)
                    } else {
                        let args = node.child_by_field_name("arguments")?;
                        let block = args
                            .named_children(&mut args.walk())
                            .find(|n| n.kind() == "block_argument")?;
                        let input = *super::blocks::inputs(ty)?.first()?;
                        let source = Receiver {
                            name: self.yielded_type(node, target, method, input, depth)?,
                            class: false,
                        };
                        self.project_member(source, block.named_child(0)?, depth)
                    }
                }
                _ => continue,
            };
            let Some(actual) = actual else {
                unknown = true;
                continue;
            };
            if actual.class
                || actual.name.len() > 4096
                || binding.as_ref().is_some_and(|old| old != &actual.name)
            {
                return None;
            }
            binding = Some(actual.name);
        }
        // Keep the declared container even if the block's result is unknown.
        let actual = match (binding, unknown) {
            (Some(ty), true) => unions::join([ty.as_str(), UNKNOWN])?,
            (Some(ty), false) => ty,
            (None, true) => UNKNOWN.into(),
            (None, false) => return None,
        };
        let mut name = String::new();
        for token in result.name.split_inclusive(separator) {
            if token.trim_end_matches(separator) == vars {
                let suffix = &token[vars.len()..];
                if suffix == "?" {
                    name.push_str(&unions::optional(&actual)?);
                } else {
                    name.push_str(&actual);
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
        result.name = self.resolve_in("", &name);
        (result.name != UNKNOWN).then_some(result)
    }

    // &.field is a call on the element yielded to the block. Only follow
    // unambiguous public readers without arguments or a further block.
    pub(super) fn project_member(
        &self,
        source: Receiver,
        call: Node<'a>,
        depth: u8,
    ) -> Option<Receiver> {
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
            .trim_start_matches('.')
            .trim_start();
        recv.distribute(|recv| {
            let mut matches = self.lookup(recv, name, true);
            matches.retain(|(_, d)| {
                !d.yields
                    && d.parameters
                        .iter()
                        .all(|p| !p.required && p.kind != ParameterKind::Block)
            });
            let member = Self::unique_result(&matches)?;
            if member.signature.contains("forall") {
                return None;
            }
            self.method_result(recv, member, &mut (24 - depth))
        })
    }
}
