use super::{Ctx, Outcome, Reason, Receiver, Summary, returns::Results};
use crate::index::flow::Flow;
use crate::types::unions::UNKNOWN;
use microlite_index::DeclarationKind;
use microlite_types::Limits;
use tree_sitter::Node;

// Memoize only definitions this query actually needs. A projected source
// retains their original offsets even when a whole declaration was omitted.
pub(super) type LocalBodies<'a> =
    std::cell::RefCell<std::collections::HashMap<usize, Outcome<Option<Node<'a>>>>>;

impl<'a> Ctx<'a> {
    // Declaration hints can assume an unrestricted parameter's default.
    // Overriding it only matters when it supplied the whole type. A partial
    // type already leaves room for what this call passes.
    fn can_use_local_body(
        &self,
        call: Node<'a>,
        method: &super::Declaration,
        def: Node<'a>,
    ) -> bool {
        use crate::index::ParameterKind::{Named, Positional};
        if !method
            .parameters
            .iter()
            .any(|p| !p.required && p.ty.is_none() && matches!(p.kind, Named | Positional))
        {
            return true;
        }
        let Some(slots) = crate::parameters::Call::from_expr(self.doc, call)
            .and_then(|call| call.mapping(method, true))
        else {
            return false;
        };
        let Some(params) = def.child_by_field_name("params") else {
            return false;
        };
        let mut cursor = params.walk();
        params
            .named_children(&mut cursor)
            .filter(crate::index::has_parameter_slot)
            .enumerate()
            .all(|(i, p)| {
                !slots.contains(&i)
                    || p.child_by_field_name("type").is_some()
                    || crate::index::default_value(p).is_none()
                    || self.hint_type(p).is_none_or(|ty| ty.name.has_unknown_arm())
            })
    }

    pub(super) fn local_body(&self, method: &super::Declaration) -> Outcome<Option<Node<'a>>> {
        let Some(start) = self.doc.byte_offset(method.selection.start) else {
            return Outcome::complete(None);
        };
        let result = *self
            .queries
            .local_bodies
            .borrow_mut()
            .entry(start)
            .or_insert_with(|| {
                let def = self
                    .doc
                    .tree
                    .root_node()
                    .named_descendant_for_byte_range(start, start)
                    .and_then(|name| {
                        name.parent().filter(|def| {
                            def.kind() == "method_def"
                                && def.child_by_field_name("name") == Some(name)
                        })
                    });
                match def {
                    Some(node) => Outcome::complete(Some(node)),
                    None => Outcome::partial(None, Reason::MissingBody),
                }
            });
        if let Some(def) = result.value {
            self.depend_on_local_body(def.id());
        }
        result
    }

    pub(super) fn local_return_hint(
        &self,
        method: &super::Declaration,
        call: Node<'a>,
    ) -> Outcome<Option<Receiver>> {
        self.local_body(method).map(|def| {
            let def = def?;
            if def.child_by_field_name("type").is_some()
                || !self.can_use_local_body(call, method, def)
            {
                return None;
            }
            let result = self.hint_type(def)?;
            // Types sampled from callers always leave a result open. They
            // describe the declaration, while this call binds its own
            // arguments through the indexed summary.
            let sampled = || {
                def.child_by_field_name("params").is_some_and(|params| {
                    params
                        .named_children(&mut params.walk())
                        // The answer must not depend on which hints an
                        // earlier query happened to ask for.
                        .any(|param| {
                            param.child_by_field_name("type").is_none()
                                && self.hint_type(param).is_some()
                                && self.sampled(param)
                        })
                })
            };
            if result.name.has_unknown_arm() && sampled() {
                return None;
            }
            Some(result)
        })
    }

    // A declaration has an exact source identity. Looking its name up
    // as a call would rank overloads with no actual arguments.
    pub fn declared_method(&self, name: Node<'a>) -> Option<&'a super::Declaration> {
        let index = self
            .program
            .files
            .iter()
            .find(|(uri, _)| *uri == self.uri)?
            .1;
        let owner = self.implicit(name);
        let selection = self.doc.span(name);
        index
            .methods
            .get(&owner.name)?
            .iter()
            .map(|&i| &index.declarations[i])
            .find(|d| d.kind == DeclarationKind::Method && !d.generated && d.selection == selection)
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
            self.indexed_summary(declaration),
            Some(Summary::Paths(_) | Summary::Alternatives(_) | Summary::NonNilGetter(_))
        ) {
            return None;
        }
        self.method_result(&self.implicit(method), declaration, &mut {
            Limits::SUMMARY_BUDGET
        })
    }

    pub(super) fn block_result(&self, node: Node<'a>) -> Option<Receiver> {
        self.flow_result(Flow::collect_with(self.doc, node, Self::flow_budget())?)
    }

    fn flow_budget() -> crate::index::Steps {
        crate::index::Steps::new(Limits::DECLARED_FLOW, "DECLARED_FLOW")
    }

    pub(super) fn expanded_method_result(&self) -> Option<Receiver> {
        self.flow_result(Flow::method_body(self.doc, Self::flow_budget())?)
    }

    fn flow_result(&self, flow: Flow<'a>) -> Option<Receiver> {
        let mut result = Results::new(&self.paths);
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
        Some(self.paths.member(&result.name()?))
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
        let flow = Flow::collect_with(
            self.doc,
            block,
            crate::index::Steps::new(Limits::DECLARED_FLOW, "DECLARED_FLOW"),
        )?;
        if flow.breaks.is_empty() {
            return normal;
        }
        let mut result = Results::new(&self.paths);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        analysis::{
            Location,
            references::{ReferenceFile, Symbol},
        },
        document::Document,
        index::Index,
        target::DEFAULT_TARGET,
        world::occurrences::Source,
    };

    #[test]
    fn projected_references_retry_only_for_demanded_bodies() {
        let text = r#"class String
  def marker : Int32
    1
  end
  def factory
    "value"
  end
  def run
    self.marker
    factory.marker
  end
  def unused
    "Long unrelated method omitted from a partial parse"
    "Long unrelated method omitted from a partial parse"
    "Long unrelated method omitted from a partial parse"
  end
end"#;
        let mut parser = crate::parser();
        let full = Document::new(&mut parser, text.into(), 0);
        let index = Index::collect(&full);
        let source = Source::collect(full, &DEFAULT_TARGET);
        let sites = source.candidates("marker");
        let partial = source.project(&mut parser, &sites).unwrap();
        let full = source.document(&mut parser);
        let method = |name: &str| index.declarations.iter().find(|d| d.name == name).unwrap();
        let marker = method("marker").selection;
        let symbol = Symbol {
            declaration: None,
            name: "marker".into(),
            range: marker,
            targets: vec![Location::new("file", marker)],
            local: false,
        };
        let file = ReferenceFile {
            index: Some(&index),
            imports: &|_| vec![],
        };
        let scan = |doc: &Document, site: usize, complete: bool| {
            let query = Ctx::new("file", doc, vec![("file", &index)], &DEFAULT_TARGET);
            let mut hits = vec![];
            assert_eq!(
                query
                    .scan_references(&file, &symbol, &[site], false, None, &mut hits)
                    .unwrap()
                    .is_complete(),
                complete,
            );
            assert_eq!(hits.len(), 1);
        };
        scan(&partial, sites[1], true);
        scan(&partial, sites[2], false);
        scan(&full, sites[2], true);

        let query = Ctx::new("file", &partial, vec![("file", &index)], &DEFAULT_TARGET);
        // An explicit return type needs no inferred hint. Only a missing
        // declaration warrants a retry, and only within this snapshot.
        let annotated = query.local_return_hint(method("marker"), partial.tree.root_node());
        assert!(annotated.value.is_none() && annotated.is_complete());
        for _ in 0..2 {
            let missing = query.local_return_hint(method("factory"), partial.tree.root_node());
            assert_eq!(missing.reason, Some(Reason::MissingBody));
            assert!(missing.value.is_none());
        }
        let nested = query.nested("file", &full);
        let resolved = nested.local_return_hint(method("factory"), full.tree.root_node());
        assert!(resolved.is_complete());
        assert_eq!(resolved.value.unwrap().name, "String");
    }
}
