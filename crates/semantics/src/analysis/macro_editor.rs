//! Macro expressions manipulate syntax nodes. Keep their SDK methods out of
//! ordinary Crystal lookup, including when editing an unfinished expression.
use super::{Ctx, Declaration, Node, Summary, ancestors, in_text, named_key, unions};
use crate::index::flow;
use microlite_types::Limits;

pub const VARIABLES: &[(&str, &str)] = &[
    ("@type", "TypeNode"),
    ("@top_level", "TypeNode"),
    ("@def", "Def | NilLiteral"),
    ("@caller", "ArrayLiteral(Call) | NilLiteral"),
];

impl<'a> Ctx<'a> {
    pub fn macro_api(&self) -> Option<&super::macro_api::MacroApi> {
        self.macro_api
    }

    // Crystal resolves the argument of a macro is_a? in its own table of
    // unqualified AST node kinds. Ordinary constants are still project paths.
    pub fn macro_kind_position(&self, node: Node<'a>) -> bool {
        let Some(args) =
            ancestors(node).find(|n| !matches!(n.kind(), "constant" | "union_type" | "proc_type"))
        else {
            return false;
        };
        if args.is_error() {
            // An unclosed is_a?(Type can leave the method and its argument
            // as adjacent children of ERROR, without an argument_list.
            return node
                .prev_sibling()
                .filter(|n| n.kind() == "(")
                .and_then(|open| open.prev_named_sibling())
                .is_some_and(|name| self.doc.source(name) == "is_a?");
        }
        args.kind() == "argument_list"
            && args
                .parent()
                .and_then(|call| call.child_by_field_name("method"))
                .is_some_and(|name| self.doc.source(name) == "is_a?")
    }

    pub fn api_members(&self, ty: &str) -> Vec<(&str, &Declaration)> {
        let Some(api) = self.macro_api else {
            return vec![];
        };
        // Optional SDK values such as @def expose the methods of their
        // present value while editing. Hover still shows the NilLiteral arm.
        let mut arms = unions::members(ty)
            .into_iter()
            .filter(|t| *t != "NilLiteral" && *t != unions::UNKNOWN);
        let mut methods = api.methods(arms.next().unwrap_or(ty));
        for other in arms {
            let next = api.methods(other);
            methods.retain(|(_, d)| next.iter().any(|(_, n)| n.name == d.name));
            // Different SDK types can implement the same operation with
            // different return types. Keep both signatures for inference.
            for candidate in next {
                if methods.iter().any(|(_, d)| d.name == candidate.1.name)
                    && !methods.iter().any(|(_, d)| {
                        d.owner() == candidate.1.owner() && d.selection == candidate.1.selection
                    })
                {
                    methods.push(candidate);
                }
            }
        }
        methods
    }

    pub fn macro_members(&self, obj: Node<'a>) -> Vec<(&str, &Declaration)> {
        self.macro_type(obj, 0)
            .map_or_else(Vec::new, |ty| self.api_members(&ty))
    }

    pub(crate) fn macro_targets(&self, id: Node<'a>) -> Option<Vec<(&str, &Declaration)>> {
        if id.kind() == "constant" && self.doc.macro_context(id) && self.macro_kind_position(id) {
            let name = self.doc.source(id).trim_start_matches("::");
            let decl = self
                .macro_api
                .filter(|_| !name.contains("::"))
                .and_then(|api| api.type_decl(name));
            return Some(decl.into_iter().collect());
        }
        if !matches!(id.kind(), "identifier" | "operator")
            || named_key(id)
            || in_text(id)
            || !self.doc.macro_context(id)
            || self.local(id).is_some()
        {
            return None;
        }
        let call = id
            .parent()
            .filter(|p| p.child_by_field_name("method") == Some(id))
            .unwrap_or(id);
        let owner = self.macro_owner(call, 0);
        let mut methods = owner
            .as_deref()
            .map_or_else(Vec::new, |ty| self.api_members(ty));
        methods.retain(|(_, d)| d.name == self.doc.source(id).trim_start_matches('.').trim_start());
        // Shared SDK declarations such as def_string_methods have one location.
        let mut seen = Vec::new();
        methods.retain(|(_, d)| {
            if seen.contains(&d.selection) {
                return false;
            }
            seen.push(d.selection);
            true
        });
        // Unqualified calls can also be user macros.
        if owner.as_deref() == Some("Crystal::Macros") && methods.is_empty() {
            methods = self.targets(id, id.start_byte());
            methods.retain(|(_, d)| d.macro_scope.is_some());
        }
        Some(methods)
    }

    fn macro_owner(&self, call: Node<'a>, depth: u8) -> Option<String> {
        if Limits::reached("MACRO_EDITOR_DEPTH", depth >= Limits::MACRO_EDITOR_DEPTH) {
            return None;
        }
        if let Some(recv) = call.child_by_field_name("receiver") {
            return self.macro_type(recv, depth + 1);
        }
        if call.kind() == "implicit_object_call" {
            return self.shorthand_type(call, call.start_byte(), depth + 1);
        }
        Some("Crystal::Macros".into())
    }

    // The first call in &.name.id receives a yielded node. With a bare
    // &. the parser only has the outer argument list and an error node.
    pub fn shorthand_type(&self, node: Node<'a>, byte: usize, depth: u8) -> Option<String> {
        let call = ancestors(node).find_map(|n| match n.kind() {
            "argument_list" => n.parent(),
            "ERROR"
                if n.children(&mut n.walk())
                    .any(|c| c.kind() == "(" && c.start_byte() < byte) =>
            {
                Some(n)
            }
            _ => None,
        })?;
        self.macro_block_input(call, byte, 0, depth)
    }

    fn macro_block_input(
        &self,
        call: Node<'a>,
        byte: usize,
        pos: usize,
        depth: u8,
    ) -> Option<String> {
        let (owner, method) = if call.is_error() {
            // Missing delimiters flatten recv.method { |param| and
            // recv.method(&. into siblings without field names.
            let open = call
                .children(&mut call.walk())
                .take_while(|n| n.start_byte() < byte)
                .filter(|n| matches!(n.kind(), "(" | "{" | "do"))
                .last()?;
            let method = open.prev_named_sibling()?;
            let dot = method.prev_sibling().filter(|n| n.kind() == ".")?;
            (
                self.macro_type(dot.prev_named_sibling()?, depth + 1)?,
                method,
            )
        } else {
            (
                self.macro_owner(call, depth)?,
                call.child_by_field_name("method")?,
            )
        };
        let container = collection(&owner)?;
        let method = self.doc.source(method);
        if !self
            .api_members(container)
            .iter()
            .any(|(_, d)| d.name == method)
        {
            return None;
        }
        if method == "reduce" {
            if pos == 0
                && let Some(init) = call
                    .child_by_field_name("arguments")
                    .and_then(|args| args.named_child(0))
            {
                return self.macro_type(init, depth + 1);
            }
            return Some(element(container, 0).into());
        }
        Some(element(container, pos).into())
    }

    pub fn macro_local_type(&self, node: Node<'a>) -> Option<String> {
        if !self.doc.macro_context(node)
            || (node.kind() != "instance_var" && self.local(node).is_none())
        {
            return None;
        }
        let ty = self.macro_type(node, 0)?;
        Some(self.type_label(Some(self.paths.member(&ty))))
    }

    pub(crate) fn macro_type(&self, node: Node<'a>, depth: u8) -> Option<String> {
        if Limits::reached("MACRO_EDITOR_DEPTH", depth >= Limits::MACRO_EDITOR_DEPTH) {
            return None;
        }
        // A mapped receiver or a repeated variable in a literal can be
        // queried many times within one request. Cache only this document.
        let key = (node.id(), depth);
        self.queries
            .dependencies
            .memo(&self.queries.macro_types, key, |_| {
                let ty = self.infer_macro_type(node, depth);
                #[cfg(feature = "trace-types")]
                let ty = ty.map(crate::type_trace::record);
                ty
            })
    }

    fn infer_macro_type(&self, node: Node<'a>, depth: u8) -> Option<String> {
        let next = |expr| self.macro_type(expr, depth + 1);
        let name = self.doc.source(node);
        Some(
            match node.kind() {
                "instance_var" => VARIABLES.iter().find(|(var, _)| *var == name)?.1,
                "identifier" if self.local(node).is_some() => {
                    let id = self.local(node)?;
                    let def = id.parent()?;
                    if let Some(narrow) = self.guarded_macro_type(node, id) {
                        return Some(narrow);
                    }
                    match def.kind() {
                        "param" | "block_body_param" => {
                            let params = def.parent()?;
                            let call = match params.parent()? {
                                block if block.kind() == "block" => block.parent(),
                                error
                                    if error.is_error()
                                        && params
                                            .prev_sibling()
                                            .is_some_and(|n| n.kind() == "|") =>
                                {
                                    Some(error)
                                }
                                _ => None,
                            };
                            if let Some(call) = call {
                                let pos = params
                                    .named_children(&mut params.walk())
                                    .filter(|n| !n.is_extra())
                                    .position(|n| n == def)?;
                                if let Some(ty) =
                                    self.macro_block_input(call, params.start_byte(), pos, depth)
                                {
                                    return Some(ty);
                                }
                            }
                            "ASTNode"
                        }
                        "splat_param" => "TupleLiteral",
                        "double_splat_param" => "NamedTupleLiteral",
                        "block_param" => "Block",
                        // Each target of a multiple assignment has its own value.
                        "assign" => {
                            return match flow::assigned(def, id)? {
                                flow::Assigned::Direct(rhs) => next(rhs),
                                flow::Assigned::Unpack(..) => None,
                            };
                        }
                        "macro_for" => {
                            let iterable = next(def.child_by_field_name("cond")?);
                            let index = def
                                .children_by_field_name("var", &mut def.walk())
                                .position(|n| n == id)?;
                            return Some(
                                element(iterable.as_deref().unwrap_or(""), index).to_owned(),
                            );
                        }
                        _ => return None,
                    }
                }
                "identifier" | "call" | "implicit_object_call" => {
                    let method = self
                        .doc
                        .source(node.child_by_field_name("method").unwrap_or(node));
                    let owner = self.macro_owner(node, depth)?;
                    let method = method.trim_start_matches('.').trim_start();
                    let methods = self
                        .api_members(&owner)
                        .into_iter()
                        .filter(|(_, d)| d.name == method)
                        .collect();
                    let mut results = unions::Results::new(&self.paths);
                    for (_, d) in self.narrow_overloads(node, methods, depth + 1) {
                        let Summary::Named(ty) = self.indexed_summary(d)? else {
                            return None;
                        };
                        results.add(ty, false)?;
                    }
                    let ty = results.name()?;
                    // The SDK erases the element type from these declarations.
                    // Carry it through filters and substitute a map's block result.
                    if let Some(container) = collection(&owner) {
                        match method {
                            "first" | "last" | "find" => {
                                return unions::join([element(container, 0), "NilLiteral"]);
                            }
                            "select" | "reject" | "shuffle" | "sort" | "sort_by" | "uniq" => {
                                return Some(container.into());
                            }
                            "+" if matches!(ty.as_str(), "ArrayLiteral" | "TupleLiteral") => {
                                let right = node
                                    .child_by_field_name("arguments")?
                                    .named_child(0)
                                    .and_then(next);
                                let item = right
                                    .as_deref()
                                    .and_then(collection)
                                    .map_or(unions::UNKNOWN, |r| element(r, 0));
                                let merged = unions::join([element(container, 0), item])?;
                                return Some(format!("{ty}({merged})"));
                            }
                            "-" | "*" if matches!(ty.as_str(), "ArrayLiteral" | "TupleLiteral") => {
                                return Some(container.into());
                            }
                            "map" | "map_with_index" => {
                                if let Some(mapped) = block_result(node).and_then(next) {
                                    return Some(format!("{ty}({mapped})"));
                                }
                            }
                            _ => {}
                        }
                    }
                    return Some(ty);
                }
                "index_call" => {
                    let receiver = next(node.child_by_field_name("receiver")?)?;
                    let container = collection(&receiver)?;
                    let args = node.child_by_field_name("arguments")?;
                    if args.named_child_count() != 1 {
                        return None;
                    }
                    let key = args.named_child(0)?;
                    if container.starts_with("HashLiteral")
                        || container.starts_with("NamedTupleLiteral")
                    {
                        return Some(element(container, 1).into());
                    }
                    if key.kind() == "range" {
                        return Some(container.into());
                    }
                    if next(key)? == "NumberLiteral" {
                        return Some(element(container, 0).into());
                    }
                    return None;
                }
                "constant"
                    if self
                        .targets(node, node.end_byte())
                        .iter()
                        .any(|(_, d)| d.is_type()) =>
                {
                    "TypeNode"
                }
                "generic_instance_type" => "TypeNode",
                "constant" => "Path",
                "string" => "StringLiteral",
                "symbol" => "SymbolLiteral",
                "char" => "CharLiteral",
                "integer" | "float" => "NumberLiteral",
                "true" | "false" => "BoolLiteral",
                "nil" => "NilLiteral",
                "array" | "tuple" | "hash" | "named_tuple" => {
                    let kind = match node.kind() {
                        "array" => "ArrayLiteral",
                        "tuple" => "TupleLiteral",
                        "hash" => "HashLiteral",
                        _ => "NamedTupleLiteral",
                    };
                    return Some(
                        self.literal_collection(node, kind, depth)
                            .unwrap_or_else(|| kind.into()),
                    );
                }
                "regex" => "RegexLiteral",
                "range" => "RangeLiteral",
                "expressions" if node.named_child_count() == 1 => {
                    return next(node.named_child(0)?);
                }
                _ => return None,
            }
            .to_owned(),
        )
    }

    // Keep literal collection inspection small, even for generated tables.
    fn literal_collection(&self, node: Node<'a>, kind: &str, depth: u8) -> Option<String> {
        if Limits::reached(
            "LITERAL_ITEMS",
            node.named_child_count() > Limits::LITERAL_ITEMS,
        ) || node.child_by_field_name("of").is_some()
        {
            return None;
        }
        let mut keys = unions::Results::new(&self.paths);
        let mut values = unions::Results::new(&self.paths);
        for entry in node
            .named_children(&mut node.walk())
            .filter(|n| !n.is_extra())
        {
            let value = match entry.kind() {
                "hash_entry" => {
                    keys.add(&self.macro_type(entry.named_child(0)?, depth + 1)?, false)?;
                    entry.named_child(1)?
                }
                "named_expr" => {
                    keys.add("MacroId", false)?;
                    entry.named_child(1)?
                }
                "splat" | "double_splat" => return None,
                _ => entry,
            };
            values.add(&self.macro_type(value, depth + 1)?, false)?;
        }
        let values = values.name()?;
        Some(match keys.name() {
            Some(keys) => format!("{kind}({keys}, {values})"),
            None => format!("{kind}({values})"),
        })
    }

    // A macro parameter is an arbitrary syntax node until a guard proves
    // a more specific kind. A shadowing loop binding has a different id.
    fn guarded_macro_type(&self, node: Node<'a>, id: Node<'a>) -> Option<String> {
        for guard in ancestors(node)
            .filter(|n| matches!(n.kind(), "macro_if" | "macro_unless" | "macro_elsif"))
        {
            let branch = if guard.kind() == "macro_unless" {
                "else"
            } else {
                "then"
            };
            if !guard
                .child_by_field_name(branch)
                .is_some_and(|b| b.byte_range().contains(&node.start_byte()))
            {
                continue;
            }
            let cond = guard.child_by_field_name("cond")?;
            if let Some(obj) = cond.child_by_field_name("receiver")
                && cond
                    .child_by_field_name("method")
                    .is_some_and(|m| self.doc.source(m) == "is_a?")
                && self.local(obj) == Some(id)
                && let Some(kind) = cond.child_by_field_name("arguments")?.named_child(0)
                && matches!(kind.kind(), "constant" | "union_type")
            {
                let api = self.macro_api?;
                let mut types = unions::members(self.doc.source(kind));
                for ty in &mut types {
                    *ty = ty.trim_start_matches("::");
                    if ty.contains("::") || api.type_decl(ty).is_none() {
                        return None;
                    }
                }
                return unions::join(types);
            }
        }
        None
    }
}

fn block_result(call: Node) -> Option<Node> {
    if let Some(block) = call.child_by_field_name("block") {
        let body = block.child_by_field_name("body")?;
        return body
            .named_children(&mut body.walk())
            .filter(|n| !n.is_extra())
            .last();
    }
    let args = call.child_by_field_name("arguments")?;
    args.named_children(&mut args.walk())
        .find(|n| n.kind() == "block_argument")?
        .named_child(0)
}

fn collection(ty: &str) -> Option<&str> {
    let mut arms = unions::members(ty)
        .into_iter()
        .filter(|t| *t != "NilLiteral" && *t != unions::UNKNOWN);
    let container = arms.next()?;
    (arms.next().is_none()
        && matches!(
            crate::types::generics::base(container),
            "ArrayLiteral" | "TupleLiteral" | "HashLiteral" | "NamedTupleLiteral" | "RangeLiteral"
        ))
    .then_some(container)
}

fn element(container: &str, index: usize) -> &str {
    let (kind, slots) =
        crate::types::generics::applied(container).unwrap_or_else(|| (container, Vec::new()));
    match (kind, index) {
        ("NamedTupleLiteral", 0) => "MacroId",
        ("RangeLiteral", _) => "NumberLiteral",
        ("HashLiteral" | "NamedTupleLiteral", 2) => "NumberLiteral",
        ("HashLiteral" | "NamedTupleLiteral", _) | (_, 0) => {
            slots.get(index).copied().unwrap_or("ASTNode")
        }
        _ => "NumberLiteral",
    }
}
