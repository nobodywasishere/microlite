//! Semantic highlighting uses the incremental parse and declarations in this file.
use crate::{document::Document, index::Index};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use tree_sitter::Node;

#[derive(Clone, Copy)]
enum Kind {
    Namespace,
    Type,
    Class,
    Enum,
    Interface,
    Struct,
    TypeParameter,
    Parameter,
    Variable,
    Property,
    EnumMember,
    Function,
    Method,
    Macro,
    Decorator,
}
use Kind::*;
const DECL: u32 = 1;
const READONLY: u32 = 2;
const STATIC: u32 = 4;
const ABSTRACT: u32 = 8;

pub(crate) fn legend() -> Value {
    json!({
        "tokenTypes":["namespace","type","class","enum","interface","struct","typeParameter",
            "parameter","variable","property","enumMember","function","method","macro","decorator"],
        "tokenModifiers":["declaration","readonly","static","abstract"]
    })
}

#[derive(Default)]
struct Scope<'a> {
    names: BTreeMap<&'a str, Kind>,
    captures: bool,
}

struct Collector<'a> {
    doc: &'a Document,
    index: &'a Index,
    scopes: Vec<Scope<'a>>,
    calls: BTreeMap<&'a str, Kind>,
    lines: Vec<usize>,
    previous: (usize, usize),
    data: Vec<u32>,
}

fn scope(node: Node) -> bool {
    // The anonymous `rescue` keyword shares its kind with the named clause.
    node.is_named()
        && !node.is_missing()
        && matches!(
            node.kind(),
            "module_def"
                | "class_def"
                | "struct_def"
                | "enum_def"
                | "lib_def"
                | "method_def"
                | "abstract_method_def"
                | "macro_def"
                | "fun_def"
                | "block"
                | "proc"
                | "rescue"
        )
}

pub(crate) fn tokens(doc: &Document, index: &Index) -> Vec<u32> {
    let mut calls = BTreeMap::new();
    for d in &index.declarations {
        match d.kind {
            6 => {
                calls.insert(
                    d.name.as_str(),
                    if d.owner.is_empty() { Function } else { Method },
                );
            }
            12 => {
                calls.insert(
                    d.name.as_str(),
                    if d.signature.contains("macro ") {
                        Macro
                    } else {
                        Function
                    },
                );
            }
            _ => {}
        }
    }
    // Tree-sitter line numbers can differ from the original in ECR.
    let lines = std::iter::once(0)
        .chain(doc.text.match_indices('\n').map(|(i, _)| i + 1))
        .collect();
    let mut c = Collector {
        doc,
        index,
        calls,
        lines,
        scopes: vec![Scope::default()],
        previous: (0, 0),
        data: Vec::new(),
    };
    let mut parents = Vec::new();
    let mut cursor = doc.tree.walk();
    loop {
        let node = cursor.node();
        if node.is_named() && !node.is_missing() {
            if scope(node) {
                let mut vars = Scope {
                    captures: matches!(node.kind(), "block" | "proc" | "rescue"),
                    ..Scope::default()
                };
                if let Some(forall) = node.child_by_field_name("forall") {
                    for ty in forall.named_children(&mut forall.walk()) {
                        vars.names.insert(doc.source(ty), TypeParameter);
                    }
                }
                c.scopes.push(vars);
            }
            c.classify(node, cursor.field_name(), &parents);
            if cursor.goto_first_child() {
                parents.push(node);
                continue;
            }
        }
        loop {
            if scope(cursor.node()) {
                c.scopes.pop();
            }
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return c.data;
            }
            parents.pop();
        }
    }
}

impl<'a> Collector<'a> {
    fn line(&self, byte: usize) -> usize {
        self.lines.partition_point(|&n| n <= byte) - 1
    }

    fn emit(&mut self, start: usize, text: &str, kind: Kind, flags: u32) {
        if text.is_empty() || text.contains(['\n', '\r']) {
            return;
        }
        let line = self.line(start);
        let (prev, byte) = self.previous;
        let base = if prev == line { byte } else { self.lines[line] };
        let column = self.doc.text[base..start].encode_utf16().count();
        self.data.extend([
            (line - prev) as u32,
            column as u32,
            text.encode_utf16().count() as u32,
            kind as u32,
            flags,
        ]);
        self.previous = (line, start);
    }

    fn local(&self, name: &str) -> Option<Kind> {
        for scope in self.scopes.iter().rev() {
            if let Some(&kind) = scope.names.get(name) {
                return Some(kind);
            }
            if !scope.captures {
                break;
            }
        }
        None
    }

    fn classify(&mut self, n: Node<'a>, field: Option<&str>, parents: &[Node<'a>]) {
        if !matches!(
            n.kind(),
            "identifier" | "constant" | "instance_var" | "class_var" | "operator" | "macro_var"
        ) {
            return;
        }
        let Some(&p) = parents.last() else {
            return;
        };
        let grand = parents.iter().rev().nth(1).map(|n| n.kind()).unwrap_or("");
        let field = field.unwrap_or("");
        // A hygienic variable can contain expressions (%tmp{arg}). Classify
        // its name here using the outer context, then visit its arguments.
        if p.kind() == "macro_var" && field == "name" {
            return;
        }
        let token = if n.kind() == "macro_var" {
            let Some(token) = n.child_by_field_name("name") else {
                return;
            };
            token
        } else {
            n
        };
        let mut name = self.doc.source(token);
        if p.kind() == "implicit_object_call" {
            // These identifier tokens include the dot in &.foo and when .foo.
            name = name.strip_prefix('.').unwrap_or(name).trim_start();
        }
        if matches!(name, "@type" | "@caller" | "@top_level" | "@def")
            && parents.iter().any(|p| p.kind().starts_with("macro_"))
        {
            return;
        }
        if n.kind() == "constant" {
            // Foo::{{name}}::Bar has its own nested tokens. Emitting the
            // whole path now would overlap them and put Bar before name.
            if n.named_child_count() != 0 {
                return;
            }
            let mut at = n.start_byte();
            for segment in name.split("::") {
                let last = at + segment.len() == n.end_byte();
                let (kind, flags) = if last {
                    self.constant(name, p, grand, field)
                } else {
                    (Namespace, 0)
                };
                self.emit(at, segment, kind, flags);
                at += segment.len() + 2;
            }
            return;
        }
        let (kind, flags) = match (p.kind(), field) {
            ("method_def" | "abstract_method_def", "name") => {
                let class_method = p.child_by_field_name("class").is_some();
                let member = class_method
                    || parents.iter().any(|n| {
                        matches!(
                            n.kind(),
                            "class_def" | "module_def" | "struct_def" | "enum_def"
                        )
                    });
                let mut flags = DECL;
                if class_method {
                    flags |= STATIC;
                }
                if p.kind() == "abstract_method_def" {
                    flags |= ABSTRACT;
                }
                (if member { Method } else { Function }, flags)
            }
            ("macro_def", "name") => (Macro, DECL),
            ("fun_def", "name") => (Function, DECL),
            _ if n.kind() == "operator" => return,
            _ if matches!(n.kind(), "instance_var" | "class_var") => {
                let mut flags = if n.kind() == "class_var" { STATIC } else { 0 };
                if matches!(field, "var" | "lhs" | "name") {
                    flags |= DECL;
                }
                (Property, flags)
            }
            (
                "param" | "block_param" | "splat_param" | "double_splat_param" | "fun_param"
                | "block_body_param",
                "name",
            ) => {
                self.scopes
                    .last_mut()
                    .unwrap()
                    .names
                    .insert(name, Parameter);
                (Parameter, DECL)
            }
            ("param", "extern_name") => (Parameter, DECL),
            ("c_struct_fields" | "union_fields", "name") => (Property, DECL),
            ("named_expr", "name") => (
                if grand == "argument_list" {
                    Parameter
                } else {
                    Property
                },
                0,
            ),
            ("type_declaration", "var") if grand == "argument_list" => (Property, DECL),
            ("assign", "lhs") | ("type_declaration", "var") | ("rescue", "variable") => {
                if let Some(kind) = self.local(name) {
                    (kind, 0)
                } else {
                    self.scopes.last_mut().unwrap().names.insert(name, Variable);
                    (Variable, DECL)
                }
            }
            ("call" | "assign_call" | "implicit_object_call", "method") => {
                if p.child_by_field_name("receiver").is_some() || p.kind() != "call" {
                    (Method, 0)
                } else if matches!(
                    name,
                    "getter"
                        | "getter?"
                        | "getter!"
                        | "property"
                        | "property?"
                        | "property!"
                        | "setter"
                        | "record"
                ) {
                    (Macro, 0)
                } else {
                    (self.calls.get(name).copied().unwrap_or(Function), 0)
                }
            }
            _ => {
                let Some(kind) = self.local(name).or_else(|| self.calls.get(name).copied()) else {
                    return;
                };
                (kind, 0)
            }
        };
        self.emit(token.end_byte() - name.len(), name, kind, flags);
    }

    fn constant(&mut self, name: &'a str, p: Node, grand: &str, field: &str) -> (Kind, u32) {
        if p.kind() == "forall" || (p.kind() == "param_list" && grand == "generic_type") {
            self.scopes
                .last_mut()
                .unwrap()
                .names
                .insert(name, TypeParameter);
            return (TypeParameter, DECL);
        }
        if p.kind() == "annotation" {
            return (Decorator, 0);
        }
        if (p.kind() == "expressions" && grand == "enum_def")
            || (p.kind() == "const_assign"
                && grand == "expressions"
                && p.parent()
                    .and_then(|e| e.parent())
                    .is_some_and(|n| n.kind() == "enum_def")
                && field == "lhs")
        {
            return (EnumMember, DECL | READONLY);
        }
        if p.kind() == "const_assign" && field == "lhs" {
            return (Variable, DECL | READONLY);
        }
        if field == "name" || p.kind() == "generic_type" {
            let owner = if p.kind() == "generic_type" {
                p.parent().unwrap_or(p)
            } else {
                p
            };
            let modifier = if owner.child(0).is_some_and(|c| c.kind() == "abstract") {
                ABSTRACT
            } else {
                0
            };
            let kind = match owner.kind() {
                "class_def" => Class,
                "struct_def" | "c_struct_def" | "union_def" => Struct,
                "module_def" | "lib_def" => Namespace,
                "enum_def" => Enum,
                "annotation_def" => Interface,
                _ => Type,
            };
            return (kind, DECL | modifier);
        }
        if self
            .scopes
            .iter()
            .rev()
            .any(|s| matches!(s.names.get(name), Some(TypeParameter)))
        {
            return (TypeParameter, 0);
        }
        if let Some(&id) = self
            .index
            .constants
            .get(name.trim_start_matches("::"))
            .and_then(|v| v.first())
        {
            return match self.index.declarations[id].kind {
                2 => (Namespace, 0),
                5 => (Class, 0),
                10 => (Enum, 0),
                23 => (Struct, 0),
                14 => (Variable, READONLY),
                22 => (EnumMember, READONLY),
                _ => (Type, 0),
            };
        }
        (Type, 0)
    }
}
