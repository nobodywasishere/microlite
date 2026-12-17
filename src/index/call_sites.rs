//! A narrow set of calls can supply useful argument evidence without
//! retaining syntax trees or resolving other methods' parameters recursively.
use super::{
    Declaration, Document, Index, Node, Summary, literal_summary, returns, summarize_expr,
};

#[derive(Clone)]
pub(crate) struct Site {
    pub caller: usize,
    pub receiver: Summary,
    pub args: Box<[Summary]>,
    pub block: Option<Box<EnclosingBlock>>,
}

// A bare call inside a block needs proof that the block keeps self.
// Record which arguments reference block parameters instead of outer locals.
#[derive(Clone)]
pub(crate) struct EnclosingBlock {
    pub receiver: Summary,
    pub method: Box<str>,
    pub count: usize,
    pub inputs: Vec<(usize, usize)>,
}

// Keep calls on self separate from other sends with this spelling. A
// common public method elsewhere must not exhaust a private helper's budget.
pub(crate) fn local_key(owner: &str, class: bool, name: &str) -> String {
    let separator = if class { "." } else { "#" };
    format!("{name}{separator}{owner}")
}

impl Index {
    // Keep owners grouped under the called name so inherited helpers can
    // find their callers without enumerating every subtype in the program.
    pub(crate) fn self_calls<'a>(
        &'a self,
        prefix: &str,
    ) -> impl Iterator<Item = (&'a str, &'a [Site])> {
        use std::ops::Bound::{Included, Unbounded};
        self.call_sites
            .range::<str, _>((Included(prefix), Unbounded))
            .map_while(move |(key, sites)| Some((key.strip_prefix(prefix)?, sites.as_slice())))
    }

    pub(super) fn collect_calls(&mut self, doc: &Document, method: Node, caller: usize) {
        let decl = &self.declarations[caller];
        if decl.owner.is_empty() && !doc.source(method).contains('.') {
            return;
        }
        // Rescue and ensure are siblings of the method's body.
        let mut plain_yield = decl.yields && !method.has_error();
        // A typed argument that is never rebound needs no per-call flow
        // scan, even in a very long method. Check the whole body first:
        // a write later in a loop can reach an earlier call on the next lap.
        let mut stable: Vec<_> = decl
            .parameters
            .iter()
            .filter(|p| p.ty.is_some() && !method.has_error())
            .take(16)
            .map(|p| p.name.as_str())
            .collect();
        let mut calls = Vec::new();
        let mut cursor = method.walk();
        'walk: loop {
            let node = cursor.node();
            // 'with ... yield' can change the receiver of a bare call.
            if node.kind() == "yield" && node.child_by_field_name("with").is_some() {
                plain_yield = false;
            }
            if node.kind() == "call" {
                calls.push(node);
            }
            if !stable.is_empty() {
                let mut forget = |id: Node| stable.retain(|name| *name != doc.source(id));
                match node.kind() {
                    "assign" | "op_assign" => {
                        for id in node.children_by_field_name("lhs", &mut node.walk()) {
                            forget(if id.kind() == "splat" {
                                id.named_child(0).unwrap_or(id)
                            } else {
                                id
                            });
                        }
                    }
                    "out" | "rescue" | "type_declaration" => {
                        if let Some(id) = node.named_child(0) {
                            forget(id);
                        }
                    }
                    "param" | "splat_param" | "block_body_param"
                        if node.parent() != method.child_by_field_name("params") =>
                    {
                        if let Some(id) = node.child_by_field_name("name") {
                            forget(id);
                        }
                    }
                    _ => {}
                }
            }
            if node.is_named()
                && (node == method
                    || node.kind() != "method_def" && !node.kind().starts_with("macro_"))
                && cursor.goto_first_child()
            {
                continue;
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    break 'walk;
                }
            }
        }
        for node in calls {
            if let Some((name, site)) = site(doc, method, node, decl, caller, &stable) {
                let key = if site.receiver == Summary::Receiver {
                    local_key(&decl.owner, decl.class_method, name).into()
                } else {
                    name.into()
                };
                let entries = self.call_sites.entry(key).or_default();
                // Keep an overflow marker so a query won't infer from a prefix.
                if entries.len() <= 64 {
                    entries.push(site);
                }
            }
        }
        self.declarations[caller].plain_yield = plain_yield;
    }
}

fn scopes(node: Node) -> impl Iterator<Item = Node> {
    crate::analysis::ancestors(node).take(64).filter(|n| {
        matches!(
            n.kind(),
            "block" | "proc" | "param" | "annotation" | "fun_def" | "method_def"
        )
    })
}

fn value(
    doc: &Document,
    method: Node,
    decl: &Declaration,
    expr: Node,
    block: Option<Node>,
    stable: &[&str],
) -> Option<Summary> {
    match expr.kind() {
        "instance_var" if !decl.class_method => returns::collect(doc, method, expr),
        "identifier" if !decl.signature.contains("forall") => {
            let writes = if stable.contains(&doc.source(expr)) {
                vec![None]
            } else {
                doc.writes_before(method, expr, &mut 64)?
            };
            match writes.as_slice() {
                [None] => {
                    let arg @ Summary::Argument { index, .. } = summarize_expr(doc, method, expr)?
                    else {
                        return None;
                    };
                    decl.parameters.get(index)?.ty.as_ref()?;
                    Some(arg)
                }
                [Some(id)] => {
                    // Follow just the initializer that reaches this call.
                    // An implicit getter is resolved in the caller's scope.
                    let write = id.parent()?;
                    if write.kind() != "assign" || write.named_child_count() != 2 {
                        return None;
                    }
                    let rhs = write.child_by_field_name("rhs")?;
                    match rhs.kind() {
                        "identifier" if doc.source(rhs) != doc.source(*id) => {
                            // Even an explicit send can take an argument
                            // computed under `with ... yield`. Only a block
                            // checked by self_argument may preserve self.
                            let scope = scopes(rhs).next()?;
                            if scope != method && Some(scope) != block {
                                return None;
                            }
                            returns::collect(doc, method, rhs)
                        }
                        "instance_var" if !decl.class_method => returns::collect(doc, method, rhs),
                        "call" if rhs.child_by_field_name("receiver")?.kind() == "constant" => {
                            summarize_expr(doc, method, rhs)
                        }
                        _ => literal_summary(doc, rhs, 0).map(Summary::Named),
                    }
                }
                _ => None,
            }
        }
        "call"
            if doc.source(expr.child_by_field_name("method")?) == "new"
                && expr.child_by_field_name("receiver")?.kind() == "constant" =>
        {
            summarize_expr(doc, method, expr)
        }
        _ => None,
    }
}

fn enclosing_block<'a>(
    doc: &'a Document,
    method: Node,
    decl: &Declaration,
    scope: Node,
    stable: &[&str],
) -> Option<(Box<EnclosingBlock>, Vec<&'a str>)> {
    let mut params = Vec::new();
    let outer = scope.parent()?;
    let id = outer.child_by_field_name("method")?;
    if outer.kind() != "call"
        || id.kind() != "identifier"
        || id.prev_sibling().is_some_and(|n| n.kind() == "::")
        || outer
            .child_by_field_name("arguments")
            .is_some_and(|a| a.named_child_count() > 0)
    {
        return None;
    }
    let recv = match outer.child_by_field_name("receiver") {
        Some(recv) if recv.kind() != "self" => value(doc, method, decl, recv, None, stable)?,
        _ => Summary::Receiver,
    };
    if let Some(list) = scope.child_by_field_name("params") {
        for param in list
            .named_children(&mut list.walk())
            .filter(|n| !n.is_extra())
        {
            if params.len() >= 8 || !matches!(param.kind(), "param" | "block_body_param") {
                return None;
            }
            params.push(doc.source(param.child_by_field_name("name")?));
        }
    }

    Some((
        Box::new(EnclosingBlock {
            receiver: recv,
            method: doc.source(id).into(),
            count: params.len(),
            inputs: vec![],
        }),
        params,
    ))
}

fn site<'a>(
    doc: &'a Document,
    method: Node,
    call: Node,
    decl: &Declaration,
    caller: usize,
    stable: &[&str],
) -> Option<(&'a str, Site)> {
    let args = call.child_by_field_name("arguments")?;
    if call.byte_range().len() > 4096
        || call.has_error()
        || call.child_by_field_name("block").is_some()
        || !(1..=8).contains(&args.named_child_count())
    {
        return None;
    }
    let id = call.child_by_field_name("method")?;
    if id.kind() != "identifier" || id.byte_range().len() > 128 {
        return None;
    }
    let mut enclosing = None;
    let mut params = Vec::new();
    let receiver = match call.child_by_field_name("receiver") {
        Some(recv) if recv.kind() != "self" => value(doc, method, decl, recv, None, stable)?,
        _ => {
            // A block may be invoked with a different implicit receiver.
            // Also exclude ::calls and calls in defaults.
            if decl.owner.is_empty()
                || decl.generated
                || id.prev_sibling().is_some_and(|n| n.kind() == "::")
            {
                return None;
            }
            let mut scopes = scopes(call);
            let scope = scopes.next()?;
            if scope.kind() == "block" && scopes.next()? == method {
                let (block, names) = enclosing_block(doc, method, decl, scope, stable)?;
                params = names;
                enclosing = Some((scope, block));
            } else if scope != method {
                return None;
            }
            Summary::Receiver
        }
    };
    let mut values = Vec::new();
    for arg in args
        .named_children(&mut args.walk())
        .filter(|n| !n.is_extra())
    {
        if matches!(
            arg.kind(),
            "named_expr" | "block_argument" | "splat" | "double_splat"
        ) {
            return None;
        }
        if let Some((scope, block)) = &mut enclosing
            && arg.kind() == "identifier"
            && let Some(pos) = params.iter().position(|p| *p == doc.source(arg))
        {
            let body = scope.child_by_field_name("body")?;
            if doc.writes_before(body, arg, &mut 64)?.as_slice() == [None] {
                block.inputs.push((values.len(), pos));
            }
            values.push(Summary::Unknown);
            continue;
        }
        let block = enclosing.as_ref().map(|(scope, _)| *scope);
        values.push(
            value(doc, method, decl, arg, block, stable)
                .or_else(|| literal_summary(doc, arg, 0).map(Summary::Named))
                .unwrap_or(Summary::Unknown),
        );
    }
    // Count eligible sites even when local flow analysis ran out of
    // budget. Otherwise a long method can silently export just a prefix.
    Some((
        doc.source(id),
        Site {
            caller,
            receiver,
            args: values.into_boxed_slice(),
            block: enclosing.map(|(_, block)| block),
        },
    ))
}

#[test]
fn call_sites_keep_only_positional_evidence_including_exception_handlers() {
    let doc = Document::new(
        &mut crate::parser(),
        r#"
class Feed
  def send(to sink : Sink, payload : Payload)
    sink.write(payload)
    sink.write(*args)
    sink.write(payload, &callback)
    sink.write(data: payload)
    sink.write(payload) { false }
    sink = next_sink
    sink.write(payload)
    Other::Sink.new(1).write(@data)
  ensure
    @output.write(@data)
  end
end"#
            .into(),
        1,
    );
    let index = Index::collect(&doc);
    let calls = &index.call_sites["write"];
    assert_eq!(calls.len(), 4, "{}", doc.tree.root_node().to_sexp());
    assert_eq!(index.declarations[calls[0].caller].owner, "Feed");
    assert!(matches!(
        calls[0].receiver,
        Summary::Argument { index: 0, .. }
    ));
    assert!(matches!(
        calls[0].args[0],
        Summary::Argument { index: 1, .. }
    ));
    // The second send targets the getter's result, no longer parameter 0.
    assert_eq!(
        calls[1].receiver,
        Summary::Paths(Box::new([returns::Exit {
            source: returns::Source::Member("next_sink".into()),
            discard_nil: false,
        }]))
    );
    assert_eq!(calls[1].args, calls[0].args);
    assert!(
        matches!(calls[2].receiver, Summary::ClassCall{ref owner, ..} if owner == "Other::Sink")
    );
    assert!(matches!(calls[3].receiver, Summary::Paths(_)));
}
