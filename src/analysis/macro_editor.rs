//! Macro expressions manipulate syntax nodes. Keep their SDK methods out of
//! ordinary Crystal lookup, including when editing an unfinished expression.
use super::{Analysis, Declaration, Node, Summary, ancestors, in_text, named_key, unions};

pub(super) const VARIABLES: &[(&str, &str)] = &[
    ("@type", "TypeNode"),
    ("@top_level", "TypeNode"),
    ("@def", "Def | NilLiteral"),
    ("@caller", "ArrayLiteral(Call) | NilLiteral"),
];

impl<'a> Analysis<'a> {
    // Crystal resolves the argument of a macro is_a? in its own table of
    // unqualified AST node kinds. Ordinary constants are still project paths.
    pub(super) fn macro_kind_position(&self, node: Node<'a>) -> bool {
        let Some(args) =
            ancestors(node).find(|n| !matches!(n.kind(), "constant" | "union_type" | "proc_type"))
        else {
            return false;
        };
        args.kind() == "argument_list"
            && args
                .parent()
                .and_then(|call| call.child_by_field_name("method"))
                .is_some_and(|name| self.doc.source(name) == "is_a?")
    }

    fn api_members(&self, ty: &str) -> Vec<(&str, &Declaration)> {
        let Some(api) = self.macro_api else {
            return vec![];
        };
        let mut arms = unions::members(ty).into_iter();
        let mut methods = api.methods(arms.next().unwrap_or(ty));
        for other in arms {
            let next = api.methods(other);
            methods.retain(|(_, d)| next.iter().any(|(_, n)| n.name == d.name));
        }
        methods
    }

    pub(crate) fn macro_members(&self, obj: Node<'a>) -> Vec<(&str, &Declaration)> {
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
        let recv = id
            .parent()
            .filter(|p| p.child_by_field_name("method") == Some(id))
            .and_then(|call| call.child_by_field_name("receiver"));
        let mut methods = match recv {
            Some(obj) => self.macro_members(obj),
            None => self.api_members("Crystal::Macros"),
        };
        methods.retain(|(_, d)| d.name == self.doc.source(id));
        // Unqualified calls can also be user macros.
        (recv.is_some() || !methods.is_empty()).then_some(methods)
    }

    pub(super) fn macro_local_type(&self, node: Node<'a>) -> Option<String> {
        if !self.doc.macro_context(node)
            || (node.kind() != "instance_var" && self.local(node).is_none())
        {
            return None;
        }
        self.macro_type(node, 0)
    }

    pub(crate) fn macro_type(&self, node: Node<'a>, depth: u8) -> Option<String> {
        if depth >= 12 {
            return None;
        }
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
                        "param" => "ASTNode",
                        "splat_param" => "TupleLiteral",
                        "double_splat_param" => "NamedTupleLiteral",
                        "block_param" => "Block",
                        "assign" => return next(def.child_by_field_name("rhs")?),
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
                "identifier" | "call" => {
                    let method = node.child_by_field_name("method").unwrap_or(node);
                    let owner = match node.child_by_field_name("receiver") {
                        Some(recv) => next(recv)?,
                        None => "Crystal::Macros".to_owned(),
                    };
                    let methods = self.api_members(&owner);
                    let mut candidates = methods
                        .iter()
                        .filter(|(_, d)| d.name == self.doc.source(method));
                    let (_, first) = candidates.next()?;
                    let Summary::Named(ty) = first.ty.as_ref()? else {
                        return None;
                    };
                    return candidates
                        .all(|(_, d)| d.ty == first.ty)
                        .then(|| ty.clone());
                }
                "index_call" => {
                    let receiver = next(node.child_by_field_name("receiver")?)?;
                    let args = node.child_by_field_name("arguments")?;
                    if args.named_child_count() != 1
                        || args.named_child(0)?.kind() != "integer"
                        || !receiver.starts_with("ArrayLiteral(")
                    {
                        return None;
                    }
                    return Some(element(&receiver, 0).to_owned());
                }
                "constant" => "Path",
                "string" => "StringLiteral",
                "symbol" => "SymbolLiteral",
                "char" => "CharLiteral",
                "integer" | "float" => "NumberLiteral",
                "true" | "false" => "BoolLiteral",
                "nil" => "NilLiteral",
                "array" => "ArrayLiteral",
                "hash" => "HashLiteral",
                "tuple" => "TupleLiteral",
                "named_tuple" => "NamedTupleLiteral",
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

fn element(container: &str, index: usize) -> &str {
    let (kind, slots) = container.split_once('(').unwrap_or((container, ""));
    let slots = slots
        .strip_suffix(')')
        .and_then(super::blocks::types)
        .unwrap_or_default();
    match (kind, index) {
        ("HashLiteral" | "NamedTupleLiteral", 2) => "NumberLiteral",
        ("HashLiteral" | "NamedTupleLiteral", _) | (_, 0) => {
            slots.get(index).copied().unwrap_or("ASTNode")
        }
        _ => "NumberLiteral",
    }
}
