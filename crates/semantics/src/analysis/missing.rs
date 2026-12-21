//! Crystal gives method_missing a call on implicit self. Its arguments are
//! names of generated parameters, never the caller's source expressions.
use super::{Ctx, Declaration, Document, Node, Receiver, in_text, named_key, super_calls};
use crate::types::unions::UNKNOWN;
use crate::{index::Index, macros, parameters::Call};
use microlite_types::Limits;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TargetUse {
    Navigation,
    Candidates,
    CallEdge,
}

type Bindings<'a> = Vec<(String, Node<'a>)>;

pub(super) struct Missing<'a, 'b> {
    hook: (&'b str, &'b Declaration),
    owner: Receiver,
    body: Document,
    arguments: Bindings<'a>,
    definition: Option<Declaration>,
}

fn invocation<'a>(call: &Call<'a>, name: &str) -> Option<(String, Bindings<'a>)> {
    let mut bindings = vec![];
    let mut args = vec![];
    let mut named = 0;
    for arg in &call.args {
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
    let mut source = format!("{name}({})", args.join(", "));
    if let Some(block) = call.block {
        let count = if block.kind() == "block_argument" {
            1
        } else {
            block
                .child_by_field_name("params")
                .map_or(0, |p| p.named_child_count())
        };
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
    Some((source, bindings))
}

impl<'a> Ctx<'a> {
    pub(super) fn has_missing_hooks(&self) -> bool {
        *self.queries.missing_hooks.get_or_init(|| {
            self.program
                .files
                .iter()
                .any(|(_, index)| index.has_method_missing)
        })
    }

    pub(super) fn missing_hook(&self, owner: &Receiver) -> Option<(&str, &Declaration)> {
        for scope in self.lineage(owner) {
            let mut shadowed = false;
            for item @ (_, d) in self
                .owner_methods(scope, false, true)
                .filter(|(_, d)| d.name == "method_missing")
            {
                if d.macro_scope.is_some() && d.parameters.len() == 1 {
                    return Some(item);
                }
                shadowed |= d.macro_scope.is_none();
            }
            if shadowed {
                return None;
            }
        }
        None
    }

    pub(super) fn missing<'b>(
        &'b self,
        expr: Node<'a>,
        target: &Receiver,
        name: &str,
        external: bool,
        methods: &[(&str, &Declaration)],
        depth: u8,
    ) -> Option<Missing<'a, 'b>> {
        if target.class
            || name == "initialize"
            || super_calls::is_super(self.doc, expr)
            || Limits::expression(depth)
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
        if owner.class || owner.name.is_empty() || owner.name == UNKNOWN {
            return None;
        }
        let hook = self.missing_hook(&owner)?;
        if methods.iter().any(|(_, d)| self.viable(&call, d, depth))
            || (external
                && self
                    .lookup(&owner, name, false)
                    .iter()
                    .any(|(_, d)| !self.accessible(expr, d) && self.viable(&call, d, depth)))
        {
            return None;
        }
        self.charge_expansion(depth)?;
        let (invocation, arguments) = invocation(&call, name)?;
        let ctx = macros::Context {
            inputs: self.program.inputs.map(|view| view.at(hook.0)),
            owners: self.queries.names.program,
            files: &self.program.files,
            owner: &owner.name,
            target: self.program.target,
            uri: self.uri,
            before: self.expansion_site(expr),
        };
        let source = ctx
            .expand(
                self.doc,
                expr,
                macros::Invocation::Missing {
                    template: hook.1.macro_scope.as_ref()?.template.as_deref()?,
                    line: hook.1.range.start_line(),
                    invocation,
                },
            )?
            .source;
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
                method.set_owner(&owner.name);
                if method.name != name || method.class_method || !self.viable(&call, &method, depth)
                {
                    return None;
                }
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
        expansion: Missing<'a, '_>,
        depth: u8,
    ) -> Option<Receiver> {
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
        self.analyze_fragment(
            super::macros::Site::Call(expr),
            &expansion.body,
            expansion.owner,
            &lookup,
            depth,
            None,
        )
    }

    // A hook explains a dynamic call, but its signature is not the call's
    // signature. Keep it out of rename, parameter hints and overload selection.
    pub fn navigation_targets(&self, node: Node<'a>, byte: usize) -> Vec<(&str, &Declaration)> {
        self.targets_for(
            node,
            byte,
            if self.options.renaming {
                TargetUse::Candidates
            } else {
                TargetUse::Navigation
            },
        )
    }

    pub fn call_edges(&self, node: Node<'a>) -> Vec<(&str, &Declaration)> {
        self.targets_for(node, node.start_byte(), TargetUse::CallEdge)
    }

    pub fn candidate_targets(&self, node: Node<'a>, byte: usize) -> Vec<(&str, &Declaration)> {
        self.targets_for(node, byte, TargetUse::Candidates)
    }

    // Rank overloads independently for each receiver. A typed parameter on
    // one member of a union cannot outrank a method on a different member.
    fn targets_for(
        &self,
        node: Node<'a>,
        byte: usize,
        purpose: TargetUse,
    ) -> Vec<(&str, &Declaration)> {
        let navigation = purpose == TargetUse::Navigation;
        let select = |expr, targets| {
            let result = self.resolve_call(expr, targets, 0);
            let decision = &result.dispatch;
            if purpose == TargetUse::CallEdge
                && (decision.navigation_only || decision.incompatible || decision.uncovered)
            {
                vec![]
            } else {
                result.targets
            }
        };
        if let Some(targets) = self.macro_targets(node) {
            return select(node, targets);
        }
        if !matches!(node.kind(), "identifier" | "operator")
            || named_key(node)
            || in_text(node)
            || node.is_missing()
        {
            return select(node, self.targets(node, byte));
        }
        let expr = node
            .parent()
            .filter(|p| p.child_by_field_name("method") == Some(node))
            .unwrap_or(node);
        let Some((target, name, external)) = self.navigation_dispatch(expr) else {
            return vec![];
        };
        let resolve = |arm: &Receiver| {
            let methods = select(expr, self.call_targets(expr, arm, &name, external));
            if navigation
                && self.has_missing_hooks()
                && let Some(expansion) = self.missing(expr, arm, &name, external, &methods, 0)
            {
                return vec![expansion.hook];
            }
            methods
        };
        let Some(arms) = target.alternatives(&self.paths) else {
            return resolve(&target);
        };
        let mut results: Vec<(&str, &Declaration)> = vec![];
        let partial = target.name.has_unknown_arm();
        let mut missing = false;
        for arm in arms {
            let mut methods = resolve(&arm);
            // An inferred interface can mix shared implementations with
            // abstract requirements. Only the former have concrete targets.
            if partial {
                methods.retain(|(_, d)| !d.is_abstract());
            }
            // An open union may retain an arm from a guard we cannot
            // prove exits. Offer a single concrete destination, but never
            // use this evidence for rename, overloads or parameter hints.
            if methods.is_empty() {
                if !partial || !navigation {
                    return vec![];
                }
                missing = true;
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
        if missing && results.len() != 1 {
            return vec![];
        }
        results
    }
}
