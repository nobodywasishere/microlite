//! Crystal gives method_missing a call on implicit self. Its arguments are
//! names of generated parameters, never the caller's source expressions.
use super::{Analysis, Declaration, Document, Node, Receiver, in_text, named_key, super_calls};
use crate::{
    index::Index,
    macros,
    parameters::{self, Call},
};

type Bindings<'a> = Vec<(String, Node<'a>)>;

struct Missing<'a, 'b> {
    hook: (&'b str, &'b Declaration),
    owner: Receiver,
    body: Document,
    arguments: Bindings<'a>,
    definition: Option<Declaration>,
}

fn invocation<'a>(call: Call<'a>, name: &str) -> Option<(Document, Bindings<'a>)> {
    if call.args.len() > 512 {
        return None;
    }
    let mut bindings = vec![];
    let mut args = vec![];
    let mut named = 0;
    for arg in call.args {
        if matches!(arg.node.kind(), "splat" | "double_splat") {
            return None;
        }
        if let Some(key) = arg.name {
            let id = format!("_named_arg{named}");
            named += 1;
            args.push(format!("{key}: {id}"));
            bindings.push((id, arg.node.named_child(1)?));
        } else {
            let id = format!("_arg{}", args.len() - named);
            args.push(id.clone());
            bindings.push((id, arg.node));
        }
    }
    let mut source = format!("method_missing({name}({})", args.join(", "));
    if let Some(block) = call.block {
        let count = if block.kind() == "block_argument" {
            1
        } else {
            block
                .child_by_field_name("params")
                .map_or(0, |p| p.named_child_count())
        };
        if count > 512 {
            return None;
        }
        if count == 0 {
            source.push_str(" { yield }");
        } else {
            let vars = (0..count)
                .map(|i| format!("_block_arg{i}"))
                .collect::<Vec<_>>()
                .join(", ");
            source.push_str(&format!(" {{ |{vars}| yield {vars} }}"));
        }
    }
    source.push(')');
    Some((Document::new(&mut crate::parser(), source, 0), bindings))
}

impl<'a> Analysis<'a> {
    fn missing<'b>(
        &'b self,
        expr: Node<'a>,
        target: &Receiver,
        name: &str,
        external: bool,
    ) -> Option<Missing<'a, 'b>> {
        if target.class
            || name == "initialize"
            || super_calls::is_super(self.doc, expr)
            || !self.files.iter().any(|(_, index)| index.has_method_missing)
        {
            return None;
        }
        let call = Call::from_expr(self.doc, expr)?;
        if call.method.kind() != "identifier"
            || call.method.prev_sibling().is_some_and(|s| s.kind() == "::")
        {
            return None;
        }
        // Unqualified calls try the top level before checking the local hook.
        let owner = if target.name.is_empty() {
            self.implicit(expr)
        } else {
            target.clone()
        };
        if owner.class || owner.name.is_empty() || owner.name == "?" {
            return None;
        }
        let hook = self
            .lineage(&owner)
            .into_iter()
            .flat_map(|scope| self.owner_methods(scope, false, true))
            .find(|(_, d)| {
                d.name == "method_missing" && d.macro_scope.is_some() && d.parameters.len() == 1
            })?;
        if external && !self.lookup(&owner, name, false).is_empty() {
            return None;
        }
        self.charge_expansion(0)?;
        let (invocation, arguments) = invocation(call, name)?;
        let ctx = macros::Context {
            owners: None,
            files: &self.files,
            owner: &owner.name,
            target: self.target,
            uri: self.uri,
            before: self.expansion_site(expr),
        };
        let source = macros::expand(
            &ctx,
            hook.1.macro_scope.as_ref()?.template.as_deref()?,
            &invocation,
            invocation.tree.root_node().named_child(0)?,
        )?;
        let body = Document::new(&mut crate::parser(), source, 0);
        let root = body.tree.root_node();
        if root.has_error() || !body.recovered_dots.is_empty() {
            return None;
        }
        let definition = {
            let mut cursor = root.walk();
            let mut expressions = root.named_children(&mut cursor).filter(|n| !n.is_extra());
            if expressions.next()?.kind() == "method_def" {
                if expressions.next().is_some() {
                    return None;
                }
                let mut method = Index::collect(&body).declarations.into_iter().next()?;
                if method.name != name
                    || method.class_method
                    || !parameters::accepts_call(self.doc, expr, &method)
                {
                    return None;
                }
                method.owner = owner.name.clone();
                Some(method)
            } else {
                None
            }
        };
        Some(Missing {
            hook,
            owner,
            body,
            arguments,
            definition,
        })
    }

    pub(super) fn missing_result(
        &self,
        expr: Node<'a>,
        target: &Receiver,
        name: &str,
        external: bool,
        depth: u8,
    ) -> Option<Receiver> {
        if depth >= 24 {
            return None;
        }
        let expansion = self.missing(expr, target, name, external)?;
        if let Some(method) = expansion.definition {
            return self.call_summary_result(
                &expansion.owner,
                &method,
                (expr, &Default::default()),
                depth,
            );
        }
        let lookup = |id: &str| {
            let (_, arg) = expansion.arguments.iter().find(|(key, _)| key == id)?;
            Some(self.hint_type(*arg))
        };
        self.analyze_fragment(expr, &expansion.body, expansion.owner, &lookup, depth)
    }

    // A hook explains a dynamic call, but its signature is not the call's
    // signature. Keep it out of rename, parameter hints and overload selection.
    pub(super) fn navigation_targets(
        &self,
        node: Node<'a>,
        byte: usize,
    ) -> Vec<(&str, &Declaration)> {
        let matches = self.narrow_overloads(node, self.targets(node, byte), 0);
        if !matches.is_empty()
            || node.kind() != "identifier"
            || named_key(node)
            || in_text(node)
            || node.is_missing()
            || !self.files.iter().any(|(_, index)| index.has_method_missing)
        {
            return matches;
        }
        let expr = node
            .parent()
            .filter(|p| p.child_by_field_name("method") == Some(node))
            .unwrap_or(node);
        let Some((target, name, external)) = self.dispatch(expr, 0) else {
            return matches;
        };
        let mut results: Vec<(&str, &Declaration)> = vec![];
        for arm in target.alternatives().unwrap_or_else(|| vec![target]) {
            let mut methods = self.lookup(&arm, &name, external);
            if methods.is_empty() {
                let Some(expansion) = self.missing(expr, &arm, &name, external) else {
                    return matches;
                };
                methods.push(expansion.hook);
            }
            for item in methods {
                if !results
                    .iter()
                    .any(|(_, d)| std::ptr::eq::<Declaration>(*d, item.1))
                {
                    results.push(item);
                }
            }
        }
        results
    }
}
