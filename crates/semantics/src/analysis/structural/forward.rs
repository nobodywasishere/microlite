//! A directly forwarded parameter must support the operations the helper
//! performs on that slot. Only look one hop into the active syntax tree.
use super::{BTreeSet, Call, Ctx, Node, unions};
use crate::index::ParameterKind;
use microlite_types::Limits;

impl<'a> Ctx<'a> {
    pub(super) fn forward_input_operations(
        &self,
        id: Node<'a>,
        uses: &mut Vec<Node<'a>>,
    ) -> Option<()> {
        let mut seen = BTreeSet::new();
        // A large number of unrelated arguments must not erase the
        // direct operations already collected for this receiver.
        let Some(reads) = self.input_reads(id) else {
            return Some(());
        };
        for read in reads {
            let Some(input) = self.forwarded_parameter(read) else {
                continue;
            };
            if seen.insert(input.start_byte()) {
                if Limits::reached("STRUCTURAL_COPIES", seen.len() > Limits::STRUCTURAL_COPIES) {
                    return None;
                }
                // receiver_uses follows copies, never another helper call.
                uses.extend(self.receiver_uses(input)?);
            }
        }
        Some(())
    }

    pub(super) fn forwarded_parameter(&self, read: Node<'a>) -> Option<Node<'a>> {
        let parent = read.parent()?;
        let arg = if parent.kind() == "named_expr" {
            parent
        } else {
            read
        };
        let list = arg.parent().filter(|n| n.kind() == "argument_list")?;
        let expr = list.parent().filter(|n| n.kind() == "call")?;
        // Implicit and explicit self calls can be looked up without solving
        // another receiver, which could depend on this same input.
        if expr
            .child_by_field_name("receiver")
            .is_some_and(|n| n.kind() != "self")
        {
            return None;
        }
        let call = Call::from_expr(self.doc, expr)?;
        let index = call.args.iter().position(|a| a.node == arg)?;
        let (recv, name, external) = self.dispatch(expr, 0)?;
        let mut candidates = self
            .call_targets(expr, &recv, &name, external)
            .into_iter()
            .filter_map(|(uri, d)| {
                let slot = *call.mapping(d, true)?.get(index)?;
                Some((uri, d, &d.parameters[slot]))
            });
        let (uri, d, slot) = candidates.next()?;
        if candidates.next().is_some()
            || uri != self.uri
            || d.generated
            || d.macro_scope.is_some()
            || !matches!(slot.kind, ParameterKind::Positional | ParameterKind::Named)
            || slot.ty.as_deref().is_some_and(|t| t != unions::UNKNOWN)
        {
            return None;
        }
        let start = self.doc.byte_offset(d.selection.start)?;
        let name = self
            .doc
            .tree
            .root_node()
            .named_descendant_for_byte_range(start, start + 1)?;
        let method = name.parent()?;
        if method.kind() != "method_def"
            || method.has_error()
            || method.byte_range().contains(&read.start_byte())
        {
            return None;
        }
        // The index keeps the exact source label, including external names.
        // A bare * has no slot, so syntax offsets alone need not agree.
        let params = method.child_by_field_name("params")?;
        let param = params
            .named_children(&mut params.walk())
            .find(|n| n.kind() == "param" && self.doc.source(*n) == slot.label)?;
        param
            .child_by_field_name("name")
            .filter(|n| n.kind() == "identifier")
    }
}
