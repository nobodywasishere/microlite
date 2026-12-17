//! A layout's yield belongs to the enclosing Crystal method. Keep only the
//! block's result and origin. Its private bindings stay in the calling file.
use super::{Ctx, Location, Node, Receiver, Snapshot, ancestors};
use crate::analysis::blocks;
use crate::document::Document;
use crate::parameters::Call;
use crate::types::unions;
use crate::world::templates::Yield;
use microlite_types::Limits;
use std::{
    cell::OnceCell,
    collections::{BTreeMap, BTreeSet, HashSet},
};

// Resolve membership once per template query, and only if it has a layout.
// The spelling index covers closed files. Dirty buffers replace their disk
// versions, including those that just added a first call.
pub(super) struct Callers<'a> {
    snapshot: &'a Snapshot<'a>,
    files: &'a crate::world::Scope<'a>,
    members: OnceCell<HashSet<&'a str>>,
}

impl<'a> Callers<'a> {
    pub fn new(snapshot: &'a Snapshot<'a>, files: &'a crate::world::Scope<'a>) -> Self {
        Self {
            snapshot,
            files,
            members: OnceCell::new(),
        }
    }

    fn visit(
        &self,
        layout: &Ctx,
        name: &str,
        mut inspect: impl FnMut(&Ctx) -> Option<()>,
    ) -> Option<()> {
        inspect(layout)?;
        let members = self
            .members
            .get_or_init(|| self.files.iter().map(|f| f.0).collect());
        let open = self.snapshot.open;
        let disk = self
            .snapshot
            .spellings
            .files(name)?
            .filter(|uri| !open.contains_key(*uri));
        let dirty = open
            .iter()
            .filter(|(_, f)| f.doc.text.contains(name))
            .map(|(uri, _)| uri.as_str());
        let candidates: BTreeSet<_> = disk
            .chain(dirty)
            .filter(|&uri| {
                uri != layout.uri && members.contains(uri) && !self.snapshot.is_template(uri)
            })
            .take(Limits::TEMPLATE_YIELDS + 1)
            .collect();
        if Limits::reached(
            "TEMPLATE_YIELDS",
            candidates.len() > Limits::TEMPLATE_YIELDS,
        ) {
            return None;
        }
        for uri in candidates {
            let mut complete = None;
            self.snapshot
                .with_caller(uri, layout.program.target, |doc| {
                    let caller = layout.nested(uri, doc);
                    complete = inspect(&caller);
                    layout.depend_on(&caller);
                });
            complete?;
        }
        Some(())
    }
}

// Used only to find template layout blocks for yield navigation.
fn layout_calls(doc: &Document) -> BTreeMap<&str, Vec<Node<'_>>> {
    let mut calls = BTreeMap::<_, Vec<_>>::new();
    let mut cursor = doc.tree.walk();
    loop {
        let node = cursor.node();
        if node.kind() == "call"
            && let Some(id) = node.child_by_field_name("method")
            && id.kind() == "identifier"
        {
            calls.entry(doc.source(id)).or_default().push(node);
        }
        if node.is_named() && !node.kind().starts_with("macro_") && cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return calls;
            }
        }
    }
}

impl<'a> Ctx<'a> {
    pub(super) fn layout_yield(&self, callers: &Callers, call: Node<'a>) -> Yield {
        let Some(method) = ancestors(call).find(|n| n.kind() == "method_def") else {
            return match self.hosts.as_slice() {
                [outer] => outer.yielded.clone(),
                _ => Yield::default(),
            };
        };
        let Some(param) = method.child_by_field_name("params").and_then(|params| {
            params
                .named_children(&mut params.walk())
                .find(|n| n.kind() == "block_param")
        }) else {
            return Yield::default();
        };
        let mut result = Yield {
            ty: self.block_output(method, param),
            ..Yield::default()
        };
        let Some(id) = method.child_by_field_name("name") else {
            return result;
        };
        let name = self.doc.source(id);
        let selection = self.doc.span(id);
        let mut values = unions::Results::new(&self.paths);
        let mut remaining = Limits::TEMPLATE_FLOW;
        let complete = callers.visit(self, name, |caller| {
            let calls = caller
                .queries
                .hint_calls
                .get_or_init(|| layout_calls(caller.doc));
            for &site in calls.get(name).into_iter().flatten() {
                let Some(call) = Call::from_expr(caller.doc, site) else {
                    continue;
                };
                let Some(block) = call.block.filter(|n| n.kind() == "block") else {
                    continue;
                };
                remaining = remaining.checked_sub(1).or_else(|| {
                    Limits::hit("TEMPLATE_FLOW");
                    None
                })?;
                // A subclass can inherit the layout or override it. Compare
                // the exact declaration after overload selection in the caller.
                let targets = caller.resolved_targets(call.method, call.method.start_byte(), false);
                let [(uri, d)] = targets.as_slice() else {
                    continue;
                };
                if *uri != self.uri || d.selection != selection || !caller.viable(&call, d, 0) {
                    continue;
                }
                result
                    .blocks
                    .push((caller.uri.to_owned(), caller.doc.span(block)));
                if result.ty.is_none() {
                    values.add_type(caller.layout_block_result(block))?;
                }
            }
            Some(())
        });
        if complete.is_none() {
            // A partial search cannot establish all possible blocks.
            result.blocks.clear();
        } else if result.ty.is_none() {
            result.ty = values.finish();
        }
        result
    }

    fn block_output(&self, method: Node<'a>, param: Node<'a>) -> Option<Receiver> {
        let ty = param
            .children_by_field_name("type", &mut param.walk())
            .find(Node::is_named)?;
        let output = if let Some(ret) = ty.child_by_field_name("return") {
            self.doc.source(ret)
        } else {
            let (_, result) = blocks::signature(self.doc.source(ty))?;
            if result.is_empty() {
                return None;
            }
            result
        };
        if output == unions::UNKNOWN
            || method.child_by_field_name("forall").is_some_and(|vars| {
                vars.named_children(&mut vars.walk()).any(|var| {
                    crate::analysis::forall::any_name(output, |word| word == self.doc.source(var))
                })
            })
        {
            return None;
        }
        Some(self.paths.member(&self.resolve_type(param, output)))
    }

    fn layout_block_result(&self, block: Node<'a>) -> Option<Receiver> {
        self.block_result(block).or_else(|| {
            // Standalone projects can lack the SDK. Only the built-in renderer
            // has a known String result when there is no declaration to inspect.
            let body = block.child_by_field_name("body")?;
            let expr = body.named_child(0)?;
            let recv = expr.child_by_field_name("receiver")?;
            let name = expr.child_by_field_name("method")?;
            (body.named_child_count() == 1
                && self.doc.source(name) == "render"
                && self.doc.source(recv).trim_start_matches("::") == "ECR"
                && self.resolve_type(recv, self.doc.source(recv)) == "ECR"
                && self.targets(name, name.start_byte()).is_empty())
            .then(|| self.paths.member("String"))
        })
    }

    pub(in crate::analysis) fn template_yield_type(&self, node: Node<'a>) -> Option<Receiver> {
        if !template_yield(node) {
            return None;
        }
        let mut values = unions::Results::new(&self.paths);
        for host in &self.hosts {
            values.add_type(host.yielded.ty.clone())?;
            if host.partial {
                values.add(unions::UNKNOWN, false)?;
            }
        }
        values.finish()
    }

    pub(in crate::analysis) fn template_yield_targets(&self, node: Node<'a>) -> Vec<Location> {
        let mut targets = vec![];
        if template_yield(node) {
            for host in &self.hosts {
                for (uri, block) in &host.yielded.blocks {
                    targets.push(Location::new(uri, *block));
                }
            }
        }
        targets
    }
}

fn template_yield(node: Node) -> bool {
    node.kind() == "yield"
        && !ancestors(node).any(|n| matches!(n.kind(), "method_def" | "macro_def" | "fun_def"))
}
