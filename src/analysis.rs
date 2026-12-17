mod blocks;
mod collections;
mod conditions;
mod declared_checks;
mod fields;
mod forall;
pub(crate) use forall::free_parameter;
mod generics;
mod hint_params;
mod hints;
mod implementation;
pub(crate) mod inference;
pub(crate) mod macro_api;
mod macro_editor;
mod macros;
mod method_returns;
mod missing;
mod owners;
mod problem;
pub(crate) use owners::Owners;
pub(crate) use problem::Problem;
pub(crate) mod references;
mod returns;
mod semantic;
mod structural;
pub(crate) mod super_calls;
pub(crate) mod templates;
use crate::{
    document::{Document, Position, Span, TextEdit},
    index::{Declaration, PathMap, Summary, declared_spelling, literal_spelling, qualify},
    syntax::{ancestors, in_text},
    types::{
        Receiver, TypeRef, numbers,
        parse::Syntax,
        unions::{self, UNKNOWN},
    },
};
use std::collections::BTreeMap;
use tree_sitter::Node;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Location {
    pub uri: String,
    pub range: Span,
}

impl Location {
    fn new(uri: impl Into<String>, range: Span) -> Self {
        Self {
            uri: uri.into(),
            range,
        }
    }
}

pub(crate) struct Completion {
    pub label: String,
    pub kind: CompletionKind,
    pub detail: String,
    pub documentation: Option<String>,
    pub edit: TextEdit,
}

#[derive(PartialEq, Eq)]
pub(crate) enum CompletionKind {
    Method,
    Constructor,
    Field,
    Variable,
    Class,
    Module,
    Literal,
    Enum,
    EnumMember,
    Constant,
    Struct,
}

pub(crate) struct Hover<'a> {
    pub range: Span,
    pub content: String,
    pub documentation: Option<&'a str>,
}

pub struct Analysis<'a> {
    inputs: Option<crate::macros::Inputs<'a>>,
    pub(crate) compact_unknowns: bool,
    pub(crate) method_evidence: Option<crate::world::MethodEvidence<'a>>,
    target: &'a crate::target::Target,
    expansion: Option<macros::Expansion<'a>>,
    pub(crate) macro_api: Option<&'a macro_api::MacroApi>,
    macro_types: std::cell::RefCell<BTreeMap<(usize, u8), Option<String>>>,
    names: owners::Names<'a>,
    aliases: std::cell::RefCell<BTreeMap<String, Option<String>>>,
    hint_calls: std::cell::OnceCell<BTreeMap<&'a str, Vec<Node<'a>>>>,
    typed_fields: std::cell::OnceCell<std::collections::BTreeSet<(&'a str, &'a str)>>,
    // Synthesized types live with the query. Never add a speculative
    // receiver or expansion to the workspace's persistent path table.
    paths: crate::types::Interner,
    inference: inference::Inference,
    pub(crate) exhausted: std::cell::Cell<bool>,
    pub(crate) solver_budget: std::cell::RefCell<crate::parameters::coverage::Budget>,
    renaming: bool,
    missing_body: std::cell::Cell<bool>,
    missing_hooks: std::cell::OnceCell<bool>,
    visible: Option<owners::Visible<'a>>,
    pub doc: &'a Document,
    pub uri: &'a str,
    hosts: Vec<templates::Host>,
    pub files: crate::world::Scope<'a>,
}

fn is_namespace(kind: &str) -> bool {
    matches!(
        kind,
        "class_def" | "struct_def" | "module_def" | "enum_def" | "lib_def"
    )
}

impl Document {
    pub(crate) fn lexical_owner(&self, node: Node) -> String {
        let mut names: Vec<_> = ancestors(node)
            .filter_map(|n| match n.kind() {
                "block" => crate::index::record_name(self, n.parent()?),
                kind if is_namespace(kind) => n.child_by_field_name("name"),
                _ => None,
            })
            .map(|n| Syntax::path_head(self.source(n)))
            .collect();
        names.reverse();
        names.join("::")
    }
}

fn constant(d: &Declaration) -> bool {
    d.is_type() || matches!(d.kind, 14 | 22)
}

// A reopened enum can supply its own zero-argument predicate in another
// file. Suppress the generated one before merging completion documentation.
fn hide_overridden_predicates(methods: &mut Vec<(&str, &Declaration)>) {
    if !methods.iter().any(|(_, d)| d.enum_predicate) {
        return;
    }
    let explicit = methods
        .iter()
        .filter(|(_, d)| !d.generated && d.parameters.is_empty() && !d.yields)
        .map(|(_, d)| (d.owner(), d.name.as_str()))
        .collect::<std::collections::BTreeSet<_>>();
    methods.retain(|(_, d)| !d.enum_predicate || !explicit.contains(&(d.owner(), d.name.as_str())));
}

fn named_key(node: Node) -> bool {
    node.parent().is_some_and(|parent| {
        parent.kind() == "named_expr" && parent.child_by_field_name("name") == Some(node)
    })
}

fn is_scope(kind: &str) -> bool {
    is_namespace(kind)
        || matches!(
            kind,
            "method_def" | "fun_def" | "block" | "proc" | "macro_def"
        )
}

impl<'a> Analysis<'a> {
    fn token(&self, byte: usize) -> Option<Node<'a>> {
        let root = self.doc.tree.root_node();
        let at = root.named_descendant_for_byte_range(byte, byte);
        if at.is_some_and(|n| {
            matches!(
                n.kind(),
                "identifier" | "constant" | "instance_var" | "operator"
            )
        }) {
            return at;
        }
        byte.checked_sub(1)
            .and_then(|i| root.named_descendant_for_byte_range(i, byte))
            .or(at)
    }

    fn declarations(&self) -> impl Iterator<Item = (&str, &Declaration)> {
        self.files
            .iter()
            .flat_map(|(uri, idx)| idx.declarations.iter().map(move |d| (*uri, d)))
    }

    fn owner(&self, node: Node) -> String {
        let name = self.doc.lexical_owner(node);
        if name.is_empty()
            && let Some(owner) = self.host_owner()
        {
            return owner.name.to_string();
        }
        name
    }

    fn resolve_type(&self, node: Node, name: &str) -> String {
        let owner = self.owner(node);
        // In a restriction, self names the receiver's instance type even
        // inside a class method. Keep other names in their lexical scope.
        if name.contains("self")
            && forall::any_name(name, |part| part == "self")
            && let recv = self.implicit(node)
            && !recv.name.is_empty()
            && let Some(ty) = self.substitute(Some(&recv.name), &owner, name, 0)
        {
            return ty;
        }
        self.resolve_in(&owner, name)
    }

    fn resolve_in(&self, owner: &str, name: &str) -> String {
        // Resolve arguments where they were written, before a later lookup
        // substitutes them into another namespace's method restriction.
        self.substitute(None, owner, name, 0)
            .unwrap_or_else(|| self.resolve_leaf(owner, name))
    }

    fn resolve_leaf(&self, owner: &str, name: &str) -> String {
        // A reopened namespace can itself have an aliased prefix.
        if owner.contains("::") && !name.starts_with("::") {
            let expanded = self.resolve_path("", owner, false);
            return self.resolve_path(&expanded, name, false);
        }
        self.resolve_path(owner, name, false)
    }

    fn alias_target(&self, path: &str) -> Option<(&str, &str)> {
        let mut lookup = PathMap::lookup(path);
        self.contributing(path).find_map(|(_, index)| {
            lookup(&index.constants)?.iter().find_map(|&id| {
                let d = &index.declarations[id];
                if d.signature.starts_with("alias ")
                    && let Some(Summary::Named(target)) = &d.ty
                {
                    Some((d.owner(), target.as_str()))
                } else {
                    None
                }
            })
        })
    }

    // A path can traverse an alias at any segment. Keep its last segment
    // intact for "go to definition" on the alias itself.
    fn resolve_path(&self, owner: &str, name: &str, namespace: bool) -> String {
        let key = (owner.to_owned(), name.to_owned(), namespace);
        if let Some(value) = self.names.paths.borrow().get(&key) {
            return value.clone();
        }
        let value = traced_type!(self.uncached_path(owner, name, namespace));
        self.names.paths.borrow_mut().insert(key, value.clone());
        value
    }

    fn has_constant(&self, path: &str) -> bool {
        let mut lookup = PathMap::lookup(path);
        self.contributing(path)
            .any(|(_, index)| lookup(&index.constants).is_some())
    }

    fn uncached_path(&self, owner: &str, name: &str, namespace: bool) -> String {
        let mut path = name.to_owned();
        let mut scope = owner;
        let mut visited = Vec::new();
        for _ in 0..16 {
            if path.starts_with("::") {
                scope = "";
                path = path.trim_start_matches("::").to_owned();
            }
            let base = Syntax::path_head(&path);
            let first = base.split("::").next().unwrap();
            while !scope.is_empty() {
                let head = qualify(scope, first);
                let full = qualify(scope, base);
                if self.has_constant(&head) || (full != head && self.has_constant(&full)) {
                    break;
                }
                scope = scope.rsplit_once("::").map_or("", |s| s.0);
            }
            let qualified = qualify(scope, &path);
            let base = Syntax::path_head(&qualified);
            let mut ends = base
                .match_indices("::")
                .map(|(i, _)| i)
                .chain(namespace.then_some(base.len()));
            let Some((end, owner, target)) = ends.find_map(|end| {
                let (owner, target) = self.alias_target(&qualified[..end])?;
                (!target.contains(['|', '?', '(', ' ', '*'])).then_some((end, owner, target))
            }) else {
                return qualified;
            };
            if visited.iter().any(|name| name == &qualified[..end]) {
                return qualified;
            }
            visited.push(qualified[..end].to_owned());
            path = format!("{target}{}", &qualified[end..]);
            scope = owner;
        }
        path
    }

    // Tree-sitter can keep the parameters and statements of an unfinished
    // method directly under ERROR. Respect their scope just like a method.
    fn bindings(&self, node: Node<'a>, byte: usize) -> Vec<Node<'a>> {
        let mut visible = Vec::new();
        for outer in ancestors(node) {
            self.condition_bindings(outer, byte, &mut visible);
            // The iterable sees the enclosing scope, even when the loop
            // introduces a variable with the same spelling.
            if outer.kind() == "macro_for"
                && outer
                    .child_by_field_name("body")
                    .is_some_and(|body| body.byte_range().contains(&byte))
            {
                visible.extend(
                    outer
                        .children_by_field_name("var", &mut outer.walk())
                        .filter(|id| id.kind() == "identifier"),
                );
            }
            if matches!(outer.kind(), "expressions" | "then" | "ERROR") {
                let body = outer;
                let start = visible.len();
                let mut cursor = body.walk();
                for statement in body.named_children(&mut cursor) {
                    if statement.end_byte() > byte {
                        break;
                    }
                    let field = match statement.kind() {
                        "macro_statement" if self.doc.macro_context(node) => {
                            if let Some(stmts) = statement.named_child(0) {
                                for stmt in stmts.named_children(&mut stmts.walk()) {
                                    if stmt.kind() == "assign"
                                        && let Some(lhs) = stmt.child_by_field_name("lhs")
                                        && lhs.kind() == "identifier"
                                    {
                                        visible.push(lhs);
                                    }
                                }
                            }
                            continue;
                        }
                        "assign" => "lhs",
                        "type_declaration" => "var",
                        _ => {
                            conditions::branch_bindings(self.doc, statement, &mut visible);
                            continue;
                        }
                    };
                    for write in crate::index::flow::assignments(statement) {
                        visible.extend(
                            write
                                .children_by_field_name(field, &mut write.walk())
                                .filter(|t| {
                                    matches!(t.kind(), "identifier" | "instance_var" | "class_var")
                                }),
                        );
                    }
                }
                // The most recent assignment in this scope shadows earlier ones.
                visible[start..].reverse();
            }
            if outer.kind() == "rescue"
                && let Some(error) = outer.child_by_field_name("variable")
                && error.end_byte() <= byte
            {
                visible.push(error);
            }
            if outer.is_error() && self.doc.macro_context(node) {
                // An unfinished block and the enclosing macro can share
                // one ERROR. The innermost parameter list shadows earlier ones.
                let start = visible.len();
                for list in outer
                    .named_children(&mut outer.walk())
                    .filter(|n| n.kind() == "param_list" && n.end_byte() <= byte)
                {
                    visible.extend(
                        list.named_children(&mut list.walk())
                            .filter_map(|p| p.child_by_field_name("name")),
                    );
                }
                visible[start..].reverse();
                if outer.child(0).is_some_and(|n| n.kind() == "macro") {
                    break;
                }
                continue;
            }
            let params = if outer.is_error() {
                let mut cursor = outer.walk();
                outer
                    .named_children(&mut cursor)
                    .find(|n| n.kind() == "param_list" && n.end_byte() <= byte)
            } else {
                outer.child_by_field_name("params")
            };
            if is_scope(outer.kind()) || (outer.is_error() && params.is_some()) {
                if let Some(params) = params {
                    let mut cursor = params.walk();
                    for param in params.named_children(&mut cursor) {
                        if let Some(id) = param.child_by_field_name("name") {
                            visible.push(id);
                        }
                    }
                }
                if !matches!(outer.kind(), "block" | "proc") {
                    break;
                }
            }
        }
        visible
    }

    fn binding(&self, node: Node<'a>, name: &str) -> Option<Node<'a>> {
        if let Some(def) = node.parent() {
            let field = match def.kind() {
                "param" | "fun_param" | "block_body_param" => "name",
                "rescue" => "variable",
                "assign" => "lhs",
                "type_declaration" | "macro_for" => "var",
                _ => "",
            };
            if !field.is_empty()
                && def
                    .children_by_field_name(field, &mut def.walk())
                    .any(|n| n == node)
            {
                return Some(node);
            }
        }
        self.bindings(node, node.start_byte())
            .into_iter()
            .find(|id| self.doc.source(*id) == name)
    }

    fn lineage(&self, recv: &Receiver) -> Vec<TypeRef> {
        self.method_scopes(recv)
            .into_iter()
            .filter(|scope| scope.class == recv.class)
            .map(|scope| scope.name)
            .collect()
    }

    // A metaclass inherits class methods from its superclass, but instance
    // methods from extended modules and ultimately Class. Track the side of
    // each edge so those modules can themselves include other modules.
    fn method_scopes(&self, recv: &Receiver) -> Vec<Receiver> {
        if recv.name.is_empty() {
            return vec![recv.clone()];
        }
        let key = Receiver {
            name: self.paths.resolved(&recv.name, generics::base(&recv.name)),
            class: recv.class,
        };
        if let Some(owners) = self.names.lineages.borrow().get(&key) {
            return owners.clone();
        }
        let mut owners = Vec::new();
        let mut pending = vec![key.clone()];
        while let Some(scope) = pending.pop() {
            if owners.len() >= 64 || owners.contains(&scope) {
                continue;
            }
            let Receiver { name, class } = scope;
            let mut parent = None;
            let mut fallback = match name.as_str() {
                "Reference" | "Value" | "Nil" => Some("Object"),
                "Class" => Some("Value"),
                _ => None,
            };
            let mut metaclass = false;
            let mut includes = vec![];
            for (_, index) in self.contributing(&name) {
                let Some(ids) = index.constants.get(&name) else {
                    continue;
                };
                for id in ids {
                    let d = &index.declarations[*id];
                    if d.kind == 10 {
                        // EnumType inherits Enum on both sides. The optional
                        // integer restriction only determines its storage.
                        parent = Some("Enum".into());
                    } else if let Some(base) = d.superclass() {
                        parent = Some(self.resolve_in(d.owner(), generics::base(base)));
                    }
                    if d.signature.starts_with("alias ")
                        && let Some(Summary::Named(ty)) = &d.ty
                        && !ty.contains(['|', '?'])
                    {
                        parent = Some(self.resolve_in(d.owner(), generics::base(ty)));
                    }
                    metaclass |= class && d.is_type() && !d.signature.starts_with("lib ");
                    for mixin in d.mixins(class) {
                        let module = if mixin == "self" {
                            name.clone()
                        } else {
                            self.paths
                                .typed(&self.resolve_in(&name, generics::base(mixin)))
                        };
                        includes.push(Receiver {
                            name: module,
                            class: false,
                        });
                    }
                    fallback = match (name.as_str(), d.kind) {
                        ("Object", _) => None,
                        ("Value" | "Reference" | "Class", _) => fallback,
                        (_, 23) => Some("Value"),
                        (_, 5) if d.signature.contains("class ") => Some("Reference"),
                        _ => fallback,
                    };
                }
            }
            let builtin = numbers::parent(&name).or(fallback);
            if owners.is_empty()
                && metaclass
                && self
                    .contributing("Class")
                    .any(|(_, idx)| idx.constants.contains_key("Class"))
            {
                pending.push(self.paths.member("Class"));
            }
            owners.push(Receiver { name, class });
            if let Some(parent) = parent.or_else(|| builtin.map(str::to_owned)) {
                pending.push(Receiver {
                    name: self.paths.typed(&parent),
                    class,
                });
            }
            pending.extend(includes);
        }
        self.names.lineages.borrow_mut().insert(key, owners.clone());
        owners
    }

    fn methods<'b>(
        &'b self,
        recv: &Receiver,
    ) -> impl Iterator<Item = (&'b str, &'b Declaration)> + use<'a, 'b> {
        self.method_scopes(recv)
            .into_iter()
            .flat_map(move |scope| self.owner_methods(scope.name, scope.class, false))
    }

    fn owner_methods<'b>(
        &'b self,
        name: TypeRef,
        class: bool,
        implicit: bool,
    ) -> impl Iterator<Item = (&'b str, &'b Declaration)> + use<'a, 'b> {
        let files = self.contributing(&name);
        let mut lookup = PathMap::lookup(name);
        files.flat_map(move |(uri, index)| {
            lookup(&index.methods)
                .into_iter()
                .flatten()
                .map(move |i| (*uri, &index.declarations[*i]))
                .filter(move |(_, d)| {
                    d.class_method == class || (implicit && d.macro_scope.is_some())
                })
        })
    }

    // Even a class-level call can use macros from included modules and
    // instance ancestors. Those extra scopes contribute only macros.
    fn implicit_scopes(&self, recv: &Receiver) -> Vec<(Receiver, bool)> {
        let mut scopes: Vec<_> = self
            .method_scopes(recv)
            .into_iter()
            .map(|owner| (owner, false))
            .collect();
        if recv.class {
            let mut at = 0;
            for mut owner in self.method_scopes(&Receiver {
                name: recv.name.clone(),
                class: false,
            }) {
                owner.class = true;
                if let Some(pos) = scopes.iter().position(|(s, _)| s == &owner) {
                    at = pos + 1;
                } else {
                    scopes.insert(at, (owner, true));
                    at += 1;
                }
            }
        }
        let name = generics::base(&recv.name);
        if !scopes
            .iter()
            .any(|(owner, _)| owner.name == "Object" && owner.class == recv.class)
            && self.contributing(name).any(|(_, index)| {
                index.constants.get(name).is_some_and(|ids| {
                    ids.iter().any(|&id| {
                        let d = &index.declarations[id];
                        d.kind == 2 && !d.signature.starts_with("lib ")
                    })
                })
            })
        {
            scopes.push((self.paths.member("Object.class"), true));
        }
        scopes
    }

    // Crystal stores macros on the metaclass but looks up bare calls in
    // instance scope too. A matching macro wins within one owner. A def
    // there stops the search before any macro on a parent or at top level.
    fn implicit_target(&self, recv: Receiver, expr: Node, name: &str) -> Receiver {
        let mut fallback = None;
        for (scope, macros_only) in self.implicit_scopes(&recv) {
            let mut has_method = false;
            let owner = scope.name;
            for (_, d) in self
                .owner_methods(owner.clone(), scope.class, !recv.class)
                .filter(|(_, d)| d.name == name && (!macros_only || d.macro_scope.is_some()))
            {
                if d.macro_scope.is_none() {
                    has_method = true;
                } else if crate::parameters::accepts_call(self.doc, expr, d) {
                    return Receiver {
                        name: owner,
                        class: true,
                    };
                } else if fallback.is_none() {
                    // Keep signature help available while typing arguments.
                    fallback = Some(Receiver {
                        name: owner.clone(),
                        class: true,
                    });
                }
            }
            if has_method {
                return recv;
            }
        }
        fallback.unwrap_or_else(|| self.paths.instance(""))
    }

    // &.[i] nests an index_call inside the shorthand, whereas &.items[i]
    // puts the operator on the shorthand itself. Keep the enclosing block
    // for the receiver but use the actual argument list for overloads.
    fn shorthand(expr: Node) -> Option<Node> {
        match expr.kind() {
            "implicit_object_call" => Some(expr),
            "index_call" => expr.parent().filter(|p| p.kind() == "implicit_object_call"),
            _ => None,
        }
    }

    fn read_name(&self, expr: Node, method: Node) -> &str {
        let name = self.doc.source(method);
        if expr.kind() == "index_call" || name == "[" {
            if self.doc.source(expr).ends_with('?') {
                "[]?"
            } else {
                "[]"
            }
        } else if expr.kind() == "op_assign" {
            name.strip_suffix('=').unwrap_or(name)
        } else if expr.kind() == "implicit_object_call" {
            name.trim_start_matches('.').trim_start()
        } else {
            name
        }
    }

    fn call_name(&self, expr: Node, method: Node) -> String {
        match expr.kind() {
            "assign_call" => format!("{}=", self.doc.source(method)),
            "index_call"
                if expr.parent().is_some_and(|p| {
                    p.kind() == "assign" && p.child_by_field_name("lhs") == Some(expr)
                }) =>
            {
                "[]=".into()
            }
            _ => self.read_name(expr, method).into(),
        }
    }

    // Calls, setters and index operations have different syntax but need
    // the same dispatch for navigation and for subsequent calls in a chain.
    fn dispatch(&self, expr: Node<'a>, depth: u8) -> Option<(Receiver, String, bool)> {
        if let Some(shorthand) = Self::shorthand(expr) {
            let source = self.shorthand_receiver(shorthand, depth)?;
            let name = self.read_name(expr, expr.child_by_field_name("method")?);
            return Some((source, name.into(), true));
        }
        let method = expr.child_by_field_name("method").unwrap_or(expr);
        let obj = expr.child_by_field_name("receiver");
        let mut target = match obj {
            Some(obj) => self.receiver(obj, depth + 1)?,
            // A leading :: binds a call to the top level even inside a
            // class with a method of the same name.
            None if method.prev_sibling().is_some_and(|n| n.kind() == "::") => {
                self.paths.instance("")
            }
            None => self.implicit(expr),
        };
        let name = self.call_name(expr, method);
        if name == "super" && super_calls::is_super(self.doc, expr) {
            return self.super_target(&target, expr);
        }
        if obj.is_none() && !target.name.is_empty() && name != "new" {
            target = self.implicit_target(target, expr, &name);
        }
        Some((target, name, obj.is_some_and(|o| o.kind() != "self")))
    }

    fn overrides(&self, recv: &Receiver, local: &Declaration, inherited: &Declaration) -> bool {
        use crate::index::ParameterKind::Block;
        if (local.owner() == inherited.owner() && local.class_method == inherited.class_method)
            || local.accepts_block() != inherited.accepts_block()
        {
            return false;
        }
        // An included abstract requirement can be fulfilled by an unrelated
        // superclass later in the lookup order. It cannot hide that body.
        if local.is_abstract()
            && !self
                .lineage(&Receiver {
                    name: self.paths.typed(local.owner()),
                    class: local.class_method,
                })
                .iter()
                .any(|owner| owner == inherited.owner())
        {
            return false;
        }
        // An abstract block contract describes the values yielded by the
        // implementation. The block's annotation isn't a dispatch argument.
        let contract = inherited.signature.starts_with("abstract def ");
        let arguments = |d: &Declaration| {
            d.parameters.len()
                - usize::from(contract && d.parameters.last().is_some_and(|p| p.kind == Block))
        };
        // Crystal stops at the nearest owner that covers the call. A
        // catch-all here covers even a more narrowly typed ancestor, as
        // long as it also accepts that ancestor's named arguments.
        let unrestricted = local.macro_scope.is_none()
            && inherited.macro_scope.is_none()
            && !local.signature.starts_with("abstract def ")
            && local
                .parameters
                .iter()
                .zip(&inherited.parameters)
                .all(|(a, b)| a.name == b.name && a.ty.as_deref().is_none_or(|ty| ty == UNKNOWN));
        arguments(local) == arguments(inherited)
            && local
                .parameters
                .iter()
                .zip(&inherited.parameters)
                .take(arguments(local))
                .all(|(a, b)| {
                    a.kind == b.kind
                        && (!a.required || b.required)
                        && (unrestricted
                            || a.ty == b.ty
                            || match (&a.ty, &b.ty) {
                                (Some(lhs), Some(rhs)) if contract => self
                                    .specialize(recv, local.owner(), lhs)
                                    .zip(self.specialize(recv, inherited.owner(), rhs))
                                    .is_some_and(|(left, right)| left == right),
                                _ => false,
                            })
                })
    }

    // Crystal compares the enclosing instance type to the method's owner.
    // Either may inherit the other. An enclosing type or one of its parents
    // may also share the owner's outermost namespace.
    fn accessible(&self, site: Node, d: &Declaration) -> bool {
        if !d.protected {
            return !d.private;
        }
        let mut caller = self.implicit(site);
        if caller.name.is_empty() {
            return false;
        }
        caller.class = false;
        let namespace = d.owner().split("::").next();
        self.lineage(&caller)
            .iter()
            .any(|name| name.split("::").next() == namespace)
            || self
                .lineage(&self.paths.member(d.owner()))
                .iter()
                .any(|name| name == generics::base(&caller.name))
    }

    pub(crate) fn lookup(
        &self,
        recv: &Receiver,
        name: &str,
        external: bool,
    ) -> Vec<(&str, &Declaration)> {
        if let Some(arms) = recv.alternatives(&self.paths) {
            let mut found: Vec<(&str, &Declaration)> = vec![];
            for arm in arms {
                let targets = self.lookup(&arm, name, external);
                if targets.is_empty() {
                    return vec![];
                }
                for (uri, d) in targets {
                    if !found
                        .iter()
                        .any(|(_, old)| std::ptr::eq::<Declaration>(*old, d))
                    {
                        found.push((uri, d));
                    }
                }
            }
            return found;
        }
        let mut methods: Vec<(&str, &Declaration)> = Vec::new();
        for (uri, d) in self.methods(recv).filter(|(_, d)| d.name == name) {
            // A local override hides its inherited signature, but distinct
            // overloads on ancestors remain candidates.
            if !methods
                .iter()
                .any(|(_, earlier)| self.overrides(recv, earlier, d))
            {
                methods.push((uri, d));
            }
        }
        hide_overridden_predicates(&mut methods);
        if recv.class && name == "new" {
            let instance = Receiver {
                name: recv.name.clone(),
                class: false,
            };
            // Crystal generates .new overloads from the first owner with
            // initializers. A subclass may add factories without declaring
            // initialize, but a new initializer cuts off older constructors.
            let owners = self.lineage(&instance);
            let mut ctors = Vec::new();
            for (i, owner) in owners.iter().enumerate() {
                ctors.extend(
                    self.owner_methods(owner.clone(), false, false)
                        .filter(|(_, d)| d.name == "initialize"),
                );
                if !ctors.is_empty() {
                    methods.retain(|(_, d)| owners[..=i].iter().any(|owner| owner == d.owner()));
                    break;
                }
            }
            if ctors.is_empty() && methods.is_empty() {
                // A class without an initializer gets an implicit default constructor.
                let base = generics::base(&recv.name);
                return self
                    .contributing(base)
                    .flat_map(|(uri, index)| {
                        index
                            .constants
                            .get(base)
                            .into_iter()
                            .flatten()
                            .map(move |&id| (*uri, &index.declarations[id]))
                    })
                    .filter(|(_, d)| {
                        matches!(d.kind, 5 | 23)
                            && (d.signature.starts_with("class ")
                                || d.signature.starts_with("struct "))
                    })
                    .collect();
            }
            // A specialized .new overload only replaces an initializer
            // with the same signature. Keep the others for call matching.
            for (uri, ctor) in ctors {
                if !methods.iter().any(|(_, d)| {
                    d.name == "new"
                        && d.yields == ctor.yields
                        && d.parameters.len() == ctor.parameters.len()
                        && d.parameters
                            .iter()
                            .zip(&ctor.parameters)
                            .all(|(a, b)| a.kind == b.kind && a.ty == b.ty)
                }) {
                    methods.push((uri, ctor));
                }
            }
        }
        methods
            .into_iter()
            .filter(|(_, d)| !external || !d.private)
            .collect()
    }

    fn assignment_type(
        &self,
        assign: Node<'a>,
        id: Node<'a>,
        infer: impl Fn(Node<'a>) -> Option<Receiver>,
    ) -> Option<Receiver> {
        self.assigned_value(assign, id, infer).or_else(|| {
            // The field restriction holds after every successful write.
            // Other constructor evidence may no longer describe this value.
            if id.kind() != "instance_var" {
                return None;
            }
            let owner = self.implicit(id);
            let name = self.doc.source(id);
            if owner.class {
                return None;
            }
            let (_, field) = self.field_targets(&owner, name).into_iter().next()?;
            if !field.field_restriction {
                return None;
            }
            self.field_type(&owner, name)
        })
    }

    fn assigned_value(
        &self,
        assign: Node<'a>,
        id: Node<'a>,
        infer: impl Fn(Node<'a>) -> Option<Receiver>,
    ) -> Option<Receiver> {
        let lhs = assign
            .children_by_field_name("lhs", &mut assign.walk())
            .filter(Node::is_named)
            .collect::<Vec<_>>();
        let pos = lhs.iter().position(|n| *n == id)?;
        let rhs = assign
            .children_by_field_name("rhs", &mut assign.walk())
            .filter(Node::is_named)
            .collect::<Vec<_>>();
        if lhs.len() == rhs.len() {
            return infer(rhs[pos]);
        }
        if let [tuple] = rhs.as_slice()
            && matches!(tuple.kind(), "tuple" | "array")
            && tuple.named_child_count() == lhs.len()
        {
            return infer(tuple.named_child(pos)?);
        }
        // Either a tuple literal or a call returning a tuple can supply
        // several targets. Both hover and hints must select the same slot.
        let [source] = rhs.as_slice() else {
            return None;
        };
        if lhs.iter().any(|n| n.kind() == "splat") {
            return None;
        }
        let ty = infer(*source)?;
        if ty.class {
            return None;
        }
        Some(
            self.paths
                .instance(&blocks::tuple_field(&ty.name, pos, lhs.len())?),
        )
    }

    fn call_result(&self, node: Node<'a>, depth: u8) -> Option<Receiver> {
        let Some((target, name, external)) = self.dispatch(node, depth) else {
            return self.structural_result(node);
        };
        let result = target.distribute_call(
            &self.paths,
            &name,
            node.child_by_field_name("block").is_some(),
            |arm| self.call_on(node, arm, &name, external, depth),
        );
        if let Some(block) = node
            .child_by_field_name("block")
            .filter(|n| n.kind() == "block")
        {
            return self.with_breaks(block, result);
        }
        result
    }

    fn call_on(
        &self,
        node: Node<'a>,
        target: &Receiver,
        name: &str,
        external: bool,
        depth: u8,
    ) -> Option<Receiver> {
        // Crystal exposes the dynamic class of an instance as a metaclass.
        if !target.class && name == "class" && !target.name.is_empty() {
            return Some(Receiver {
                name: target.name.clone(),
                class: true,
            });
        }
        // Primitive arithmetic is more specific than e.g. a Number
        // overload accepting a BigFloat, even if only the latter is indexed.
        if !target.class
            && numbers::parent(&target.name).is_some()
            && node
                .child_by_field_name("method")
                .is_some_and(|m| m.kind() == "operator")
            && let Some(args) = node.child_by_field_name("arguments")
            && args.named_child_count() == 1
            && let Some(rhs) = self.receiver(args.named_child(0)?, depth + 1)
            && !rhs.class
            && let Some(ty) = rhs.distribute(&self.paths, |rhs| {
                Some(
                    self.paths
                        .instance(numbers::arithmetic(&target.name, name, &rhs.name)?),
                )
            })
        {
            return Some(ty);
        }
        let mut candidates = self.call_targets(node, target, name, external);
        // Projections need an actual result. Ordinary editor lookup tolerates
        // incomplete calls and would otherwise infer from a mismatched reader.
        if Self::shorthand(node).is_some() {
            candidates.retain(|(_, d)| crate::parameters::accepts_call(self.doc, node, d));
        }
        let initializers =
            target.class && name == "new" && candidates.iter().all(|(_, d)| d.name == "initialize");
        let mut dispatch = crate::parameters::Dispatch::default();
        let matches = self.select_overloads(node, candidates, depth, &mut dispatch);
        if !target.class
            && self.has_missing_hooks()
            && let Some(expansion) = self.missing(node, target, name, external, &matches, depth)
        {
            return self.missing_result(node, expansion, depth);
        }
        // Keep useful editor candidates for a bad call, but never infer
        // a value from a declaration rejected by all known arguments.
        if dispatch.incompatible {
            return None;
        }
        let scope = super_calls::is_super(self.doc, node).then(|| self.implicit(node));
        let target = scope.as_ref().unwrap_or(target);
        let mut result = unions::Results::default();
        // An open argument cannot change what a successful initializer
        // constructs, unless the class still has type parameters to bind.
        // A factory or an uncovered concrete alternative remains partial.
        let partial = dispatch.uncovered
            || dispatch.open_input
                && (!initializers || self.type_parameters(&target.name).is_some());
        if partial {
            result.add(UNKNOWN, false)?;
        }
        if dispatch.distributed {
            for method in &matches {
                result.add_type(self.selected_result(
                    node,
                    target,
                    name,
                    std::slice::from_ref(method),
                    &dispatch,
                    depth,
                ))?;
            }
        } else {
            let agreed = self.selected_result(node, target, name, &matches, &dispatch, depth);
            if !partial {
                return agreed;
            }
            result.add_type(agreed)?;
        }
        result.finish(&self.paths)
    }

    fn selected_result(
        &self,
        node: Node<'a>,
        target: &Receiver,
        name: &str,
        matches: &[(&str, &Declaration)],
        dispatch: &crate::parameters::Dispatch,
        depth: u8,
    ) -> Option<Receiver> {
        if target.class
            && name == "new"
            && matches
                .iter()
                .all(|(_, d)| self.constructs_receiver(target, d))
        {
            let inferred = match matches {
                [(_, ctor)] => self.constructed_type(node, target, ctor, dispatch, depth + 1),
                _ => None,
            };
            return Some(Receiver {
                name: inferred
                    .map(|name| self.paths.typed(&name))
                    .unwrap_or_else(|| target.name.clone()),
                class: false,
            });
        }
        if let Some(contract) = forall::contract(matches) {
            return self.forall_result(node, target, contract, dispatch, depth + 1);
        }
        let method = Self::unique_result(matches)?;
        if method.macro_scope.is_some() && matches.len() != 1 {
            return None;
        }
        if method
            .signature
            .split_whitespace()
            .any(|word| word == "forall")
        {
            if matches.len() != 1 {
                return None;
            }
            return self.forall_result(node, target, method, dispatch, depth + 1);
        }
        if matches.len() == 1 && !method.accepts_block() && blocks::enumerable_zip(method) {
            let item = self.variadic_tuple(node, method, 0, depth, Some(target))?;
            return Some(self.paths.instance(&format!("Array({})", item.name)));
        }
        let indexed = self.call_summary_result(target, method, (node, dispatch), depth);
        // A partial body summary can identify a fallback block but miss
        // the element returned on a hit. Prefer the collection contract then.
        if (indexed.is_none()
            || matches!(&method.ty, Some(Summary::Alternatives(arms)) if arms.contains(&Summary::Unknown)))
            && !method.generated
            && let Some(ty) = self.collection_result(node, target, method, depth + 1)
        {
            return Some(ty);
        }
        // A closed-file summary may omit a calculation or the guard on a
        // returned parameter. In the current file we can query the actual
        // method, keeping a more specific call-site result when available.
        if self.expansion.is_none()
            && matches.len() == 1
            && matches[0].0 == self.uri
            && !method.generated
            && method.kind == 6
            && method.name == name
            && (indexed.is_none()
                || matches!(
                    method.ty,
                    Some(Summary::Alternatives(_) | Summary::Named(_) | Summary::Tuple(_))
                ))
            && let Some(local) = self.local_return_hint(method)
        {
            if let Some(specific) = &indexed
                && let Some(refined) = specific.fill_tuple(&self.paths, &local)
            {
                return Some(refined);
            }
            if indexed.as_ref().is_none_or(|ty| local.refines(ty)) {
                return Some(local);
            }
        }
        indexed
    }

    fn unique_result<'b>(matches: &[(&str, &'b Declaration)]) -> Option<&'b Declaration> {
        let (_, first) = *matches.first()?;
        matches
            .iter()
            .all(|(_, d)| d.ty == first.ty)
            .then_some(first)
    }

    pub(crate) fn implicit(&self, node: Node) -> Receiver {
        let mut name = self.owner(node);
        let class = match ancestors(node).find(|n| n.kind() == "method_def") {
            Some(method) => match method.child_by_field_name("class") {
                Some(owner) => {
                    if self.doc.source(owner) != "self" {
                        name = self.resolve_type(method, self.doc.source(owner));
                    }
                    true
                }
                None => false,
            },
            // Lazy accessors splice the block into a generated reader.
            // Only the declaration indexed for this exact invocation can
            // change the receiver of a type-level block.
            None => ancestors(node)
                .take_while(|n| !is_namespace(n.kind()))
                .filter(|n| n.kind() == "block")
                .find_map(|block| {
                    let call = block.parent()?;
                    if call.kind() != "call" || call.child_by_field_name("receiver").is_some() {
                        return None;
                    }
                    let full = call
                        .parent()
                        .filter(|n| n.kind() == "visibility_modifier")
                        .unwrap_or(call);
                    let index = self.files.iter().find(|(uri, _)| *uri == self.uri)?.1;
                    index.methods.get(&name)?.iter().find_map(|&i| {
                        let d = &index.declarations[i];
                        (d.generated
                            && d.kind == 6
                            && d.parameters.is_empty()
                            && d.start == full.start_byte()
                            && d.range == self.doc.span(full))
                        .then_some(d.class_method)
                    })
                })
                .or_else(|| self.host_owner().map(|owner| owner.class))
                .unwrap_or(!name.is_empty()),
        };
        Receiver {
            name: self.paths.typed(&name),
            class,
        }
    }

    // Tree-sitter treats A::B::C as one constant. The segment under the
    // cursor determines both the lookup path and the hover highlight.
    fn path_at(&self, node: Node, byte: usize) -> &str {
        let name = self.doc.source(node);
        let offset = byte.saturating_sub(node.start_byte()).min(name.len());
        let end = name[offset..].find("::").map_or(name.len(), |n| offset + n);
        &name[..end]
    }

    // A method can have a unique origin even if other required methods
    // have overrides. Use this evidence only to locate declarations.
    fn navigation_dispatch(&self, expr: Node<'a>) -> Option<(Receiver, String, bool)> {
        self.dispatch(expr, 0).or_else(|| {
            let id = self.open_parameter(expr)?;
            let target = self.solve_receiver(id, structural::Goal::Operation(expr))?;
            let name = self.call_name(expr, expr.child_by_field_name("method")?);
            Some((target, name, true))
        })
    }

    pub(crate) fn targets(&self, node: Node<'a>, byte: usize) -> Vec<(&str, &Declaration)> {
        if !matches!(
            node.kind(),
            "constant" | "identifier" | "instance_var" | "operator" | "class_var"
        ) || named_key(node)
            || in_text(node)
            || node.is_missing()
        {
            return vec![];
        }
        let name = self.doc.source(node);
        if node.kind() == "instance_var" {
            let owner = self.implicit(node);
            return if owner.class {
                vec![]
            } else {
                self.field_targets(&owner, name)
            };
        }
        if node.kind() == "constant" {
            let path = self.resolve_leaf(&self.owner(node), self.path_at(node, byte));
            return self.constant_targets(&path);
        }
        let expr = node
            .parent()
            .filter(|p| p.child_by_field_name("method") == Some(node))
            .unwrap_or(node);
        let Some((target, name, external)) = self.navigation_dispatch(expr) else {
            return vec![];
        };
        self.call_targets(expr, &target, &name, external)
    }

    fn local(&self, node: Node<'a>) -> Option<Node<'a>> {
        if node.kind() != "identifier" || named_key(node) || in_text(node) {
            return None;
        }
        if let Some(parent) = node.parent()
            && (parent.child_by_field_name("method") == Some(node)
                || (parent.kind() == "method_def"
                    && parent.child_by_field_name("name") == Some(node)))
        {
            return None;
        }
        self.binding(node, self.doc.source(node))
    }

    fn constant_targets(&self, path: &str) -> Vec<(&str, &Declaration)> {
        self.contributing(path)
            .flat_map(|(uri, index)| {
                index
                    .constants
                    .get(path)
                    .into_iter()
                    .flatten()
                    .map(|&id| (*uri, &index.declarations[id]))
            })
            .collect()
    }

    // Use the same expression as inference. Looking up a bare method name
    // here would discard its receiver, arguments and selected overload.
    fn type_at(&self, byte: usize) -> Option<(String, bool)> {
        // At the start of a literal, prefer it over the preceding token.
        // At a closing delimiter, keep the name on the left, as in [item|].
        let node = self
            .doc
            .tree
            .root_node()
            .named_descendant_for_byte_range(byte, byte)
            .filter(|n| n.start_byte() == byte)
            .or_else(|| self.token(byte))?;
        if named_key(node) || node.is_missing() || ancestors(node).any(|n| n.kind() == "require") {
            return None;
        }
        // A literal's contents belong to that literal, but a comment
        // nested in an array or tuple must never resolve to its container.
        let node = match node.kind() {
            "literal_content" | "escape_sequence" => node.parent()?,
            "comment" => return None,
            _ => node,
        };
        let in_macro = self.doc.macro_context(node);
        if node.kind() == "constant" {
            let path = self.path_at(node, byte);
            if in_macro && self.macro_kind_position(node) {
                return Some((path.to_owned(), true));
            }
            if path != self.doc.source(node) {
                return Some((self.resolve_type(node, path), false));
            }
        }
        if let Some(def) = node.parent().filter(|p| {
            matches!(p.kind(), "method_def" | "abstract_method_def" | "fun_def")
                && p.child_by_field_name("name") == Some(node)
        }) {
            let ty = match declared_spelling(self.doc, def) {
                Some(ty) => self.resolve_type(def, ty),
                None => self.hint_type(def)?.name.to_string(),
            };
            return Some((ty, false));
        }
        if !matches!(
            node.kind(),
            "identifier"
                | "operator"
                | "constant"
                | "class_var"
                | "instance_var"
                | "self"
                | "yield"
                | "index_call"
        ) && literal_spelling(self.doc, node).is_none()
        {
            return None;
        }
        let expr = node
            .parent()
            .filter(|p| p.child_by_field_name("method") == Some(node))
            .unwrap_or(node);
        if in_macro && node.kind() != "constant" {
            return Some((self.macro_type(expr, 0)?, true));
        }
        Some((self.hint_type(expr)?.name.to_string(), false))
    }

    pub(crate) fn type_definition(&self, byte: usize) -> Vec<Location> {
        let Some((name, in_macro)) = self.type_at(byte) else {
            return vec![];
        };
        let mut result = Vec::new();
        for arm in unions::members(&name) {
            if arm == UNKNOWN {
                continue;
            }
            let base = generics::base(Syntax::instance(arm).unwrap_or(arm));
            let targets = if in_macro {
                self.macro_api
                    .and_then(|api| api.type_decl(base))
                    .into_iter()
                    .collect()
            } else {
                // Follow the last alias too, unlike ordinary definition.
                self.constant_targets(&self.resolve_path("", base, true))
            };
            for (uri, d) in targets {
                if d.is_type() {
                    let location = Location::new(uri, d.selection);
                    if !result.contains(&location) {
                        result.push(location);
                    }
                }
            }
        }
        result
    }

    pub(crate) fn definition(
        &self,
        byte: usize,
        imports: impl FnOnce(&str) -> Vec<String>,
    ) -> Vec<Location> {
        let Some(node) = self.token(byte) else {
            return vec![];
        };
        if node.kind() == "yield" {
            return self.template_yield_targets(node);
        }
        if let Some(req) = ancestors(node).find(|n| n.kind() == "require")
            && let Some(string) = req.named_child(0)
        {
            let path = self.doc.source(string).trim_matches('"');
            let start = Position {
                line: 0,
                character: 0,
            };
            return imports(path)
                .into_iter()
                .map(|uri| Location::new(uri, Span { start, end: start }))
                .collect();
        }
        if let Some(id) = self.local(node) {
            return vec![Location::new(self.uri, self.doc.span(id))];
        }
        if let Some(local) = self.injected(node) {
            return vec![Location::new(local.uri, *local.span)];
        }
        if self.captured(node) {
            return self.capture_locations(self.doc.source(node), false);
        }
        self.navigation_targets(node, byte)
            .into_iter()
            .map(|(uri, d)| Location::new(uri, d.selection))
            .collect()
    }

    pub(crate) fn hover(&self, byte: usize) -> Option<Hover<'_>> {
        let node = self.token(byte)?;
        let mut docs = None;
        let content = if let Some(ty) = self.macro_local_type(node) {
            format!("{} : {ty}", self.doc.source(node))
        } else if matches!(node.kind(), "instance_var" | "class_var" | "yield")
            && let Some(ty) = self.receiver(node, 0)
        {
            format!("{} : {}", self.doc.source(node), self.type_label(Some(ty)))
        } else if self.local(node).is_some() || self.captured(node) || self.injected(node).is_some()
        {
            let recv = self.receiver(node, 0)?;
            format!(
                "{} : {}",
                self.doc.source(node),
                self.type_label(Some(recv))
            )
        } else if let Some(def) = node.parent().filter(|n| {
            matches!(n.kind(), "method_def" | "abstract_method_def")
                && n.child_by_field_name("name") == Some(node)
        }) && let Some(method) = self.declared_method(node)
        {
            docs = method.documentation.as_deref();
            self.hover_signature(method, node, Some(def))
        } else {
            let targets = self.navigation_targets(node, byte);
            docs = targets.iter().find_map(|(_, d)| d.documentation.as_deref());
            if let [(_, method)] = targets.as_slice() {
                self.hover_signature(method, node, None)
            } else {
                // Reopenings and union members can share a signature but have distinct locations.
                let mut seen = std::collections::BTreeSet::new();
                targets
                    .iter()
                    .map(|(_, d)| d.signature.as_str())
                    .filter(|signature| seen.insert(*signature))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        };
        if content.is_empty() {
            return None;
        }
        let range = if node.kind() == "constant" {
            let path = self.path_at(node, byte);
            let end = node.start_byte() + path.len();
            let leaf = path.rsplit("::").next().unwrap();
            self.doc.byte_span(end - leaf.len(), end)
        } else {
            self.doc.span(node)
        };
        Some(Hover {
            range,
            content,
            documentation: docs,
        })
    }

    fn completion_at(&self, byte: usize) -> Vec<Completion> {
        use CompletionKind::*;
        let before = &self.doc.text[..byte];
        let root = self.doc.tree.root_node();
        // Editors disagree on whether @, ? and ! belong to a word. Supply
        // the full replacement, including any suffix to the right of the caret.
        // Crystal permits every code point from U+00A0 in an identifier.
        let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c >= '\u{a0}';
        let stem = before.strip_suffix(['?', '!']).unwrap_or(before);
        let mut start = stem.trim_end_matches(word).len();
        if start == stem.len() {
            start = byte;
        }
        start = before[..start].trim_end_matches('@').len();
        let rest = self.doc.text[start..]
            .trim_start_matches('@')
            .trim_start_matches(word);
        let mut end = self.doc.text.len() - rest.len();
        if end > start && rest.starts_with(['?', '!']) && !rest.starts_with("!=") {
            end += 1;
        }
        let range = self.doc.byte_span(start, end.max(byte));
        let tail = self.doc.text[end..].trim_start_matches([' ', '\t']);
        let has_operator = tail.starts_with(['=', '<', '>']) || tail.starts_with("!=");
        let prefix = &before[start..];
        let mut items: Vec<Completion> = Vec::new();
        let mut seen = BTreeMap::<String, usize>::new();
        let mut add = |name: &str, kind: CompletionKind, detail: &str, docs: Option<&str>| {
            if !name.starts_with(prefix) {
                return;
            }
            if let Some(&i) = seen.get(name) {
                // Prefer a documented overload when a project reopens a core type.
                if let Some(text) = docs
                    && items[i].documentation.is_none()
                    && kind == Method
                    && items[i].kind == Method
                {
                    items[i].documentation = Some(text.to_owned());
                    items[i].detail = detail.to_owned();
                }
            } else {
                seen.insert(name.to_owned(), items.len());
                // A setter must not turn an existing assignment into equality
                // or change a comparison. Leave the operator and spacing intact.
                let insert = name
                    .strip_suffix('=')
                    .filter(|stem| has_operator && stem.ends_with(word))
                    .unwrap_or(name);
                items.push(Completion {
                    label: name.to_owned(),
                    kind,
                    detail: detail.to_owned(),
                    documentation: docs.map(str::to_owned),
                    edit: TextEdit {
                        span: range,
                        text: insert.to_owned(),
                    },
                });
            }
        };
        if let Some(left) = before[..start].strip_suffix('.') {
            let end = left.trim_end().len();
            if end == 0 || left.ends_with('.') {
                return vec![];
            }
            if left.ends_with('&')
                && let Some(node) = root.named_descendant_for_byte_range(end - 1, end)
                && self.doc.macro_context(node)
                && !in_text(node)
            {
                if let Some(ty) = self.shorthand_type(node, end, 0) {
                    for (_, d) in self.api_members(&ty) {
                        add(&d.name, Method, &d.signature, d.documentation.as_deref());
                    }
                }
                return items;
            }
            // A dangling dot can consume the next line as the method name.
            // Locate the expression immediately to its left even in an ERROR node.
            let Some(leaf) = self
                .doc
                .tree
                .root_node()
                .named_descendant_for_byte_range(end - 1, end)
            else {
                return vec![];
            };
            // Do not absorb the surrounding call in a bare argument (puts user.).
            let Some(obj) = ancestors(leaf)
                .take_while(|n| n.kind() != "argument_list" || n.end_byte() != end || self.doc.source(*n).ends_with(')'))
                .filter(|n| {
                    n.end_byte() == end
                        && matches!(
                            n.kind(),
                            "call"
                                | "implicit_object_call"
                                | "constant"
                                | "identifier"
                                | "instance_var"
                                | "self"
                                | "string"
                                | "integer"
                                | "float"
                                | "array" | "tuple" | "hash" | "named_tuple" | "regex"
                                | "index_call"
                                | "generic_instance_type" | "pointerof"
                                | "true" | "false" | "char" | "symbol" | "nil"
                                | "expressions" if n.kind() != "expressions" || self.doc.source(*n).starts_with('(')
                        )
                })
                .last()
            else {
                return vec![];
            };
            if self.doc.macro_context(obj) {
                for (_, d) in self.macro_members(obj) {
                    add(&d.name, Method, &d.signature, d.documentation.as_deref());
                }
                return items;
            }
            if let Some(recv) = self.receiver(obj, 0) {
                // A suggestion must be accessible on every known alternative.
                // Unknown arms retain useful candidates while editing.
                let public = |r: &Receiver| {
                    self.methods(r)
                        .filter(|(_, d)| obj.kind() == "self" || self.accessible(obj, d))
                };
                let mut arms = recv
                    .alternatives(&self.paths)
                    .unwrap_or_else(|| vec![recv.clone()])
                    .into_iter();
                let Some(first) = arms.next() else {
                    return vec![];
                };
                let mut methods: Vec<_> = public(&first).collect();
                for arm in arms {
                    let names: std::collections::BTreeSet<_> =
                        public(&arm).map(|(_, d)| &d.name).collect();
                    methods.retain(|(_, d)| names.contains(&d.name));
                }
                hide_overridden_predicates(&mut methods);
                for (_, d) in methods {
                    if d.name != "initialize" {
                        add(&d.name, Method, &d.signature, d.documentation.as_deref());
                    }
                }
                if !recv.class
                    && self
                        .files
                        .iter()
                        .any(|(_, index)| index.constants.contains_key("Object"))
                {
                    // These two casts are language operations with method syntax.
                    add(
                        "as",
                        Method,
                        "as(Type)",
                        Some("Casts the receiver to the given type. Raises if the cast fails."),
                    );
                    add(
                        "as?",
                        Method,
                        "as?(Type)",
                        Some(
                            "Casts the receiver to the given type, returning nil if the cast fails.",
                        ),
                    );
                }
                if recv.class
                    && !self.methods(&recv).any(|(_, d)| d.name == "new")
                    && let Some((_, ctor)) = self
                        .lookup(&recv, "new", true)
                        .into_iter()
                        .find(|(_, d)| self.accessible(obj, d))
                {
                    add(
                        "new",
                        Constructor,
                        &ctor.signature,
                        ctor.documentation.as_deref(),
                    );
                }
            }
        } else {
            if byte > 0
                && root
                    .named_descendant_for_byte_range(byte - 1, byte)
                    .is_some_and(in_text)
            {
                return vec![];
            }
            // Trailing whitespace belongs to the outer syntax node. Anchor
            // completion to the preceding statement list when still inside it.
            let last = before.trim_end().len();
            let context = last
                .checked_sub(1)
                .filter(|_| last < byte)
                .and_then(|i| root.named_descendant_for_byte_range(i, last))
                .and_then(|prev| {
                    ancestors(prev).find(|n| {
                        matches!(n.kind(), "expressions" | "then")
                            && (last..=byte).contains(&n.end_byte())
                    })
                })
                .or_else(|| self.token(byte));
            let namespace = before[..start].strip_suffix("::").map(|left| {
                let offset = left.trim_end_matches(|c| word(c) || c == ':').len();
                let scope = &left[offset..];
                if scope.is_empty() {
                    String::new()
                } else {
                    context.map_or_else(
                        || scope.to_string(),
                        |n| self.resolve_path(&self.owner(n), scope, true),
                    )
                }
            });
            let macro_node = context.filter(|n| self.doc.macro_context(*n));
            if let Some(node) = macro_node {
                if self.macro_kind_position(node) {
                    if let Some(api) = self.macro_api
                        && namespace.as_deref().unwrap_or("").is_empty()
                    {
                        for (_, d) in api.types() {
                            add(&d.name, Class, &d.signature, d.documentation.as_deref());
                        }
                    }
                    return items;
                }
                if namespace.is_none() {
                    for (name, ty) in macro_editor::VARIABLES {
                        add(name, Variable, ty, None);
                    }
                    for id in self.bindings(node, byte) {
                        let ty = self.macro_local_type(id);
                        add(
                            self.doc.source(id),
                            Variable,
                            ty.as_deref().unwrap_or("macro variable"),
                            None,
                        );
                    }
                    if let Some(api) = self.macro_api {
                        for (_, d) in api.methods("Crystal::Macros") {
                            add(&d.name, Method, &d.signature, d.documentation.as_deref());
                        }
                    }
                }
            }
            if namespace.is_none() && !prefix.is_empty() {
                for (literal, ty) in [("true", "Bool"), ("false", "Bool"), ("nil", "Nil")] {
                    add(literal, Literal, ty, Some("Crystal literal"));
                }
            }
            let owner = context.map(|node| {
                if namespace.is_none() && macro_node.is_none() {
                    for id in self.bindings(node, byte) {
                        add(self.doc.source(id), Variable, "local", None);
                    }
                    for (name, local) in self.macro_locals(node) {
                        add(
                            name,
                            Variable,
                            local.ty.as_ref().map_or("macro local", |r| r.name.as_str()),
                            None,
                        );
                    }
                    if let Some(host) = self.hosts.first() {
                        for name in host.locals.keys() {
                            if self.hosts.iter().all(|site| site.locals.contains_key(name)) {
                                add(name, Variable, "template local", None);
                            }
                        }
                    }
                }
                self.implicit(node)
            });
            if namespace.is_none()
                && let Some(recv) = &owner
                && !recv.name.is_empty()
            {
                for (scope, macros_only) in self.implicit_scopes(recv) {
                    let mut items = self
                        .owner_methods(scope.name, scope.class, !recv.class)
                        .filter(|(_, d)| {
                            d.name.starts_with(prefix)
                                && ((!macros_only && macro_node.is_none())
                                    || d.macro_scope.is_some())
                        })
                        .collect::<Vec<_>>();
                    items.sort_by_key(|(_, d)| d.macro_scope.is_none());
                    for (_, d) in items {
                        add(&d.name, Method, &d.signature, d.documentation.as_deref());
                    }
                }
            }
            for (_, d) in self.declarations() {
                if constant(d) {
                    let path = d.qualified();
                    let (parent, leaf) = path.rsplit_once("::").unwrap_or(("", &path));
                    let visible = if let Some(ref scope) = namespace {
                        parent == scope
                    } else {
                        parent.is_empty()
                            || owner.as_ref().is_some_and(|o| {
                                o.name == parent
                                    || o.name
                                        .strip_prefix(parent)
                                        .is_some_and(|tail| tail.starts_with("::"))
                            })
                    };
                    if visible {
                        let kind = match d.kind {
                            2 => Module,
                            10 => Enum,
                            14 => Constant,
                            22 => EnumMember,
                            23 => Struct,
                            _ => Class,
                        };
                        add(leaf, kind, &d.signature, d.documentation.as_deref());
                    }
                } else if macro_node.is_some() && d.macro_scope.is_none() {
                    continue;
                } else if let Some(scope) = &namespace {
                    if scope.is_empty() && d.owner().is_empty() && d.callable() {
                        add(&d.name, Method, &d.signature, d.documentation.as_deref());
                    }
                } else if d.kind == 8
                    && owner
                        .as_ref()
                        .is_some_and(|r| !r.class && r.name == d.owner())
                {
                    add(&d.name, Field, &d.signature, d.documentation.as_deref());
                } else if d.callable() && d.owner().is_empty() && owner.is_some() {
                    add(&d.name, Method, &d.signature, d.documentation.as_deref());
                }
            }
        }
        items
    }
}
