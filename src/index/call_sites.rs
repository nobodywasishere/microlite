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
}

// Keep calls on self separate from other sends with this spelling. A
// common public method elsewhere must not exhaust a private helper's budget.
pub(crate) fn local_key(owner: &str, name: &str) -> String {
    format!("{owner}#{name}")
}

impl Index {
    pub(super) fn collect_calls(&mut self, doc: &Document, method: Node, caller: usize) {
        let decl = &self.declarations[caller];
        let text = doc.source(method);
        if ((decl.class_method || decl.owner.is_empty()) && !text.contains('.'))
            || !(text.contains('@')
                || text.contains(".new")
                || decl.parameters.iter().any(|p| p.ty.is_some()))
        {
            return;
        }
        // Rescue and ensure are siblings of the method's body.
        let mut cursor = method.walk();
        loop {
            let node = cursor.node();
            if node.kind() == "call"
                && let Some((name, site)) = site(doc, method, node, decl, caller)
            {
                let key = if site.receiver == Summary::Receiver {
                    local_key(&decl.owner, name).into()
                } else {
                    name.into()
                };
                let entries = self.call_sites.entry(key).or_default();
                // Keep an overflow marker so a query won't infer from a prefix.
                if entries.len() <= 64 {
                    entries.push(site);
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
                    return;
                }
            }
        }
    }
}

fn site<'a>(
    doc: &'a Document,
    method: Node,
    call: Node,
    decl: &Declaration,
    caller: usize,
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
    let value = |expr: Node| match expr.kind() {
        "instance_var" if !decl.class_method => returns::collect(doc, method, expr),
        "identifier" if !decl.parameters.is_empty() && !decl.signature.contains("forall") => {
            let arg @ Summary::Argument { index, .. } = summarize_expr(doc, method, expr)? else {
                return None;
            };
            decl.parameters.get(index)?.ty.as_ref()?;
            let writes = doc.writes_before(method, expr, &mut 64)?;
            (writes.as_slice() == [None]).then_some(arg)
        }
        "call"
            if doc.source(expr.child_by_field_name("method")?) == "new"
                && expr.child_by_field_name("receiver")?.kind() == "constant" =>
        {
            summarize_expr(doc, method, expr)
        }
        _ => None,
    };
    let receiver = match call.child_by_field_name("receiver") {
        Some(recv) if recv.kind() != "self" => value(recv)?,
        _ => {
            // A block may be invoked with a different implicit receiver.
            // Also exclude ::calls, class methods and calls in defaults.
            if decl.class_method
                || decl.owner.is_empty()
                || decl.generated
                || id.prev_sibling().is_some_and(|n| n.kind() == "::")
            {
                return None;
            }
            let scope = crate::analysis::ancestors(call).take(64).find(|n| {
                matches!(
                    n.kind(),
                    "block" | "proc" | "param" | "annotation" | "fun_def" | "method_def"
                )
            })?;
            if scope != method {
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
        values.push(
            value(arg)
                .or_else(|| literal_summary(doc, arg, 0).map(Summary::Named))
                .unwrap_or(Summary::Unknown),
        );
    }
    if values.iter().all(|v| *v == Summary::Unknown) {
        return None;
    }
    Some((
        doc.source(id),
        Site {
            caller,
            receiver,
            args: values.into_boxed_slice(),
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
    assert_eq!(calls.len(), 3, "{}", doc.tree.root_node().to_sexp());
    assert_eq!(index.declarations[calls[0].caller].owner, "Feed");
    assert!(matches!(
        calls[0].receiver,
        Summary::Argument { index: 0, .. }
    ));
    assert!(matches!(
        calls[0].args[0],
        Summary::Argument { index: 1, .. }
    ));
    assert!(
        matches!(calls[1].receiver, Summary::ClassCall{ref owner, ..} if owner == "Other::Sink")
    );
    assert!(matches!(calls[2].receiver, Summary::Paths(_)));
}
