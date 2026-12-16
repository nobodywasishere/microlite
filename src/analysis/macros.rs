use super::{Analysis, Declaration, Node, Receiver, ancestors, in_text, named_key};
use crate::{document::Span, index::macros::Source};
use std::collections::BTreeMap;

pub(super) struct Binding<'a> {
    pub uri: &'a str,
    pub span: &'a Span,
    pub ty: Option<Receiver>,
}

impl Analysis<'_> {
    pub(super) fn injected(&self, id: Node) -> Option<Binding<'_>> {
        if id.kind() != "identifier"
            || named_key(id)
            || in_text(id)
            || id.parent().is_some_and(|p| {
                p.child_by_field_name("method") == Some(id)
                    || p.child_by_field_name("name") == Some(id)
            })
        {
            return None;
        }
        self.macro_locals(id).remove(self.doc.source(id))
    }

    fn find_macro(&self, owner: &str, name: &str) -> Option<(&str, &Declaration)> {
        let class = Receiver {
            name: owner.into(),
            class: !owner.is_empty(),
        };
        let mut matches = self
            .methods(&class)
            .filter(|(_, d)| d.name == name && d.macro_scope.is_some());
        let item = matches.next()?;
        matches.next().is_none().then_some(item)
    }

    pub(super) fn macro_at_call(&self, call: Node) -> Option<(&str, &Declaration)> {
        let name = self.doc.source(call.child_by_field_name("method")?);
        match call.child_by_field_name("receiver") {
            Some(n) if n.kind() == "constant" => {
                self.find_macro(&self.resolve_type(n, self.doc.source(n)), name)
            }
            None => {
                let scope = if call.child(0)?.kind() == "::" {
                    String::new()
                } else {
                    let recv = self.implicit_target(self.implicit(call), call, name);
                    if !recv.class && !recv.name.is_empty() {
                        return None;
                    }
                    recv.name
                };
                self.find_macro(&scope, name)
            }
            _ => None,
        }
    }

    pub(super) fn macro_locals(&self, node: Node) -> BTreeMap<&str, Binding<'_>> {
        let blocks: Vec<_> = ancestors(node)
            .take_while(|n| !matches!(n.kind(), "method_def" | "macro_def"))
            .filter(|n| n.kind() == "block")
            .filter_map(|n| n.parent().filter(|p| p.kind() == "call"))
            .collect();
        let mut locals = BTreeMap::<&str, Binding>::new();
        for call in blocks.into_iter().rev() {
            let mut current = self.macro_at_call(call);
            // The innermost wrapper creates the environment. Replay the
            // outer wrappers in return order so assignments see that scope.
            let mut chain: Vec<(_, &Declaration, _)> = vec![];
            while let Some((uri, d)) = current {
                if chain.len() == 8 || chain.iter().any(|(_, item, _)| std::ptr::eq(*item, d)) {
                    chain.clear();
                    break;
                }
                let Some(scope) = d.macro_scope.as_deref() else {
                    break;
                };
                chain.push((uri, d, scope));
                current = scope.forward.as_ref().and_then(|(obj, name)| {
                    let owner = if obj.is_empty() {
                        d.owner.clone()
                    } else {
                        self.resolve_in(&d.owner, obj)
                    };
                    self.find_macro(&owner, name)
                });
            }
            for (uri, d, scope) in chain.into_iter().rev() {
                for local in &scope.locals {
                    let ty = match &local.source {
                        Source::Typed(ty) => Some(Receiver {
                            name: self.resolve_in(&d.owner, ty),
                            class: false,
                        }),
                        Source::Call(obj, method) => {
                            let Some(recv) = locals.get(obj.as_str()).and_then(|l| l.ty.as_ref())
                            else {
                                continue;
                            };
                            let matches = self.lookup(recv, method, true);
                            Self::unique_result(&matches)
                                .and_then(|method| self.method_result(recv, method, &mut 24))
                        }
                    };
                    locals.insert(
                        &local.name,
                        Binding {
                            uri,
                            span: &local.span,
                            ty,
                        },
                    );
                }
            }
        }
        locals
    }
}
