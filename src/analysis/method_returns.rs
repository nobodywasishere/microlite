use super::{Analysis, Receiver, Summary, returns::Results};
use crate::index::flow::Flow;
use tree_sitter::Node;

impl<'a> Analysis<'a> {
    pub(super) fn local_return_hint(&self, method: &super::Declaration) -> Option<Receiver> {
        let start = self.doc.offset(&method.selection.json()["start"])?;
        let name = self
            .doc
            .tree
            .root_node()
            .named_descendant_for_byte_range(start, start)?;
        let def = name.parent()?;
        if def.kind() != "method_def"
            || def.child_by_field_name("name")? != name
            || def.child_by_field_name("type").is_some()
        {
            return None;
        }
        self.hint_type(def)
    }

    pub(super) fn inferred_return(&self, method: Node<'a>) -> Option<Receiver> {
        if method.has_error() || method.child_by_field_name("ensure").is_some() {
            return None;
        }
        let body = method.child_by_field_name("body");
        if let Some(body) = body {
            // The parser can recover a dangling dot by substituting a space.
            let end = body
                .named_child(body.named_child_count().saturating_sub(1))
                .unwrap_or(body)
                .end_byte();
            if self.doc.text[end..method.end_byte()]
                .trim_start()
                .starts_with('.')
            {
                return None;
            }
        } else if let Some(params) = method.child_by_field_name("params") {
            // Crystal lowers shorthand parameters to assignments at the start
            // of the body. In an empty method the last assignment is the result.
            if let Some(id) = params
                .named_children(&mut params.walk())
                .filter_map(|p| p.child_by_field_name("name"))
                .filter(|n| matches!(n.kind(), "instance_var" | "class_var"))
                .last()
            {
                return self.hint_type(id.parent()?);
            }
        }

        if let Some(result) = self.block_result(method) {
            return Some(result);
        }

        // A summary can also establish an unannotated getter, or a recursive
        // call with a concrete base case. Match this exact declaration.
        let recv = self.implicit(method);
        let index = self.files.iter().find(|(uri, _)| uri == self.uri)?.1;
        let id = method.child_by_field_name("name")?;
        let declaration = index
            .methods
            .get(&recv.name)?
            .iter()
            .map(|i| &index.declarations[*i])
            .find(|d| {
                d.name == self.doc.source(id)
                    && matches!(
                        &d.ty,
                        Some(
                            Summary::Paths(_) | Summary::Alternatives(_) | Summary::NonNilGetter(_)
                        )
                    )
                    && d.selection.json() == self.doc.range(id)
            })?;
        self.method_result(&recv, declaration, &mut 24)
    }

    pub(super) fn block_result(&self, node: Node<'a>) -> Option<Receiver> {
        let flow = Flow::collect(self.doc, node, 256)?;
        let mut result = Results::default();
        if flow.values.is_empty() {
            result.add("NoReturn", false)?;
        }
        for exit in flow.values {
            let Some(expr) = exit else {
                result.add("Nil", false)?;
                continue;
            };
            result.add_type(self.hint_type(expr))?;
            // A block can update a captured local without introducing a
            // lexical binding after the call. It may also never execute.
            if let Some(id) = self.local(expr) {
                for &write in &flow.writes {
                    if write.start_byte() > id.start_byte()
                        && write.end_byte() <= expr.start_byte()
                        && write
                            .child_by_field_name("lhs")
                            .is_some_and(|lhs| self.doc.source(lhs) == self.doc.source(id))
                        && self.binding(write, self.doc.source(id)) == Some(id)
                    {
                        result.add_type(self.hint_type(write))?;
                    }
                }
            }
        }
        let mut ty = result.finish()?;
        if !ty.name.contains('|')
            && let Some(name) = ty.name.strip_suffix(".class")
        {
            ty = Receiver {
                name: name.into(),
                class: true,
            };
        }
        Some(ty)
    }

    // A break exits the call itself; next only supplies the block's value.
    pub(super) fn with_breaks(
        &self,
        block: Node<'a>,
        normal: Option<Receiver>,
    ) -> Option<Receiver> {
        if !self.doc.source(block).contains("break") {
            return normal;
        }
        let flow = Flow::collect(self.doc, block, 256)?;
        if flow.breaks.is_empty() {
            return normal;
        }
        let mut result = Results::default();
        result.add_type(normal)?;
        for exit in flow.breaks {
            match exit {
                Some(expr) => result.add_type(self.hint_type(expr))?,
                None => result.add("Nil", false)?,
            }
        }
        result.finish()
    }
}
