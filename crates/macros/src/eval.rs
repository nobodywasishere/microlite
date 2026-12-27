//! Evaluate Crystal macro syntax. An unsupported operation propagates None
//! to the expansion boundary. In particular it cannot select an else arm.
use super::{CompilerTarget, Document, Eval, Node, Value, rows};
use Value::*;
use microlite_index::DeclarationKind;

fn read_argument<'a>(doc: &Document, call: Node<'a>, name: &str) -> Option<Node<'a>> {
    if call.kind() != "call"
        || call.child_by_field_name("receiver").is_some()
        || call.child_by_field_name("block").is_some()
        || doc.source(call.child_by_field_name("method")?) != name
    {
        return None;
    }
    let args = call.child_by_field_name("arguments")?;
    let mut cursor = args.walk();
    let mut args = args.named_children(&mut cursor).filter(|n| !n.is_extra());
    let path = args.next()?;
    args.next().is_none().then_some(path)
}

pub(super) fn read_splice<'a>(doc: &Document, expr: Node<'a>) -> Option<Node<'a>> {
    if expr.kind() != "call"
        || doc.source(expr.child_by_field_name("method")?) != "id"
        || expr.child_by_field_name("arguments").is_some()
        || expr.child_by_field_name("block").is_some()
    {
        return None;
    }
    read_argument(doc, expr.child_by_field_name("receiver")?, "read_file")
}

// Magic constants in default arguments point at the call. Within the
// macro body they refer to its own source file.
pub(super) fn location(uri: &str, word: &str) -> Option<Value> {
    let path = percent_encoding::percent_decode_str(uri.strip_prefix("file://")?)
        .decode_utf8()
        .ok()?;
    let path = path.as_ref();
    Some(Str(match word {
        "__DIR__" => path.rsplit_once('/')?.0,
        "__FILE__" => path,
        _ => return None,
    }
    .to_owned()))
}

// Literal data can be larger than a generated program. Identify a bare
// read by its value before quoting or reparsing any of the file contents.
pub fn file_type(ctx: &super::Context, doc: &Document, node: Node) -> Option<&'static str> {
    if node.kind() != "macro_expression" {
        return None;
    }
    let call = node.named_child(0)?;
    if call.kind() != "call"
        || call.child_by_field_name("receiver").is_some()
        || !matches!(
            doc.source(call.child_by_field_name("method")?),
            "read_file" | "read_file?" | "file_exists?"
        )
    {
        return None;
    }
    match Eval::new(ctx, doc, node).call_value(doc, call, super::DEPTH)? {
        Str(_) => Some("String"),
        Bool(_) => Some("Bool"),
        Nil => Some("Nil"),
        _ => None,
    }
}

impl Eval<'_> {
    // read_file? returns a string or nil. An indexed path can tell us its
    // truthiness in a guard, but cannot synthesize a value for other uses.
    pub(super) fn condition(&mut self, doc: &Document, cond: Node, depth: usize) -> Option<bool> {
        if let Some(indexed) = self.indexed
            && let Some(path) = read_argument(doc, cond, "read_file?")
        {
            let Str(path) = self.eval(doc, path, depth)?.without_doc() else {
                return None;
            };
            return Some(indexed(&path));
        }
        Some(self.eval(doc, cond, depth)?.truthy())
    }

    pub(super) fn eval(&mut self, doc: &Document, node: Node, depth: usize) -> Option<Value> {
        let depth = self.tick(depth)?;
        let word = doc.source(node);
        let value = match node.kind() {
            "expressions" | "then" | "else" => {
                let mut last = Nop;
                for child in node
                    .named_children(&mut node.walk())
                    .filter(|n| !n.is_extra())
                {
                    last = self.eval(doc, child, depth)?;
                }
                last
            }
            "pseudo_constant" if word == "__LINE__" => {
                Int((self.definition_line + node.start_position().row + 1) as i64)
            }
            "pseudo_constant" => location(self.ctx.inputs?.origin, word)?,
            "identifier" => self.vars.get(word)?.clone(),
            "constant" | "generic_instance_type" => self.resolve(word, false, depth)?,
            "instance_var" => match word {
                "@top_level" => Type("::".into()),
                "@type" => {
                    let receiver = self
                        .types
                        .as_ref()
                        .map_or(self.ctx.owner, |t| t.receiver.as_str());
                    Type(if receiver.is_empty() { "::" } else { receiver }.into())
                }
                "@caller" if self.call.kind().starts_with("macro_") => Nil,
                "@caller" => Array(vec![Ast(
                    "Call".into(),
                    self.caller.source(self.call).into(),
                )]),
                "@def" => self.current_def()?,
                _ => return None,
            },
            "assign" | "op_assign" => {
                let lhs = node.child_by_field_name("lhs")?;
                let names: Vec<_> = node
                    .children_by_field_name("lhs", &mut node.walk())
                    .collect();
                if names.len() > 1 {
                    let rhs = node.child_by_field_name("rhs")?;
                    if node.children_by_field_name("rhs", &mut node.walk()).count() != 1
                        || names
                            .iter()
                            .any(|n| !matches!(n.kind(), "identifier" | "underscore"))
                    {
                        return None;
                    }
                    let value = self.eval(doc, rhs, depth)?;
                    let (Tuple(items) | Array(items)) = &value else {
                        return None;
                    };
                    if items.len() != names.len() {
                        return None;
                    }
                    for (name, item) in names.iter().zip(items) {
                        if name.kind() != "underscore" {
                            self.vars.insert(doc.source(*name).into(), item.clone());
                        }
                    }
                    return Some(value);
                }
                if lhs.kind() == "index_call" && node.kind() == "assign" {
                    let target = lhs
                        .child_by_field_name("receiver")
                        .filter(|t| t.kind() == "identifier")?;
                    let args = lhs
                        .child_by_field_name("arguments")
                        .filter(|n| n.named_child_count() == 1)?;
                    let key = self.eval(doc, args.named_child(0)?, depth)?;
                    let value = self.eval(doc, node.child_by_field_name("rhs")?, depth)?;
                    let mut target = self.vars.get_mut(doc.source(target))?;
                    if let Typed(items, _) | NamedCollection(items, _) = target {
                        target = items;
                    }
                    match target {
                        Pairs(entries, named) => {
                            let entries = std::sync::Arc::make_mut(entries);
                            let key = if *named {
                                match key {
                                    Symbol(s) | Id(s) | Str(s) => Id(s),
                                    _ => return None,
                                }
                            } else {
                                key
                            };
                            if let Some((_, old)) = entries.iter_mut().find(|(k, _)| *k == key) {
                                *old = value.clone();
                            } else {
                                entries.push((key, value.clone()));
                            }
                        }
                        Array(items) | Tuple(items) => {
                            let Int(i) = key else {
                                return None;
                            };
                            let i = if i < 0 { items.len() as i64 + i } else { i };
                            *items.get_mut(usize::try_from(i).ok()?)? = value.clone();
                        }
                        _ => return None,
                    }
                    return Some(value);
                }
                if !matches!(lhs.kind(), "identifier" | "underscore") {
                    return None;
                }
                let name = doc.source(lhs);
                let rhs = node.child_by_field_name("rhs")?;
                let v = if node.kind() == "op_assign" {
                    let op = node
                        .named_children(&mut node.walk())
                        .find(|n| n.kind() == "operator")?;
                    let op = doc.source(op).strip_suffix('=')?;
                    let prev = self.vars.get(name)?.clone();
                    if matches!(op, "||" | "&&") {
                        if prev.truthy() == (op == "&&") {
                            self.eval(doc, rhs, depth)?
                        } else {
                            prev
                        }
                    } else {
                        prev.intrinsic(op, &[self.eval(doc, rhs, depth)?])?
                    }
                } else {
                    self.eval(doc, rhs, depth)?
                };
                if name != "_" {
                    self.vars.insert(name.to_owned(), v.clone());
                }
                v
            }
            "not" => {
                let expr = node
                    .named_children(&mut node.walk())
                    .find(|n| !n.is_extra() && n.kind() != "operator")?;
                Bool(!self.eval(doc, expr, depth)?.truthy())
            }
            "and" | "or" => {
                let mut cursor = node.walk();
                let mut parts = node
                    .named_children(&mut cursor)
                    .filter(|n| !n.is_extra() && n.kind() != "operator");
                let first = self.eval(doc, parts.next()?, depth)?;
                if first.truthy() == (node.kind() == "and") {
                    self.eval(doc, parts.next()?, depth)?
                } else {
                    first
                }
            }
            "if" | "elsif" | "unless" | "conditional" | "modifier_if" | "modifier_unless" => {
                let yes = self.condition(doc, node.child_by_field_name("cond")?, depth)?;
                let arm = if yes != matches!(node.kind(), "unless" | "modifier_unless") {
                    "then"
                } else {
                    "else"
                };
                if let Some(child) = node.child_by_field_name(arm) {
                    self.eval(doc, child, depth)?
                } else {
                    Nop
                }
            }
            "call" | "index_call" | "implicit_object_call" => self.call_value(doc, node, depth)?,
            "array" | "tuple" | "hash" | "named_tuple" | "chained_string" | "array_like"
            | "hash_like" => Value::literal(doc, node, |part| self.eval(doc, part, depth))?,
            "range" => {
                // A range is also valid as a slice or an interpolated AST node.
                // Only iteration and to_a should enumerate its elements.
                let mut endpoint = |field| match node.child_by_field_name(field) {
                    None => Some(String::new()),
                    Some(n) => {
                        let value = self.eval(doc, n, depth)?.without_doc();
                        match value {
                            Int(_) | Nil | Nop => value.render(),
                            Ast(ref class, _) if class == "CharLiteral" => value.render(),
                            _ => None,
                        }
                    }
                };
                let op = doc.source(node.child_by_field_name("operator")?);
                Ast(
                    "RangeLiteral".into(),
                    format!("{}{op}{}", endpoint("begin")?, endpoint("end")?),
                )
            }
            "string" if word.contains("#{") => {
                let mut s = String::new();
                for part in node.named_children(&mut node.walk()) {
                    match part.kind() {
                        "literal_content" => s.push_str(doc.source(part)),
                        "escape_sequence" => s.push(super::value::escape(doc.source(part))?),
                        "interpolation" if part.named_child_count() == 1 => {
                            let expr = part.named_child(0)?;
                            let value = self.eval(doc, expr, depth)?;
                            // Literal segments (including expanded magic constants)
                            // are already strings. Macro variables render as syntax.
                            match value {
                                Str(raw)
                                    if expr.kind() == "pseudo_constant"
                                        || expr.kind() == "string"
                                            && !expr
                                                .named_children(&mut expr.walk())
                                                .any(|c| c.kind() == "interpolation") =>
                                {
                                    s.push_str(&raw)
                                }
                                _ => s.push_str(&self.ctx.render(&value)?),
                            }
                        }
                        _ => return None,
                    }
                    if s.len() > self.remaining {
                        return None;
                    }
                }
                Str(s)
            }
            "splat" | "double_splat" => self
                .eval(doc, node.named_child(0)?, depth)?
                .intrinsic(node.kind(), &[])?,
            "yield" => self.yield_value(doc, node, depth)?,
            "sizeof" | "alignof" => {
                let ty = doc.source(node.named_child(0)?);
                let (size, align) = self.ctx.layout(ty, depth)?;
                Int(if node.kind() == "sizeof" { size } else { align } as i64)
            }
            "integer" | "float" | "true" | "false" | "boolean" | "nil" | "char" | "symbol"
            | "string" | "regex" => Value::syntax(doc, node)?,
            _ => return None,
        };
        value.charge(&mut self.remaining, super::DEPTH)?;
        Some(value)
    }

    fn current_def(&self) -> Option<Value> {
        let Some(def) = crate::syntax::ancestors(self.call).find(|n| n.kind() == "method_def")
        else {
            return Some(Nil);
        };
        let id = def.child_by_field_name("name")?;
        let (f, (_, index)) = self
            .ctx
            .files
            .iter()
            .enumerate()
            .find(|(_, (uri, _))| *uri == self.ctx.uri)?;
        let span = self.caller.span(id);
        let i = index.declarations.iter().position(|d| {
            d.kind == DeclarationKind::Method
                && d.name == self.caller.source(id)
                && d.selection == span
        })?;
        Some(Method(f, i))
    }

    // Crystal looks up the type syntax in the macro AST hierarchy. A path
    // never refers to a project constant here. T? adds ::Nil, which is not
    // an AST class (the literal node is named NilLiteral).
    fn matches_type(
        &mut self,
        doc: &Document,
        value: &Value,
        ty: Node,
        depth: usize,
    ) -> Option<bool> {
        let depth = self.tick(depth)?;
        match ty.kind() {
            "constant" if ty.named_child_count() == 0 => Some(value.is_a(doc.source(ty))),
            "union_type" | "nilable_type" | "nilable_constant" => {
                let mut matched = false;
                for part in ty.named_children(&mut ty.walk()).filter(|n| !n.is_extra()) {
                    matched |= self.matches_type(doc, value, part, depth)?;
                }
                Some(matched)
            }
            _ => None,
        }
    }

    fn call_value(&mut self, doc: &Document, node: Node, depth: usize) -> Option<Value> {
        // &.[:key] is wrapped in an implicit call with an index_call child.
        if node.kind() == "implicit_object_call" && node.child_by_field_name("method").is_none() {
            return self.call_value(doc, node.named_child(0)?, depth);
        }
        let object = node.child_by_field_name("receiver");
        let name = match node.kind() {
            "index_call" if doc.source(node).ends_with('?') => "[]?",
            "index_call" => "[]",
            _ => doc
                .source(node.child_by_field_name("method")?)
                .trim_start_matches('.')
                .trim_start(),
        };
        let receiver = match object {
            Some(obj) => Some(self.eval(doc, obj, depth)?),
            None if node.kind() == "implicit_object_call" || node.kind() == "index_call" => {
                Some(self.vars.get("&")?.clone())
            }
            None => None,
        };
        if name == "is_a?" {
            let list = node.child_by_field_name("arguments")?;
            let mut cursor = list.walk();
            let mut types = list.named_children(&mut cursor).filter(|n| !n.is_extra());
            let ty = types.next()?;
            if types.next().is_some() || node.child_by_field_name("block").is_some() {
                return None;
            }
            return self
                .matches_type(doc, receiver.as_ref()?, ty, depth)
                .map(Bool);
        }
        // Appending to an array preserves the syntax node itself, including
        // any comment. Other operations compare only the argument's value.
        let mutating = matches!(
            (receiver.as_ref().map(Value::class_name), name),
            (
                Some("ArrayLiteral" | "TupleLiteral"),
                "<<" | "push" | "unshift"
            ) | (Some("ArrayLiteral" | "HashLiteral"), "clear")
        );
        let mut block = node.child_by_field_name("block");
        let mut args = Vec::new();
        if let Some(list) = node.child_by_field_name("arguments") {
            for arg in list
                .named_children(&mut list.walk())
                .filter(|n| !n.is_extra())
            {
                match arg.kind() {
                    "block_argument" if block.is_none() => block = Some(arg.named_child(0)?),
                    "named_expr"
                        if matches!(
                            (name, doc.source(arg.named_child(0)?)),
                            ("name" | "stringify", "generic_args") | ("camelcase", "lower")
                        ) =>
                    {
                        args.push(self.eval(doc, arg.named_child(1)?, depth)?)
                    }
                    _ => {
                        let value = self.eval(doc, arg, depth)?;
                        args.push(if mutating { value } else { value.without_doc() });
                    }
                }
            }
        }
        let Some(recv) = receiver else {
            if name == "run" && block.is_none() && !self.ctx.files.is_empty() {
                let (generator, rest) = args.split_first()?;
                let argv = rest.iter().map(Value::id).collect::<Option<Vec<_>>>()?;
                let inputs = self.ctx.inputs?;
                let uri = inputs.generator(&generator.id()?)?;
                if inputs.ecr(&uri) {
                    let [filename, buffer] = argv.as_slice() else {
                        return None;
                    };
                    if self.indexed.is_some() {
                        // A transformed result needn't embed the template at all.
                        if node.parent()?.kind() != "macro_expression" {
                            return None;
                        }
                        self.effects
                            .renders
                            .push((self.output.len(), filename.clone()));
                        return Some(Nil);
                    }
                    let Str(text) = inputs.read(self.ctx.uri, "read_file", filename)? else {
                        return None;
                    };
                    return super::ecr::process_string(&text, filename, buffer).map(Id);
                }
                // Speculative template tracing cannot authorize an execution.
                if self.indexed.is_some() {
                    let filename = super::Inputs::jbuilder(&uri, &argv)?;
                    if node.parent()?.kind() != "macro_expression" {
                        return None;
                    }
                    self.effects
                        .renders
                        .push((self.output.len(), filename.to_owned()));
                    return Some(Nil);
                }
                return inputs.run(uri, argv).map(Id);
            }
            // The snapshot never blocks on host I/O. An unavailable input
            // must leave a guard unknown, including a nilable read.
            if matches!(name, "read_file" | "read_file?" | "file_exists?")
                && block.is_none()
                && let [path] = args.as_slice()
            {
                return self.ctx.inputs?.read(self.ctx.uri, name, &path.id()?);
            }
            return match (name, args.as_slice()) {
                ("flag?" | "host_flag?", [key]) => {
                    self.ctx.target.flag_value(&key.id()?, name == "host_flag?")
                }
                ("env", [key]) => Some(
                    self.ctx
                        .target
                        .macro_env
                        .get(&key.id()?)?
                        .clone()
                        .map_or(Nil, Str),
                ),
                ("compare_versions", [Str(first), Str(second)]) => Some(Int(
                    super::version(first)?.cmp_precedence(&super::version(second)?) as i64,
                )),
                ("warning", _) => Some(Nil),
                ("parse_type", [Str(ty)]) => {
                    let doc = Document::new(&mut crate::parser(), format!("value : {ty}"), 0);
                    let root = doc.tree.root_node();
                    if root.has_error() || root.named_child_count() != 1 {
                        return None;
                    }
                    let node = root.named_child(0)?.child_by_field_name("type")?;
                    Value::syntax(&doc, node)
                }
                ("puts" | "p" | "pp" | "p!" | "pp!" | "print" | "debug", _) => Some(Nop),
                _ => None,
            };
        };
        if matches!(name, "doc" | "doc_comment") && args.is_empty() && block.is_none() {
            return self.ctx.reflect(&recv, name, &args);
        }
        if let Documented(_, source) = &recv
            && args.is_empty()
            && block.is_none()
        {
            match name {
                "filename" => return location(self.ctx.uri, "__FILE__"),
                "line_number" => return Some(Int(source.start.0 as i64)),
                "column_number" => return Some(Int(source.start.1 as i64)),
                "end_line_number" => return Some(Int(source.end.0 as i64)),
                "end_column_number" => return Some(Int(source.end.1 as i64)),
                _ => (),
            }
        }
        let recv = recv.without_doc();
        if let Some(b) = block {
            let seed = match (name, args.as_slice()) {
                (_, []) => None,
                ("reduce" | "gsub", [seed]) => Some(seed.clone()),
                _ => return None,
            };
            return self.collection(doc, recv, name, b, seed, depth);
        }
        if name == "warning" {
            return Some(Nil);
        }
        if mutating {
            let value = recv.intrinsic(name, &args)?;
            if let Some(binding) = object.filter(|n| n.kind() == "identifier") {
                self.vars.insert(doc.source(binding).into(), value.clone());
            }
            return Some(value);
        }
        if matches!(recv, GeneratedCall(..)) && name == "filename" && args.is_empty() {
            let path = self.ctx.uri.strip_prefix("file://").unwrap_or(self.ctx.uri);
            return Some(Str(percent_encoding::percent_decode_str(path)
                .decode_utf8()
                .ok()?
                .into_owned()));
        }
        if let Ast(kind, text) = &recv {
            if kind == "Block"
                && name == "body"
                && args.is_empty()
                && self
                    .call
                    .child_by_field_name("block")
                    .is_some_and(|block| self.caller.source(block) == text)
            {
                let body = self
                    .call
                    .child_by_field_name("block")?
                    .child_by_field_name("body");
                let Some(body) = body else { return Some(Nop) };
                let statements = body
                    .named_children(&mut body.walk())
                    .filter(|n| !n.is_extra())
                    .take(2)
                    .collect::<Vec<_>>();
                return match statements.len() {
                    0 => Some(Nop),
                    1 => Value::syntax(self.caller, statements[0]),
                    _ => Value::syntax(self.caller, body),
                };
            }
            if matches!(name, "resolve" | "resolve?")
                && args.is_empty()
                && matches!(
                    kind.as_str(),
                    "Path" | "Generic" | "Union" | "ProcNotation" | "Metaclass"
                )
            {
                return self.resolve(text, name == "resolve?", depth);
            }
        }
        self.ctx
            .reflect_with(&recv, name, &args, |path| self.resolve(path, false, depth))
            .or_else(|| recv.intrinsic(name, &args))
            .or_else(|| {
                (args.is_empty()
                    && matches!(
                        name,
                        "line_number"
                            | "column_number"
                            | "end_line_number"
                            | "end_column_number"
                            | "filename"
                    ))
                .then_some(Nil)
            })
    }

    fn collection(
        &mut self,
        doc: &Document,
        items: Value,
        name: &str,
        block: Node,
        mut memo: Option<Value>,
        depth: usize,
    ) -> Option<Value> {
        let shorthand = block.kind() == "implicit_object_call";
        let mut pattern = Vec::new();
        let params = if shorthand {
            vec!["&"]
        } else if let Some(params) = block.child_by_field_name("params") {
            // The grammar flattens nested parameters, retaining the parentheses.
            let mut names = Vec::new();
            for child in params
                .children(&mut params.walk())
                .filter(|n| !n.is_extra())
            {
                match child.kind() {
                    "(" | ")" => pattern.push(child.kind()),
                    "param" => {
                        names.push(doc.source(child.child_by_field_name("name")?));
                        pattern.push("param");
                    }
                    "," | "|" => {}
                    _ => return None,
                }
            }
            names
        } else {
            vec![]
        };
        let body = if shorthand {
            block
        } else {
            block.child_by_field_name("body")?
        };
        let destructure = pattern.contains(&"(");
        let mut evaluate = |mut row: Vec<Value>| {
            if destructure {
                let mut inputs = vec![row.into_iter()];
                row = Vec::with_capacity(params.len());
                for token in &pattern {
                    match *token {
                        "(" => {
                            let (Tuple(parts) | Array(parts)) =
                                inputs.last_mut()?.next()?.without_doc()
                            else {
                                return None;
                            };
                            inputs.push(parts.into_iter());
                        }
                        ")" => {
                            inputs.pop()?;
                        }
                        _ => row.push(inputs.last_mut()?.next()?),
                    }
                }
            } else if params.len() > row.len() {
                return None;
            }
            let old = self.push(&params, row);
            let value = self.eval(doc, body, depth);
            self.restore(old);
            value
        };
        if name == "gsub" {
            if params.len() > 2 {
                return None;
            }
            return super::value::gsub_block(&items, memo.as_ref()?, evaluate);
        }
        let tuple = items.class_name() == "TupleLiteral";
        let named = items.class_name() == "NamedTupleLiteral";
        let pairs = named || items.class_name() == "HashLiteral";
        match name {
            "map" | "each" | "select" | "reject" => {}
            "find" | "index" | "any?" | "all?" | "reduce" | "each_with_index"
            | "map_with_index" | "sort_by"
                if !pairs => {}
            _ => return None,
        }
        let rows = rows(items)?;
        let mut result = Vec::new();
        let mut entries = Vec::new();
        let mut keyed = Vec::new();
        for (i, mut row) in rows.enumerate() {
            if name == "reduce" {
                let Some(previous) = memo.take() else {
                    memo = row.pop();
                    continue;
                };
                row.insert(0, previous);
            } else if matches!(name, "each_with_index" | "map_with_index") {
                row.push(Int(i as i64));
            }
            let value = evaluate(row.clone())?;
            let first = || row.first().cloned();
            match name {
                "reduce" => memo = Some(value),
                "map" | "map_with_index" => result.push(value),
                "sort_by" => keyed.push((value, first()?)),
                "select" | "reject" if value.truthy() == (name == "select") => {
                    if pairs {
                        entries.push((first()?, row.pop()?));
                    } else {
                        result.push(first()?);
                    }
                }
                "find" if value.truthy() => return first(),
                "index" if value.truthy() => return Some(Int(i as i64)),
                "any?" if value.truthy() => return Some(Bool(true)),
                "all?" if !value.truthy() => return Some(Bool(false)),
                _ => {}
            }
        }
        if name == "sort_by" {
            super::value::sort_by_key(&mut keyed)?;
            result.extend(keyed.into_iter().map(|(_, value)| value));
        }
        Some(match name {
            "any?" => Bool(false),
            "all?" => Bool(true),
            "find" | "index" | "each" | "each_with_index" => Nil,
            "reduce" => memo?,
            "select" | "reject" if pairs => Pairs(entries.into(), named),
            _ if tuple => Tuple(result),
            _ => Array(result),
        })
    }

    fn yield_value(&mut self, doc: &Document, node: Node, depth: usize) -> Option<Value> {
        let Some(block) = self.call.child_by_field_name("block") else {
            return Some(Nop);
        };
        let Some(body) = block.child_by_field_name("body") else {
            return Some(Nop);
        };
        let mut text = self.caller.source(body).to_owned();
        // Crystal substitutes {{param}} nodes only. Bare runtime identifiers
        // with the same spelling belong to the caller.
        if let Some(args) = node.named_child(0) {
            let params = block.child_by_field_name("params")?;
            let mut values = std::collections::BTreeMap::new();
            for (param, arg) in params
                .named_children(&mut params.walk())
                .zip(args.named_children(&mut args.walk()))
            {
                let val = self.eval(doc, arg, depth)?;
                values.insert(
                    self.caller.source(param.child_by_field_name("name")?),
                    self.ctx.render(&val)?,
                );
            }
            let mut pending = vec![body];
            while let Some(n) = pending.pop() {
                self.tick(depth)?;
                if n.kind() == "macro_expression" {
                    let key = self.caller.source(n.named_child(0)?);
                    let value = values.get(key)?;
                    if text.len() + value.len() > self.remaining {
                        return None;
                    }
                    text.replace_range(
                        n.start_byte() - body.start_byte()..n.end_byte() - body.start_byte(),
                        value,
                    );
                } else {
                    pending.extend(n.named_children(&mut n.walk()));
                }
            }
        }
        Some(Id(format!("begin\n{text}\nend")))
    }
}
