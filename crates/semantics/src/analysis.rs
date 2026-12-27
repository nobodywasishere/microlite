use microlite_index::DeclarationKind;
use std::borrow::Cow;
mod blocks;
mod collections;
mod conditions;
mod declared_checks;
mod ffi;
mod fields;
mod forall;
pub(crate) use forall::free_parameter;
use microlite_types::Limits;
mod generics;
mod hint_params;
pub mod hints;
mod implementation;
pub mod inference;
pub mod macro_api;
mod macro_editor;
pub use macro_editor::VARIABLES as MACRO_VARIABLES;
mod macros;
mod members;
mod method_returns;
mod missing;
mod outcome;
pub use outcome::{Outcome, Reason};
mod owners;
mod problem;
pub use owners::Owners;
pub use problem::Problem;
pub mod references;
mod returns;
mod semantic;
mod structural;
pub(crate) mod super_calls;
pub(crate) mod templates;
mod variables;
use crate::{
    document::{Document, Position, Span},
    index::{
        Declaration, PathMap, Summary, declared_spelling,
        flow::{binding_parent, write_target},
        literal_spelling, qualify,
    },
    syntax::{ancestors, in_text, is_namespace, is_scope},
    types::{
        Receiver, TypeRef, numbers,
        parse::Syntax,
        unions::{self, UNKNOWN},
    },
};
use microlite_types::traced_type;
use std::collections::BTreeMap;
use tree_sitter::Node;

#[derive(Clone, PartialEq, Eq, serde::Serialize)]
pub struct Location {
    pub uri: String,
    pub range: Span,
}

impl Location {
    pub fn new(uri: impl Into<String>, range: Span) -> Self {
        Self {
            uri: uri.into(),
            range,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TypeSource {
    Declared,
    Inferred,
    Macro,
    Specialization,
    Unknown,
}

/// A type under the active program, before compact display formatting.
/// An example specialization is useful for navigation but is not a
/// declaration-site restriction.
pub struct TypeEvidence {
    pub ty: TypeRef,
    pub source: TypeSource,
    pub specialization: Option<String>,
}

impl TypeEvidence {
    fn new(ty: TypeRef, source: TypeSource) -> Self {
        Self {
            ty,
            source,
            specialization: None,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Options {
    pub compact_unknowns: bool,
    /// Read calls in the same file to type a parameter. Off by default:
    /// a reference search parses only part of a closed file, and nested
    /// documents cannot see edits to the file they came from.
    pub sample_callers: bool,
    renaming: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            compact_unknowns: true,
            sample_callers: false,
            renaming: false,
        }
    }
}

// Node identities and declaration borrows are valid for one snapshot.
// Only complete expression slots may escape through CachedTypes.
#[derive(Default)]
pub(crate) struct Queries<'a> {
    macro_types: outcome::Memo<(usize, u8), Option<String>>,
    names: owners::Names<'a>,
    aliases: std::cell::RefCell<BTreeMap<String, Option<generics::Alias>>>,
    branch_bindings: std::cell::RefCell<std::collections::HashMap<usize, Vec<Node<'a>>>>,
    hint_calls: std::cell::OnceCell<BTreeMap<&'a str, Vec<Node<'a>>>>,
    variables:
        std::cell::RefCell<std::collections::HashMap<usize, std::rc::Rc<variables::Variables<'a>>>>,
    typed_fields: std::cell::OnceCell<std::collections::BTreeSet<(&'a str, &'a str)>>,
    inference: inference::Inference<'a>,
    structural: structural::Evidence<'a>,
    pub(crate) dependencies: outcome::Dependencies,
    pub(crate) solver_budget: std::cell::RefCell<crate::parameters::coverage::Budget>,
    local_bodies: method_returns::LocalBodies<'a>,
    missing_hooks: std::cell::OnceCell<bool>,
    // Owners and names this query looked up, shared with nested queries.
    pub(crate) deps: std::rc::Rc<std::cell::RefCell<inference::Deps>>,
    // The member names being looked up, so owners record only those.
    pub(crate) lookup_names: std::cell::RefCell<Vec<Box<str>>>,
}

pub struct Ctx<'a> {
    pub doc: &'a Document,
    pub uri: &'a str,
    pub program: crate::world::Program<'a>,
    pub options: Options,
    pub cancelled: &'a dyn Fn() -> bool,
    pub(crate) queries: Queries<'a>,
    // Synthesized types live with the query. Never add a speculative
    // receiver or expansion to the workspace's persistent path table.
    pub(crate) paths: crate::types::Interner,
    pub(crate) macro_api: Option<&'a macro_api::MacroApi>,
    expansion: Option<macros::Expansion<'a>>,
    hosts: Vec<templates::Host>,
    visible: Option<owners::Visible<'a>>,
}

pub fn constant(d: &Declaration) -> bool {
    d.is_type()
        || matches!(
            d.kind,
            DeclarationKind::Constant | DeclarationKind::EnumMember
        )
}

// A reopened enum can supply its own zero-argument method in another
// file. Suppress the generated one before merging completion documentation.
fn hide_overridden_enum_methods(methods: &mut Vec<(&str, &Declaration)>) {
    if !methods.iter().any(|(_, d)| d.implicit_enum_method) {
        return;
    }
    let explicit = methods
        .iter()
        .filter(|(_, d)| !d.generated && d.parameters.is_empty() && !d.yields)
        .map(|(_, d)| (d.owner(), d.name.as_str()))
        .collect::<std::collections::BTreeSet<_>>();
    methods.retain(|(_, d)| {
        !d.implicit_enum_method || !explicit.contains(&(d.owner(), d.name.as_str()))
    });
}

// How many concrete bodies Go to Definition lists after an abstract method.
const LISTED_BODIES: usize = 4;

fn named_key(node: Node) -> bool {
    node.parent().is_some_and(|parent| {
        parent.kind() == "named_expr" && parent.child_by_field_name("name") == Some(node)
    })
}

impl<'a> Ctx<'a> {
    pub fn new(
        uri: &'a str,
        doc: &'a Document,
        files: crate::world::Scope<'a>,
        target: &'a crate::target::Target,
    ) -> Self {
        Self {
            uri,
            doc,
            program: crate::world::Program {
                files,
                target,
                inputs: None,
                method_evidence: None,
            },
            options: Default::default(),
            cancelled: &|| false,
            queries: Default::default(),
            paths: Default::default(),
            expansion: None,
            macro_api: None,
            visible: None,
            hosts: vec![],
        }
    }

    pub fn prepare_request(
        &mut self,
        snapshot: &crate::world::Snapshot,
        inputs: Option<crate::macros::Inputs<'a>>,
        macro_api: &'a macro_api::MacroApi,
        renaming: bool,
    ) {
        self.program.inputs = inputs;
        self.macro_api = Some(macro_api);
        self.options.renaming = renaming;
        self.load_hosts(snapshot);
    }

    // Captures and layout results must use the same inference rules as
    // the request, even when following nested templates or macro wrappers.
    pub(super) fn nested<'b>(&self, uri: &'b str, doc: &'b Document) -> Ctx<'b>
    where
        'a: 'b,
    {
        let mut child = Ctx::new(uri, doc, self.program.files.clone(), self.program.target);
        child.paths = self.paths.clone();
        child.program.inputs = self.program.inputs;
        child.queries.names.program = self.queries.names.program;
        child.queries.inference.constants = self.queries.inference.constants.clone();
        child.queries.deps = self.queries.deps.clone();
        child.options.renaming = self.options.renaming;
        child
    }

    // Nested trees have independent expression slots. Their caller still
    // relies on the evidence used to infer a generated result or a capture.
    fn depend_on(&self, child: &Ctx<'_>) {
        self.queries
            .dependencies
            .read(child.queries.dependencies.status());
    }

    pub fn token(&self, byte: usize) -> Option<Node<'a>> {
        let root = self.doc.tree.root_node();
        let at = root.named_descendant_for_byte_range(byte, byte);
        if at.is_some_and(|n| {
            matches!(
                n.kind(),
                "identifier"
                    | "constant"
                    | "instance_var"
                    | "class_var"
                    | "pseudo_constant"
                    | "self"
                    | "yield"
                    | "operator"
            )
        }) {
            return at;
        }
        byte.checked_sub(1)
            .and_then(|i| root.named_descendant_for_byte_range(i, byte))
            .or(at)
    }

    pub fn declarations(&self) -> impl Iterator<Item = (&str, &Declaration)> {
        self.program
            .files
            .iter()
            .flat_map(|(uri, idx)| idx.declarations.iter().map(move |d| (*uri, d)))
    }

    // A summarized method still sees private definitions in the file
    // where it was written, even when invoked from another document.
    fn declaration_uri(&self, method: &Declaration) -> &str {
        self.program
            .files
            .iter()
            .find(|(_, index)| {
                index
                    .declarations
                    .as_ptr_range()
                    .contains(&std::ptr::from_ref(method))
            })
            .map_or(self.uri, |(uri, _)| *uri)
    }

    fn owner(&self, node: Node) -> String {
        let name = crate::index::lexical_owner(self.doc, node);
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
                if d.is_alias()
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
        self.queries
            .dependencies
            .memo(&self.queries.names.paths, key, |_| {
                traced_type!(self.uncached_path(owner, name, namespace, true))
            })
    }

    fn has_constant(&self, path: &str) -> bool {
        let mut lookup = PathMap::lookup(path);
        self.contributing(path)
            .any(|(_, index)| lookup(&index.constants).is_some())
    }

    fn qualify_path(&self, owner: &str, path: &str, search_parents: bool) -> String {
        let base = Syntax::path_head(path);
        let first = base.split("::").next().unwrap();
        let declares = |scope: &str| {
            self.has_constant(&qualify(scope, first))
                || (base != first && self.has_constant(&qualify(scope, base)))
        };
        let mut scope = owner;
        loop {
            if declares(scope) {
                return qualify(scope, path);
            }
            let (outer, local) = scope.rsplit_once("::").unwrap_or(("", scope));
            // Crystal checks the type itself, then its ancestors, before
            // the enclosing namespace. Never search a parent's namespace.
            if search_parents && first.starts_with(char::is_uppercase) {
                if scope == owner && local == first {
                    return qualify(outer, path);
                }
                for parent in self
                    .method_scopes(&self.paths.instance(scope))
                    .into_iter()
                    .skip(1)
                {
                    if declares(&parent.name) {
                        return qualify(&parent.name, path);
                    }
                }
            }
            // Top-level includes belong to the empty scope. A directly
            // declared constant there still wins over every include.
            if scope.is_empty() {
                return path.to_owned();
            }
            scope = outer;
        }
    }

    fn uncached_path(
        &self,
        owner: &str,
        name: &str,
        namespace: bool,
        search_parents: bool,
    ) -> String {
        let mut path = name.to_owned();
        let mut scope = owner;
        let mut visited = Vec::new();
        'resolve: for _ in 0..Limits::ALIASES {
            if path.starts_with("::") {
                scope = "";
                path = path.trim_start_matches("::").to_owned();
            }
            let qualified = self.qualify_path(scope, &path, search_parents);
            let base = Syntax::path_head(&qualified);
            // A qualified path can cross an included namespace. Search
            // the nearest declared prefix only, respecting local shadows.
            // Lineage construction itself must stay purely lexical.
            if search_parents
                && base.contains("::")
                && !self.has_constant(base)
                && let Some((end, _)) = base
                    .rmatch_indices("::")
                    .find(|(end, _)| self.has_constant(&base[..*end]))
            {
                // Bind one segment at a time. An earlier include cannot
                // supply a missing child of a later include's namespace.
                let prefix = &base[..end];
                let next = base[end + 2..].split("::").next().unwrap();
                for parent in self
                    .method_scopes(&self.paths.instance(prefix))
                    .into_iter()
                    .skip(1)
                {
                    if self.has_constant(&qualify(&parent.name, next)) {
                        path = qualify(&parent.name, &qualified[end + 2..]);
                        scope = "";
                        continue 'resolve;
                    }
                }
            }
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
        Limits::hit("ALIASES");
        path
    }

    // Tree-sitter can keep the parameters and statements of an unfinished
    // method directly under ERROR. Respect their scope just like a method.
    pub fn bindings(&self, node: Node<'a>, byte: usize) -> Vec<Node<'a>> {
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
            if outer.kind() == "rescue"
                && let Some(error) = outer.child_by_field_name("variable")
                && error.end_byte() <= byte
            {
                visible.push(error);
            }
            let body = match outer.kind() {
                "expressions" | "then" | "ERROR" => Some(outer),
                "rescue" | "ensure" => outer.parent().and_then(|n| n.child_by_field_name("body")),
                _ => crate::index::flow::successful_body(outer),
            };
            if let Some(body) = body {
                let start = visible.len();
                let mut cursor = body.walk();
                for statement in body.named_children(&mut cursor) {
                    if statement.end_byte() > byte {
                        break;
                    }
                    ffi::out_bindings(statement, &mut visible);
                    let statement =
                        crate::index::flow::protected_write(statement).unwrap_or(statement);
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
                        "assign" | "op_assign" => "lhs",
                        "type_declaration" => "var",
                        _ => {
                            self.branch_bindings(statement, &mut visible);
                            continue;
                        }
                    };
                    for write in crate::index::flow::assignments(statement) {
                        visible.extend(
                            write
                                .children_by_field_name(field, &mut write.walk())
                                .map(write_target)
                                .filter(|t| {
                                    t.kind() == "identifier"
                                        || matches!(t.kind(), "instance_var" | "class_var")
                                            && (write.kind() != "op_assign"
                                                || crate::index::logical_assignment(
                                                    self.doc, write,
                                                ) == Some(false))
                                }),
                        );
                    }
                }
                // The most recent assignment in this scope shadows earlier ones.
                visible[start..].reverse();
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
        if let Some(def) = binding_parent(node) {
            let field = match def.kind() {
                kind if hints::parameter(kind) || kind == "fun_param" => "name",
                "out" if node.kind() == "identifier" => return Some(node),
                "rescue" => "variable",
                "assign" => "lhs",
                "type_declaration" | "macro_for" => "var",
                _ => "",
            };
            if !field.is_empty()
                && def
                    .children_by_field_name(field, &mut def.walk())
                    .any(|n| write_target(n) == node)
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
        let key = Receiver {
            name: self.paths.resolved(&recv.name, generics::base(&recv.name)),
            class: recv.class,
        };
        let names = &self.queries.names;
        // A previous include can itself depend on earlier includes. Guard
        // the memo before descending, even for a cyclic, unfinished program.
        if names.resolving.borrow().contains(&key)
            || Limits::reached(
                "ANCESTORS",
                names.resolving.borrow().len() >= Limits::ANCESTORS,
            )
        {
            return vec![key];
        }
        self.queries.dependencies.memo(&names.lineages, key, |key| {
            names.resolving.borrow_mut().push(key.clone());
            let scopes = self.uncached_scopes(key);
            names.resolving.borrow_mut().pop();
            scopes
        })
    }

    // While building a lineage, searching the owner's full method scopes
    // would re-enter this query and make later includes visible too early.
    fn mixin_path(
        &self,
        owner: &str,
        mixin: &str,
        previous: &[Receiver],
        superclass: Option<&str>,
    ) -> String {
        let path = generics::base(mixin);
        if !path.starts_with("::") {
            let first = path.split("::").next().unwrap();
            let declares = |scope: &str| self.has_constant(&qualify(scope, first));
            if !declares(owner)
                && let Some(scope) = previous
                    .iter()
                    .rev()
                    .cloned()
                    .chain(superclass.map(|parent| self.paths.instance(parent)))
                    .flat_map(|ancestor| self.method_scopes(&ancestor))
                    .find(|scope| declares(&scope.name))
            {
                return self.uncached_path("", &qualify(&scope.name, path), false, false);
            }
        }
        self.uncached_path(owner, path, false, false)
    }

    fn uncached_scopes(&self, key: &Receiver) -> Vec<Receiver> {
        // Superclasses and aliases are resolved outside the new type.
        let edge =
            |owner: &str, ty: &str| self.uncached_path(owner, generics::base(ty), false, false);
        let mut owners = Vec::new();
        let mut pending = vec![key.clone()];
        while let Some(scope) = pending.pop() {
            if owners.contains(&scope)
                || Limits::reached("OWNER_SCOPES", owners.len() >= Limits::OWNER_SCOPES)
            {
                continue;
            }
            if scope.name.is_empty() {
                if !scope.class {
                    let mut includes = Vec::new();
                    for module in self.global_includes() {
                        let path = self.mixin_path("", module, &includes, None);
                        includes.push(self.paths.instance(&path));
                    }
                    pending.extend(includes);
                }
                owners.push(scope);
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
                    if d.kind == DeclarationKind::Enum {
                        // EnumType inherits Enum on both sides. The optional
                        // integer restriction only determines its storage.
                        parent = Some("Enum".into());
                    } else if let Some(base) = d.superclass() {
                        parent = Some(edge(d.owner(), base));
                    }
                    if d.is_alias()
                        && let Some(Summary::Named(ty)) = &d.ty
                        && !ty.contains(['|', '?'])
                    {
                        parent = Some(edge(d.owner(), ty));
                    }
                    metaclass |= class && d.is_type() && !d.is_lib();
                    for mixin in d.mixins(class) {
                        let module = if mixin == "self" {
                            name.clone()
                        } else {
                            self.paths.typed(&self.mixin_path(
                                &name,
                                mixin,
                                &includes,
                                parent.as_deref(),
                            ))
                        };
                        includes.push(Receiver {
                            name: module,
                            class: false,
                        });
                    }
                    fallback = match (name.as_str(), d.kind) {
                        ("Object", _) => None,
                        ("Value" | "Reference" | "Class", _) => fallback,
                        // A module restriction represents an implementing
                        // object. Never insert Object ahead of a concrete
                        // class's superclass when walking its mixins.
                        (_, DeclarationKind::Module)
                            if owners.is_empty() && !class && !d.is_lib() =>
                        {
                            Some("Object")
                        }
                        (_, DeclarationKind::Struct) => Some("Value"),
                        (_, DeclarationKind::Class) if d.is_class() => Some("Reference"),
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
                        d.kind == DeclarationKind::Module && !d.is_lib()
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

    // The compiler normalizes a < b < c to a < b && b < c. Use the
    // middle operand to look up the second operator, including navigation.
    // Parentheses put an expressions node between the two calls.
    fn comparison_chain(&self, expr: Node<'a>, name: &str) -> Option<(Node<'a>, Node<'a>)> {
        let comparison = |op: &str| matches!(op, "<" | "<=" | ">" | ">=" | "==" | "!=" | "===");
        if !comparison(name) {
            return None;
        }
        let left = expr.child_by_field_name("receiver")?;
        if left.kind() != "call"
            || !comparison(self.doc.source(left.child_by_field_name("method")?))
        {
            return None;
        }
        let call = crate::parameters::Call::from_expr(self.doc, left)?;
        let [middle] = call.args.as_slice() else {
            return None;
        };
        Some((left, middle.value()))
    }

    // Calls, setters and index operations have different syntax but need
    // the same dispatch for navigation and for subsequent calls in a chain.
    fn dispatch(&self, expr: Node<'a>, depth: u8) -> Option<(Receiver, String, bool)> {
        if expr.kind() == "op_assign" {
            let call = crate::parameters::Call::from_expr(self.doc, expr)?;
            let target = self.receiver(expr.child_by_field_name("lhs")?, depth + 1)?;
            return Some((target, self.call_name(expr, call.method), true));
        }
        if let Some(shorthand) = Self::shorthand(expr) {
            let source = self.shorthand_receiver(shorthand, depth)?;
            let name = self.read_name(expr, expr.child_by_field_name("method")?);
            return Some((source, name.into(), true));
        }
        let method = expr.child_by_field_name("method").unwrap_or(expr);
        let name = self.call_name(expr, method);
        let obj = self
            .comparison_chain(expr, &name)
            .map(|(_, middle)| middle)
            .or_else(|| expr.child_by_field_name("receiver"));
        let mut target = match obj {
            Some(obj) => self.receiver(obj, depth + 1)?,
            // A leading :: binds a call to the top level even inside a
            // class with a method of the same name.
            None if method.prev_sibling().is_some_and(|n| n.kind() == "::") => {
                self.paths.instance("")
            }
            None => self.implicit(expr),
        };
        if name == "super" && super_calls::is_super(self.doc, expr) {
            return self.super_target(&target, expr);
        }
        if obj.is_none() && !target.name.is_empty() && name != "new" {
            target = self.implicit_target(target, expr, &name);
            // A same-named method only shadows a top-level def if the
            // receiver's overloads can actually accept this bare call.
            if !target.name.is_empty()
                && let Some(call) = crate::parameters::Call::from_expr(self.doc, expr)
                && self.methods(&self.paths.instance("")).any(|(uri, d)| {
                    d.name == name
                        && (!d.private || uri == self.uri)
                        && d.macro_scope.is_none()
                        && self.viable(&call, d, depth)
                })
                && !self
                    .lookup(&target, &name, false)
                    .iter()
                    .any(|(_, d)| self.viable(&call, d, depth))
            {
                target = self.paths.instance("");
            }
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
        // Block presence matters. The annotation describes values yielded
        // by the implementation and is never itself a dispatch argument.
        let contract = inherited.is_abstract();
        let arguments = |d: &Declaration| {
            d.parameters.len() - usize::from(d.parameters.last().is_some_and(|p| p.kind == Block))
        };
        // Crystal stops at the nearest owner that covers the call. A
        // catch-all here covers even a more narrowly typed ancestor, as
        // long as it also accepts that ancestor's named arguments.
        let unrestricted = local.macro_scope.is_none()
            && inherited.macro_scope.is_none()
            && !local.is_abstract()
            && local
                .parameters
                .iter()
                .zip(&inherited.parameters)
                .take(arguments(local))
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
        let candidates: Vec<_> = self.looking_up(name, || {
            self.methods(recv).filter(|(_, d)| d.name == name).collect()
        });
        for (uri, d) in candidates {
            // A local override hides its inherited signature, but distinct
            // overloads on ancestors remain candidates.
            if !methods
                .iter()
                .any(|(_, earlier)| self.overrides(recv, earlier, d))
            {
                methods.push((uri, d));
            }
        }
        hide_overridden_enum_methods(&mut methods);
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
                ctors.extend(self.looking_up("initialize", || {
                    self.owner_methods(owner.clone(), false, false)
                        .filter(|(_, d)| d.name == "initialize")
                        .collect::<Vec<_>>()
                }));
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
                    .filter(|(_, d)| !d.is_abstract() && (d.is_class() || d.is_struct()))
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
            if !matches!(id.kind(), "instance_var" | "class_var") {
                return None;
            }
            let owner = self.implicit(id);
            let name = self.doc.source(id);
            if owner.class && id.kind() == "instance_var" {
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
        use crate::index::flow::{Assigned, assigned};
        let (target, rhs) = match assigned(assign, id)? {
            Assigned::Direct(value) => return infer(value),
            Assigned::Unpack(target, rhs) => (target, rhs),
        };
        // Crystal packs a parallel RHS into a tuple for a splat. A single
        // expression (including a call) supplies its own collection type.
        let ty = if let [source] = rhs.as_slice() {
            let ty = infer(*source)?;
            if ty.class {
                return None;
            }
            ty.name
        } else {
            let fields = rhs
                .into_iter()
                .map(|n| crate::types::display(infer(n)))
                .collect::<Vec<_>>();
            let name = format!("Tuple({})", fields.join(", "));
            Limits::fits_type(&name).then(|| self.paths.typed(&name))?
        };
        let field = target.project(&ty)?;
        Some(self.paths.member(&field))
    }

    fn call_result(&self, node: Node<'a>, depth: u8) -> Option<Receiver> {
        let Some((target, name, external)) = self.dispatch(node, depth) else {
            return self.structural_result(node);
        };
        // Callers outside this file still pass a tuple to a splat.
        let target = match node
            .child_by_field_name("receiver")
            .filter(|_| target.name.has_unknown_arm())
            .and_then(|recv| self.splat_container(recv))
        {
            Some(container) => {
                let mut arms = unions::Results::new(&self.paths);
                for arm in unions::members(&target.name) {
                    arms.add(if arm == UNKNOWN { container } else { arm }, false)?;
                }
                arms.finish()?
            }
            None => target,
        };
        let arity = if matches!(name.as_str(), "call" | "not_nil!") {
            crate::parameters::Call::expanded(self.doc, node).map(|call| call.args.len())
        } else {
            None
        };
        let result = target.distribute_call(
            &self.paths,
            &name,
            arity,
            node.child_by_field_name("block").is_some(),
            |arm| self.call_on(node, arm, &name, external, depth),
        );
        // An abstract method without a return type says nothing about its
        // result, but the implementations an open receiver allows may agree.
        let result = if target.name.has_unknown_arm()
            && result.as_ref().is_none_or(|ty| ty.name.is_unknown())
        {
            self.structural_result(node).or(result)
        } else {
            result
        };
        if let Some((left, _)) = self.comparison_chain(node, &name) {
            let left = self.receiver(left, depth + 1)?;
            let right = result?;
            return unions::logical(&self.paths, Some(left), true, || Some(right));
        }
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
        if !target.class
            && matches!(name, "[]" | "[]?")
            && node.child_by_field_name("block").is_none()
            && let Some(args) = node.child_by_field_name("arguments")
            && args.named_child_count() == 1
            && let Some(ty) = target
                .name
                .tuple_element(self.doc.source(args.named_child(0)?), name == "[]?")
        {
            return Some(self.paths.member(&ty));
        }
        // Primitive arithmetic is more specific than e.g. a Number
        // overload accepting a BigFloat, even if only the latter is indexed.
        if !target.class
            && (target.name == "Number" || numbers::parent(&target.name).is_some())
            && let Some(call) = crate::parameters::Call::from_expr(self.doc, node)
            && call.method.kind() == "operator"
            && let [arg] = call.args.as_slice()
            && let Some(rhs) = self.receiver(arg.node, depth + 1)
            && !rhs.class
            && let Some(ty) = rhs.distribute(&self.paths, |rhs| {
                if let Some(ty) = numbers::arithmetic(&target.name, name, &rhs.name) {
                    return Some(self.paths.instance(ty));
                }
                Some(self.paths.instance(&numbers::abstract_arithmetic(
                    &target.name,
                    name,
                    &rhs.name,
                )?))
            })
        {
            return Some(ty);
        }
        let mut candidates = self.call_targets(node, target, name, external);
        // Before the SDK is available, compare against the normalized
        // receiver as well. The syntactic left side can itself be a Bool.
        if candidates.is_empty()
            && !target.class
            && matches!(name, "==" | "!=" | "<" | "<=" | ">" | ">=" | "+")
            && let Some(args) = node.child_by_field_name("arguments")
            && args.named_child_count() == 1
            && self.receiver(args.named_child(0)?, depth + 1).as_ref() == Some(target)
        {
            match name {
                "+" if target.name == "String" => return Some(target.clone()),
                "==" | "!=" => return Some(self.paths.instance("Bool")),
                "<" | "<=" | ">" | ">=" if matches!(target.name.as_str(), "String" | "Char") => {
                    return Some(self.paths.instance("Bool"));
                }
                _ => {}
            }
        }
        // Projections need an actual result. Ordinary editor lookup tolerates
        // incomplete calls and would otherwise infer from a mismatched reader.
        if Self::shorthand(node).is_some() {
            candidates.retain(|(_, d)| crate::parameters::accepts_call(self.doc, node, d));
        }
        // An open argument could select a different factory, but cannot
        // supply a missing block, positional argument or named label.
        let initializers = target.class
            && name == "new"
            && candidates.iter().all(|(_, d)| {
                d.name == "initialize" || !crate::parameters::accepts_call(self.doc, node, d)
            });
        let crate::parameters::ResolvedCall {
            targets: matches,
            dispatch,
        } = self.resolve_call(node, candidates, depth);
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
        let mut result = unions::Results::new(&self.paths);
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
            if let [(_, method)] = matches.as_slice()
                && !target.class
                && scope.is_none()
                && method.return_slot.is_some()
                && !method.private
                && self.is_abstract_type(&target.name)
            {
                self.add_override_results(target, method, &mut result, depth)?;
            } else if !partial {
                return agreed;
            }
            result.add_type(agreed)?;
        }
        result.finish()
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
        // On an uninstantiated generic type, bind its parameters from the
        // arguments and block, then answer for the bound type.
        if target.class
            && let [(_, method)] = matches
            && let Some(bound) = self.constructed_type(node, target, method, dispatch, depth + 1)
            && !forall::any_name(&bound, |part| part == UNKNOWN)
        {
            let target = Receiver {
                name: self.paths.typed(&bound),
                class: true,
            };
            return self.selected_result(node, &target, name, matches, dispatch, depth + 1);
        }
        let mut budget = Limits::summary_budget(depth)?;
        if self.constructs_receiver(target, name, matches.iter().map(|&(_, d)| d), &mut budget) {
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
        // Agreement and inherited contracts inspect the whole overload set.
        self.queries
            .dependencies
            .read_summary(matches.iter().any(|(_, d)| d.summary().1));
        if let [(_, implementation)] = matches
            && implementation.yields
            && let Some(contract) = forall::contract(self, target, implementation)
        {
            self.queries.dependencies.read_summary(contract.summary().1);
            return self.forall_result(node, target, contract, dispatch, depth + 1);
        }
        let Some(method) = self.unique_result(matches) else {
            // Equivalent results can arise from different bodies. Reuse
            // only a result every overload proves without call inputs.
            if matches.iter().any(|(_, d)| d.macro_scope.is_some()) {
                return None;
            }
            return self.detached_result(target, matches, &mut Limits::summary_budget(depth)?);
        };
        if method.macro_scope.is_some() && matches.len() != 1 {
            return None;
        }
        if method.has_forall() {
            if matches.len() != 1 {
                return None;
            }
            return self.forall_result(node, target, method, dispatch, depth + 1);
        }
        let indexed = self.call_summary_result(target, method, (node, dispatch), depth);
        // A partial body summary can identify a fallback block but miss
        // the element returned on a hit. Prefer the collection contract then.
        if (indexed
            .as_ref()
            .is_none_or(|value| value.name.has_unknown_arm())
            || matches!(method.summary().0, Some(Summary::Alternatives(arms)) if arms.contains(&Summary::Unknown)))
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
            && method.kind == DeclarationKind::Method
            && method.name == name
            && (indexed.is_none()
                || matches!(
                    method.summary().0,
                    Some(Summary::Alternatives(_) | Summary::Named(_) | Summary::Tuple(_))
                ))
            && let Some(local) = self
                .queries
                .dependencies
                .read(self.local_return_hint(method, node))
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
        // The SDK constructs an array whose element is a typeof expression
        // over the block overload. It still needs the caller's arguments.
        if matches.len() == 1
            && !method.accepts_block()
            && blocks::enumerable_zip(method)
            && indexed
                .as_ref()
                .is_none_or(|ty| ty.name.has_unknown_arm() || ty.name.has_typeof_argument())
        {
            let item = self.variadic_tuple(node, method, 0, depth, Some(target))?;
            return Some(self.paths.instance(&format!("Array({})", item.name)));
        }
        indexed
    }

    fn unique_result<'b>(&self, matches: &[(&str, &'b Declaration)]) -> Option<&'b Declaration> {
        let (_, first) = *matches.first()?;
        matches
            .iter()
            .all(|(_, d)| self.indexed_summary(d) == self.indexed_summary(first))
            .then_some(first)
    }

    pub fn implicit(&self, node: Node) -> Receiver {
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
                    let index = self
                        .program
                        .files
                        .iter()
                        .find(|(uri, _)| *uri == self.uri)?
                        .1;
                    if let Some(host) = index.block_hosts.get(&full.start_byte()) {
                        let host = host.as_ref()?;
                        name = host.owner.clone();
                        return Some(host.class);
                    }
                    index.methods.get(&name)?.iter().find_map(|&i| {
                        let d = &index.declarations[i];
                        (d.generated
                            && d.kind == DeclarationKind::Method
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
    pub fn path_at(&self, node: Node, byte: usize) -> &str {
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
        if self.reads_field(node) {
            let Some(object) = self.field_owner(node, 0) else {
                return vec![];
            };
            let name = self.read_field(node);
            let mut seen = std::collections::HashSet::new();
            return object
                .alternatives(&self.paths)
                .unwrap_or_else(|| vec![object])
                .iter()
                .flat_map(|owner| self.field_targets(owner, name))
                .filter(|(uri, d)| seen.insert((*uri, d.start)))
                .collect();
        }
        if matches!(node.kind(), "instance_var" | "class_var") {
            let owner = self.implicit(node);
            return if owner.class && node.kind() == "instance_var" {
                vec![]
            } else {
                self.field_targets(&owner, name)
            };
        }
        if node.kind() == "constant" {
            let path = self.resolve_leaf(&self.owner(node), self.path_at(node, byte));
            return self.visible_constants(&path);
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

    /// Documentation with each `:inherit:` line replaced by the text of the
    /// nearest documented ancestor method.
    pub fn documentation<'d>(&self, d: &'d Declaration) -> Option<Cow<'d, str>> {
        self.inherited_documentation(d, 0)
    }

    fn inherited_documentation<'d>(&self, d: &'d Declaration, depth: u8) -> Option<Cow<'d, str>> {
        let docs = d.documentation.as_deref()?;
        let marker = |line: &str| line.trim() == ":inherit:";
        if !docs.contains(":inherit:") || !docs.lines().any(marker) {
            return Some(docs.into());
        }
        let owner = Receiver {
            name: self.paths.typed(d.owner()),
            class: d.class_method,
        };
        let inherited = (!Limits::expression(depth))
            .then(|| {
                self.method_scopes(&owner)
                    .into_iter()
                    .skip(1)
                    .find_map(|scope| {
                        let (_, base) = self
                            .owner_methods(scope.name.clone(), scope.class, false)
                            .find(|(_, base)| {
                                base.name == d.name
                                    && base.parameters.len() == d.parameters.len()
                                    && base.documentation.is_some()
                            })?;
                        self.inherited_documentation(base, depth + 1)
                            .map(Cow::into_owned)
                    })
            })
            .flatten()
            .unwrap_or_default();
        let text = docs
            .lines()
            .map(|line| if marker(line) { &inherited } else { line })
            .collect::<Vec<_>>()
            .join("\n");
        let text = text.trim_matches('\n');
        (!text.is_empty()).then(|| text.to_owned().into())
    }

    pub fn local_value(&self, node: Node<'a>) -> bool {
        self.local(node).is_some() || self.captured(node) || self.injected(node).is_some()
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

    // Reject a restriction only if each arm is a class, struct or enum. A
    // class can extend a module, and Object, Value and Class cover it too.
    pub(crate) fn accepts_class(&self, method: Node<'a>, d: &Declaration, wanted: &str) -> bool {
        if forall::mentions(d, wanted) {
            return true;
        }
        let wanted = self.restriction_type(method, d.owner(), wanted);
        unions::members(&wanted).iter().any(|arm| {
            let name = generics::base(arm);
            if arm.ends_with(".class") || matches!(name, "Object" | "Value" | "Class") {
                return true;
            }
            let targets = self.constant_targets(name);
            targets.is_empty()
                || targets.iter().any(|(_, d)| {
                    use DeclarationKind::{Class, Enum, Struct};
                    !matches!(d.kind, Class | Enum | Struct) || d.is_lib()
                })
        })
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

    // A private top-level constant belongs to its file, where it hides any
    // other declaration with the same name.
    fn visible_constants(&self, path: &str) -> Vec<(&str, &Declaration)> {
        let mut targets = self.constant_targets(path);
        if !path.contains("::") && targets.iter().any(|(_, d)| d.private) {
            let local = targets.iter().any(|(uri, d)| d.private && *uri == self.uri);
            targets.retain(|(uri, d)| if local { *uri == self.uri } else { !d.private });
        }
        targets
    }

    // Use the same expression as inference. Looking up a bare method name
    // here would discard its receiver, arguments and selected overload.
    pub fn type_at(&self, byte: usize) -> Option<(String, bool)> {
        self.resolve_type_at(byte)
            .map(|e| (e.ty.to_string(), e.source == TypeSource::Macro))
    }

    pub fn type_evidence_at(&self, byte: usize) -> Outcome<Option<TypeEvidence>> {
        self.queries
            .dependencies
            .capture(|| self.resolve_type_at(byte))
    }

    fn resolve_type_at(&self, byte: usize) -> Option<TypeEvidence> {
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
                return Some(TypeEvidence::new(self.paths.typed(path), TypeSource::Macro));
            }
            if path != self.doc.source(node) {
                return Some(TypeEvidence::new(
                    self.paths.typed(&self.resolve_type(node, path)),
                    TypeSource::Inferred,
                ));
            }
        }
        if let Some(def) = node.parent().filter(|p| {
            matches!(p.kind(), "method_def" | "abstract_method_def" | "fun_def")
                && p.child_by_field_name("name") == Some(node)
        }) {
            return Some(match declared_spelling(self.doc, def) {
                Some(ty) => TypeEvidence::new(
                    self.paths.typed(&self.resolve_type(def, ty)),
                    TypeSource::Declared,
                ),
                None => TypeEvidence::new(self.hint_type(def)?.name, TypeSource::Inferred),
            });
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
            .filter(|p| {
                p.child_by_field_name("method") == Some(node)
                    || node.kind() == "instance_var"
                        && p.kind() == "op_assign"
                        && p.child_by_field_name("lhs") == Some(node)
                        && crate::index::logical_assignment(self.doc, *p) == Some(false)
            })
            .unwrap_or(node);
        if in_macro && node.kind() != "constant" {
            return Some(TypeEvidence::new(
                self.paths.typed(&self.macro_type(expr, 0)?),
                TypeSource::Macro,
            ));
        }
        let ty = self.hint_type(expr)?;
        if let Some((owner, specialized)) = self.field_specialization(node, &ty) {
            return Some(TypeEvidence {
                ty: self.paths.resolved(&ty.name, &specialized),
                source: TypeSource::Specialization,
                specialization: Some(owner),
            });
        }
        Some(TypeEvidence::new(ty.name, TypeSource::Inferred))
    }

    pub fn type_targets(&self, byte: usize) -> Vec<(&str, &Declaration)> {
        let Some(TypeEvidence {
            ty: name, source, ..
        }) = self.resolve_type_at(byte)
        else {
            return vec![];
        };
        let mut result = Vec::new();
        for arm in unions::members(&name) {
            if arm == UNKNOWN {
                continue;
            }
            let base = generics::base(Syntax::instance(arm).unwrap_or(arm));
            let targets = if source == TypeSource::Macro {
                self.macro_api
                    .and_then(|api| api.type_decl(base))
                    .into_iter()
                    .collect()
            } else {
                // Follow the last alias too, unlike ordinary definition.
                self.constant_targets(&self.resolve_path("", base, true))
            };
            result.extend(targets.into_iter().filter(|(_, d)| d.is_type()));
        }
        result
    }

    fn comment_targets(&self, node: Node, byte: usize) -> Vec<(&str, &Declaration)> {
        // Pair delimiters from the left so prose between two spans stays inert.
        let comment = self.doc.source(node);
        let offset = byte - node.start_byte();
        let mut ticks = comment.match_indices('`');
        while let (Some((start, _)), Some((end, _))) = (ticks.next(), ticks.next()) {
            if !(start + 1..end).contains(&offset) {
                continue;
            }
            let reference = &comment[start + 1..end];
            let owner = self.owner(node);
            let Some(separator) = reference.find(['#', '.']) else {
                return self.visible_constants(&self.resolve_leaf(&owner, reference));
            };
            let path = &reference[..separator];
            let method = &reference[separator + 1..];
            // A doc signature describes a declaration, not a call. Keep all
            // overloads, but only strip a single balanced parameter list.
            let name = if let Some((name, params)) = method.split_once('(') {
                let Some(params) = params.strip_suffix(')') else {
                    return vec![];
                };
                let mut depth = 0;
                for ch in params.chars() {
                    match ch {
                        '(' => depth += 1,
                        ')' if depth == 0 => return vec![],
                        ')' => depth -= 1,
                        _ => {}
                    }
                }
                if depth != 0 {
                    return vec![];
                }
                name
            } else {
                method
            };
            let ty = if path.is_empty() {
                owner
            } else {
                self.resolve_path(&owner, path, true)
            };
            if ty.is_empty() || !self.has_constant(&ty) {
                return vec![];
            }
            let receiver = Receiver {
                name: self.paths.typed(&ty),
                class: reference.as_bytes()[separator] == b'.',
            };
            return self.lookup(&receiver, name, false);
        }
        vec![]
    }

    pub fn definition(
        &self,
        byte: usize,
        imports: impl FnOnce(&str) -> Vec<String>,
    ) -> Vec<Location> {
        self.definition_locations(byte, imports, true, |_, _| {})
    }

    fn definition_locations(
        &self,
        byte: usize,
        imports: impl FnOnce(&str) -> Vec<String>,
        include_bodies: bool,
        selected: impl FnOnce(&str, &Declaration),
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
            // pointerof addresses the original storage. Ordinary reads
            // navigate to the latest assignment that could define a local.
            // A compound operator mutates an existing binding.
            let compound = |n: Node| n.parent().is_some_and(|p| p.kind() == "op_assign");
            let definition = if node.parent().is_some_and(|p| p.kind() == "pointerof") {
                self.first_binding(id)
            } else if compound(id) {
                let name = self.doc.source(id);
                self.bindings(id, id.start_byte())
                    .into_iter()
                    .find(|&n| !compound(n) && self.doc.source(n) == name)
                    .unwrap_or(id)
            } else {
                id
            };
            return vec![Location::new(self.uri, self.doc.span(definition))];
        }
        if let Some(local) = self.injected(node) {
            return vec![Location::new(local.uri, *local.span)];
        }
        if self.captured(node) {
            return self.capture_locations(self.doc.source(node), false);
        }
        let mut targets = if node.kind() == "comment" {
            self.comment_targets(node, byte)
        } else {
            self.navigation_targets(node, byte)
        };
        // Projection to source locations loses the distinction between
        // overloads emitted by one invocation. Keep the selected identity
        // only when dispatch chose a single generated member.
        if !include_bodies
            && let [(uri, d)] = targets.as_slice()
            && d.generated
            && d.callable()
        {
            selected(uri, d);
        }
        // An abstract signature has no executable body. Keep it first,
        // followed by the concrete dispatch alternatives for this call.
        // Reference identity and rename still use the original targets.
        if include_bodies
            && !targets.is_empty()
            && targets
                .iter()
                .all(|(_, d)| d.kind == DeclarationKind::Method && d.is_abstract())
            && !node
                .parent()
                .is_some_and(|p| p.child_by_field_name("name") == Some(node))
        {
            let mut bodies = self.implementations_at(byte);
            bodies.sort_by_key(|(uri, d)| (*uri, d.start));
            bodies.dedup_by(|a, b| a.0 == b.0 && a.1.selection == b.1.selection);
            if bodies.len() > 1
                && let Outcome {
                    value: Some(receiver),
                    reason: None,
                } = self
                    .queries
                    .dependencies
                    .capture(|| self.factory_receiver(node))
                && bodies
                    .iter()
                    .any(|(_, d)| d.owner() == generics::base(&receiver.name))
            {
                bodies.retain(|(_, d)| d.owner() == generics::base(&receiver.name));
            }
            // A core interface such as IO has too many bodies to choose from.
            // Go to Implementation still lists every one.
            if bodies.len() <= LISTED_BODIES {
                targets.extend(bodies);
            }
        }
        targets
            .into_iter()
            .map(|(uri, d)| Location::new(uri, d.selection))
            .collect()
    }
}
