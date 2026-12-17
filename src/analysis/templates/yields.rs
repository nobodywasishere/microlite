//! A layout's yield belongs to the enclosing Crystal method. Keep only the
//! block's result and origin. Its private bindings stay in the calling file.
use super::{Analysis, Node, Receiver, Span, ancestors};
use crate::analysis::{blocks, hint_params, unions};
use crate::parameters::Call;
use serde_json::{Value, json};

#[derive(Clone, Default)]
pub(crate) struct Yield {
    ty: Option<Receiver>,
    uri: String,
    blocks: Vec<Span>,
}

impl<'a> Analysis<'a> {
    pub(super) fn layout_yield(&self, call: Node<'a>) -> Yield {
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
        let calls = self.hint_calls.get_or_init(|| hint_params::calls(self.doc));
        let Some(calls) = calls
            .get(self.doc.source(id))
            .filter(|sites| sites.len() <= 64)
        else {
            return result;
        };

        // Compare the resolved declaration, not the spelling or lexical owner.
        // A subclass can inherit the layout or supply an override of its own.
        let selection = self.doc.span(id);
        let mut values = unions::Results::default();
        for &site in calls {
            let Some(call) = Call::from_expr(self.doc, site) else {
                continue;
            };
            let Some(block) = call.block.filter(|n| n.kind() == "block") else {
                continue;
            };
            let targets = self.resolved_targets(call.method, call.method.start_byte(), false);
            let [(uri, d)] = targets.as_slice() else {
                continue;
            };
            if *uri != self.uri || d.selection != selection || !call.viable(self, d, 0) {
                continue;
            }
            result.blocks.push(self.doc.span(block));
            if result.ty.is_none() && values.add_type(self.layout_block_result(block)).is_none() {
                return Yield::default();
            }
        }
        if !result.blocks.is_empty() {
            result.uri = self.uri.to_owned();
            result.ty = result.ty.or_else(|| values.finish());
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
            let args = self
                .doc
                .source(ty)
                .strip_prefix("Proc(")?
                .strip_suffix(')')?;
            *blocks::types(args)?.last()?
        };
        if output == unions::UNKNOWN
            || method.child_by_field_name("forall").is_some_and(|vars| {
                vars.named_children(&mut vars.walk()).any(|var| {
                    output
                        .split(crate::analysis::forall::separator)
                        .any(|word| word == self.doc.source(var))
                })
            })
        {
            return None;
        }
        Some(Receiver::from_member(&self.resolve_type(param, output)))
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
            .then(|| Receiver::from_member("String"))
        })
    }

    pub(in crate::analysis) fn template_yield_type(&self, node: Node<'a>) -> Option<Receiver> {
        if !template_yield(node) {
            return None;
        }
        let mut values = unions::Results::default();
        for host in &self.hosts {
            values.add_type(host.yielded.ty.clone())?;
            if host.partial {
                values.add(unions::UNKNOWN, false)?;
            }
        }
        values.finish()
    }

    pub(in crate::analysis) fn template_yield_targets(&self, node: Node<'a>) -> Vec<Value> {
        let mut targets = vec![];
        if template_yield(node) {
            for host in &self.hosts {
                for block in &host.yielded.blocks {
                    targets.push(json!({"uri": host.yielded.uri, "range": block.json()}));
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
