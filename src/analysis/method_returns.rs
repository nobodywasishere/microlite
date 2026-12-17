use super::{Analysis, Receiver, Summary, returns::Results};
use crate::analysis::unions::UNKNOWN;
use crate::index::flow::Flow;
use tree_sitter::Node;

impl<'a> Analysis<'a> {
    pub(super) fn local_return_hint(&self, method: &super::Declaration) -> Option<Receiver> {
        let start = self.doc.offset(&method.selection.json()["start"])?;
        let def = self
            .doc
            .tree
            .root_node()
            .named_descendant_for_byte_range(start, start)
            .and_then(|name| {
                name.parent().filter(|def| {
                    def.kind() == "method_def" && def.child_by_field_name("name") == Some(name)
                })
            });
        let Some(def) = def else {
            self.missing_body.set(true);
            return None;
        };
        if def.child_by_field_name("type").is_some() {
            return None;
        }
        self.hint_type(def)
    }

    // A declaration has an exact source identity. Looking its name up
    // as a call would rank overloads with no actual arguments.
    pub(super) fn declared_method(&self, name: Node<'a>) -> Option<&'a super::Declaration> {
        let index = self.files.iter().find(|(uri, _)| *uri == self.uri)?.1;
        let owner = self.implicit(name);
        let selection = self.doc.span(name);
        index
            .methods
            .get(&owner.name)?
            .iter()
            .map(|&i| &index.declarations[i])
            .find(|d| d.kind == 6 && !d.generated && d.selection == selection)
    }

    pub(super) fn inferred_return(&self, method: Node<'a>) -> Option<Receiver> {
        if method.has_error() {
            return None;
        }
        if method.child_by_field_name("body").is_none()
            && method.child_by_field_name("ensure").is_none()
            && let Some(params) = method.child_by_field_name("params")
        {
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
        let declaration = self.declared_method(method.child_by_field_name("name")?)?;
        if !matches!(
            &declaration.ty,
            Some(Summary::Paths(_) | Summary::Alternatives(_) | Summary::NonNilGetter(_))
        ) {
            return None;
        }
        self.method_result(&self.implicit(method), declaration, &mut 24)
    }

    pub(super) fn block_result(&self, node: Node<'a>) -> Option<Receiver> {
        let flow = Flow::collect(self.doc, node, 256)?;
        let mut result = Results::default();
        if flow.incomplete {
            result.add(UNKNOWN, false)?;
        } else if flow.values.is_empty() {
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
