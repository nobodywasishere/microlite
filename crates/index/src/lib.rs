pub mod cache;
pub mod requires;
use microlite_macro_values as macro_values;
use microlite_syntax::{self as syntax, document, parser};
use microlite_types as types;
#[cfg(feature = "trace-types")]
use microlite_types::type_trace;
use microlite_types::{Limits, traced_type};

mod begin;
pub mod calls;
pub mod conditions;
mod identity;
pub use identity::SymbolId;
mod deferred;
mod enums;
pub mod expansions;
pub mod flow;
#[cfg(test)]
mod limit_tests;
mod loops;
pub mod macros;
pub mod observable;
mod origins;
mod path_map;
mod reindex;
pub use path_map::PathMap;
mod provisional;
mod record;
pub mod sites;
pub mod templates;
use record::record_name;
pub mod returns;
#[cfg(feature = "trace-types")]
mod trace;
use crate::document::{Document, Span, doc_comment};
use crate::types::{Interner, PathId, TypeRef, numbers::integer_type, unions::UNKNOWN};
use std::collections::BTreeMap;
use tree_sitter::Node;

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct Index {
    #[serde(skip, default = "Interner::decoding")]
    pub paths: crate::types::Interner,
    #[serde(skip)]
    pub has_method_missing: bool,
    // Only assigned to the on-disk index during a cache-enabled scan.
    #[serde(skip)]
    pub source_key: Option<u64>,
    pub sites: Vec<sites::Site>,
    pub incomplete_sites: std::collections::BTreeSet<String>,
    pub declarations: Vec<Declaration>,
    pub requires: Vec<String>,
    pub global_includes: Vec<String>,
    pub uncertain_requires: BTreeMap<Option<usize>, Option<Vec<String>>>,
    pub incomplete: bool,
    pub skipped_by: Vec<Option<usize>>,
    pub project_requires: BTreeMap<usize, Vec<String>>,
    pub template_origins: Vec<String>,
    pub guarded_templates: bool,
    pub templates: Vec<templates::Site>,
    /// Methods whose generated body runs the block of a macro call, keyed
    /// by the start of that call. None means the block has several hosts.
    pub block_hosts: BTreeMap<usize, Option<BlockHost>>,
    #[serde(skip)]
    last_doc: Option<usize>,
    // Keep source order for outlines, with cheap lookups for the owners
    // visited by a query. Method bodies are not retained here.
    #[serde(skip)]
    pub constants: PathMap,
    #[serde(skip)]
    pub methods: PathMap,
    #[serde(skip)]
    by_member: std::sync::OnceLock<Vec<usize>>,
    #[serde(skip)]
    by_mixin: std::sync::OnceLock<PathMap>,
    #[serde(skip)]
    pub fields: PathMap,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BlockHost {
    pub owner: String,
    pub class: bool,
}

// Closed files retain only the evidence needed to answer a call.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Summary {
    Named(TypeRef),
    // A complete method consisting of one inline macro. Its source is
    // bounded like any other summary and is expanded after specialization.
    InlineMacro(Box<str>),
    Receiver,
    BlockResult,
    // Keep the element expression of [] of typeof(...) until the call site.
    ArrayOf(Box<Summary>),
    Operator {
        name: String,
        operand: Box<Summary>,
    },
    Pack(usize),
    Tuple(Box<[Summary]>),
    NonNilGetter(String),
    Yielded {
        source: Box<Summary>,
        name: String,
        labels: Box<[Option<String>]>,
        position: usize,
        count: usize,
    },
    // An unevaluated send. Parameter references are declaration slots,
    // so the same template can be instantiated with independent inputs.
    Send {
        name: Box<str>,
        // None means no block. A supplied block can have an unknown result.
        block_result: Option<Box<TypeRef>>,
        args: returns::Arguments,
    },
    Projection {
        source: Box<Summary>,
        name: String,
        arity: usize,
        args: Option<Box<returns::Arguments>>,
        block_result: Option<Box<TypeRef>>,
    },
    Unpack {
        target: flow::Unpack,
        source: Box<Summary>,
    },
    Indexed {
        operands: Box<[Summary; 2]>,
        subscript: returns::Subscript,
    },
    Forward {
        member: String,
        name: String,
    },
    Paths(Box<[returns::Exit]>),
    Alternatives(Box<[Summary]>),
    Guarded {
        source: Box<Summary>,
        guards: Box<[flow::Guard]>,
    },
    LoopUpdate {
        operator: Box<str>,
        operands: Box<[Summary; 2]>,
    },
    LogicalAssignment {
        and: bool,
        operands: Box<[Summary; 2]>,
    },
    Recursion,
    // Keep call shapes out of line. Every declaration embeds an optional
    // summary, even when it has no calls or no inferred return at all.
    Construct(Box<returns::CallShape>),
    Unknown,
    ClassCall {
        owner: TypeRef,
        name: String,
        call: Box<returns::CallShape>,
    },
    Argument {
        index: usize,
        default: Option<TypeRef>,
    },
    // Keep the key and value expressions of an unannotated hash separate
    // so both can be specialized at the call site.
    HashOf(Box<[Summary; 2]>),
}

impl Summary {
    fn rebind(&mut self, paths: &Interner) {
        use Summary::*;
        match self {
            Named(ty)
            | Argument {
                default: Some(ty), ..
            } => ty.rebind(paths),
            Construct(call) | ClassCall { call, .. } => {
                call.reset_inputs();
                if let Some(args) = &mut call.args {
                    for (_, arg) in &mut args.inputs {
                        arg.rebind(paths);
                    }
                }
                if let ClassCall { owner, .. } = self {
                    owner.rebind(paths);
                }
            }
            Paths(exits) => {
                for exit in exits {
                    use returns::Source;
                    match &mut exit.source {
                        Source::Constant(ty) | Source::Literal(ty) => ty.rebind(paths),
                        Source::Call {
                            block_result: Some(ty),
                            ..
                        } => ty.rebind(paths),
                        _ => {}
                    }
                }
            }
            ArrayOf(operand) | Operator { operand, .. } => operand.rebind(paths),
            Unpack { source, .. } | Yielded { source, .. } | Guarded { source, .. } => {
                source.rebind(paths)
            }
            Projection {
                source,
                args,
                block_result,
                ..
            } => {
                source.rebind(paths);
                if let Some(args) = args {
                    for (_, arg) in &mut args.inputs {
                        arg.rebind(paths);
                    }
                }
                if let Some(ty) = block_result {
                    ty.rebind(paths);
                }
            }
            Send {
                args, block_result, ..
            } => {
                if let Some(ty) = block_result {
                    ty.rebind(paths);
                }
                for (_, arg) in &mut args.inputs {
                    arg.rebind(paths);
                }
            }
            Tuple(fields) | Alternatives(fields) => {
                for field in fields {
                    field.rebind(paths);
                }
            }
            HashOf(operands)
            | Indexed { operands, .. }
            | LoopUpdate { operands, .. }
            | LogicalAssignment { operands, .. } => {
                for operand in operands.iter_mut() {
                    operand.rebind(paths);
                }
            }
            Receiver
            | InlineMacro(_)
            | BlockResult
            | Pack(_)
            | NonNilGetter(_)
            | Forward { .. }
            | Recursion
            | Unknown
            | Argument { default: None, .. } => {}
        }
    }
}

#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ParameterKind {
    Positional,
    Named,
    Splat,
    Keywords,
    Block,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Parameter {
    pub instance_field: Option<Box<str>>,
    pub name: String,
    pub label: String,
    pub ty: Option<crate::types::TypeRef>,
    pub kind: ParameterKind,
    pub required: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum LazyField {
    OrAssign,
    Getter,
    /// A write nested inside a constructor, such as in a branch.
    Nested,
    /// A write in a block or another method. The object can exist without it.
    Later,
}

impl LazyField {
    /// These writes add to a field's type without declaring the field.
    pub fn is_write(self) -> bool {
        matches!(self, Self::Nested | Self::Later)
    }
}

// Most declarations need no source after indexing. Share a single
// optional allocation for annotations, initializers and retry metadata.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct SavedSource {
    // A type declaration’s parameters or a method’s forall variables.
    bindings: Box<[Box<str>]>,
    annotations: Option<Box<str>>,
    value: Option<Box<str>>,
    deferred: Option<Box<deferred::Deferred>>,
}

fn bindings(doc: &Document, clause: Option<Node>) -> Box<[Box<str>]> {
    clause
        .filter(|clause| !clause.has_error())
        .map(|clause| {
            clause
                .named_children(&mut clause.walk())
                .filter(|n| !n.is_extra() && !n.is_missing())
                .map(|n| doc.source(n).into())
                .collect()
        })
        .unwrap_or_default()
}

impl SavedSource {
    fn variables(&self) -> Option<Vec<&str>> {
        (!self.bindings.is_empty()).then(|| self.bindings.iter().map(AsRef::as_ref).collect())
    }
}

// Several different Crystal declarations share an LSP symbol kind.
// Keep their syntax independent of the signature rendered to the user.
#[derive(Clone, Copy, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
enum Form {
    Ordinary,
    Abstract,
    Alias,
    Library,
}

/// Evidence for a declaration supplied by a macro. This is independent
/// of whether the identifier has an editable physical source location.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MacroOrigin {
    Provisional,
    Live,
    Compiler,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum DeclarationKind {
    Intrinsic,
    Module,
    Class,
    Method,
    Field,
    Enum,
    Annotation,
    Function,
    Variable,
    Constant,
    EnumMember,
    Struct,
}

// Most declarations have no ancestors. Allocate the lists only for
// declarations that contribute a superclass or a mixin.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct Ancestors {
    superclass: Option<PathId>,
    includes: Vec<PathId>,
    extends: Vec<PathId>,
}

// Overlays retain physical declarations unchanged until an expansion
// modifies one. Preserve a stable handle per file for pointer lookups.
#[derive(Clone)]
pub struct Declaration(std::sync::Arc<DeclarationData>);

impl std::ops::Deref for Declaration {
    type Target = DeclarationData;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for Declaration {
    fn deref_mut(&mut self) -> &mut Self::Target {
        std::sync::Arc::make_mut(&mut self.0)
    }
}

impl serde::Serialize for Declaration {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // Shared source declarations use their original arena.
        self.paths
            .with_cache_paths(|| self.0.as_ref().serialize(serializer))
    }
}

impl<'de> serde::Deserialize<'de> for Declaration {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        DeclarationData::deserialize(de).map(|data| Self(data.into()))
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct DeclarationData {
    form: Form,
    pub start: usize,
    saved: Option<Box<SavedSource>>,
    pub name: String,
    #[serde(skip, default = "Interner::decoding")]
    pub(crate) paths: Interner,
    owner: PathId,
    pub kind: DeclarationKind,
    pub class_method: bool,
    /// A C type, function or field declared in a lib, including field accessors.
    pub foreign: bool,
    pub private: bool,
    pub protected: bool,
    descendants: usize,
    pub generated: bool,
    pub macro_origin: Option<MacroOrigin>,
    /// This declaration came from an instance accessor, including when
    /// the storage type is supplied by a separate constructor.
    pub instance_accessor: bool,
    pub field_restriction: bool,
    pub lazy_field: Option<LazyField>,
    pub implicit_enum_method: bool,
    pub literal_enum: bool,
    ancestors: Option<Box<Ancestors>>,
    pub signature: String,
    // Insertion point for inferred types in method and constant signatures,
    // relative to the signature and before any forall clause.
    pub return_slot: Option<u32>,
    pub documentation: Option<Box<str>>,
    pub nodoc: bool,
    pub yields: bool,
    pub block_inputs: BlockInputs,
    /// A bound was reached while collecting the method's yield sites.
    pub block_inputs_limited: bool,
    pub macro_scope: Option<Box<macros::MacroScope>>,
    pub parameters: Box<[Parameter]>,
    pub ty: Option<Summary>,
    /// A limit truncated the return or initializer. An absent summary alone
    /// can simply mean there was no body or its shape was unsupported.
    pub summary_limited: bool,
    pub range: Span,
    pub selection: Span,
}

impl Declaration {
    /// A declaration identifies storage directly, through an accessor, or
    /// through a body whose only return path reads that storage.
    pub fn backing_field(&self) -> Option<String> {
        if self.class_method || self.foreign {
            return None;
        }
        if self.instance_accessor {
            return Some(format!("@{}", self.name.trim_end_matches(['?', '='])));
        }
        let name = match (self.kind, self.ty.as_ref()) {
            (DeclarationKind::Field, _) => &self.name,
            (DeclarationKind::Method, Some(Summary::NonNilGetter(field))) => field,
            (DeclarationKind::Method, Some(Summary::Paths(paths))) => {
                let [
                    returns::Exit {
                        source: returns::Source::Member(field),
                        ..
                    },
                ] = paths.as_ref()
                else {
                    return None;
                };
                field
            }
            _ => return None,
        };
        (name.starts_with('@') && !name.starts_with("@@")).then(|| name.clone())
    }

    fn accessor(&mut self, base: &str, suffix: &str, class: bool, ty: Option<&TypeRef>) {
        self.generated = true;
        self.class_method = class;
        self.name = format!("{base}{suffix}");
        let receiver = if class { "self." } else { "" };
        let restriction = ty.map_or(String::new(), |ty| format!(" : {ty}"));
        self.signature = format!("def {receiver}{}", self.name);
        if suffix == "=" {
            let label = format!("value{restriction}");
            self.signature.push_str(&format!("({label})"));
            self.parameters = Box::new([Parameter {
                instance_field: None,
                name: "value".into(),
                label,
                ty: ty.cloned(),
                kind: ParameterKind::Positional,
                required: true,
            }]);
        } else {
            self.signature.push_str(&restriction);
            // An untyped reader's result is inferred from its field,
            // like a method without a return annotation.
            if restriction.is_empty() {
                self.return_slot = u32::try_from(self.signature.len()).ok();
            }
        }
    }

    pub fn has_forall(&self) -> bool {
        !self.is_type() && self.saved.as_ref().is_some_and(|s| !s.bindings.is_empty())
    }

    pub fn forall_variables(&self) -> Option<Vec<&str>> {
        if self.is_type() {
            return None;
        }
        self.saved.as_deref()?.variables()
    }

    pub fn type_parameters(&self) -> Option<Vec<&str>> {
        if !self.is_type() {
            return None;
        }
        self.saved.as_deref()?.variables()
    }

    pub fn annotations(&self) -> Option<&str> {
        self.saved.as_ref()?.annotations.as_deref()
    }

    pub fn initializer(&self) -> Option<&str> {
        self.saved.as_ref()?.value.as_deref()
    }

    fn deferred(&self) -> Option<&deferred::Deferred> {
        self.saved.as_ref()?.deferred.as_deref()
    }

    fn deferred_mut(&mut self) -> Option<&mut deferred::Deferred> {
        self.saved.as_mut()?.deferred.as_deref_mut()
    }

    pub fn owner(&self) -> &str {
        self.paths.resolve(self.owner)
    }

    pub fn set_owner(&mut self, owner: &str) {
        self.owner = self.paths.intern(owner);
    }

    // A generated declaration may have originated in a standalone index.
    fn rebind(&mut self, paths: &Interner) {
        if !self.paths.shared_with(paths) {
            if let Some(fragment) = self.deferred_mut() {
                fragment.reset(None);
            }
            self.owner = paths.intern(self.owner());
            for ty in self.parameters.iter_mut().filter_map(|p| p.ty.as_mut()) {
                ty.rebind(paths);
            }
            let original = self.paths.clone();
            if let Some(a) = &mut self.ancestors {
                for id in a
                    .superclass
                    .iter_mut()
                    .chain(&mut a.includes)
                    .chain(&mut a.extends)
                {
                    *id = paths.intern(original.resolve(*id));
                }
            }
            if let Some(summary) = &mut self.ty {
                summary.rebind(paths);
            }
            if let BlockInputs::Sites(sites) = &mut self.block_inputs {
                for input in sites.iter_mut().flat_map(|site| &mut site.values) {
                    input.value.rebind(paths);
                }
            }
            self.paths = paths.clone();
        }
    }

    pub fn superclass(&self) -> Option<&str> {
        self.ancestors
            .as_ref()?
            .superclass
            .map(|id| self.paths.resolve(id))
    }

    pub fn mixins(&self, class: bool) -> impl Iterator<Item = &str> {
        self.ancestors
            .iter()
            .flat_map(move |a| if class { &a.extends } else { &a.includes })
            .map(|&id| self.paths.resolve(id))
    }

    pub fn add_mixin(&mut self, name: &str, class: bool) {
        let id = self.paths.intern(name);
        let a = self.ancestors.get_or_insert_default();
        let modules = if class {
            &mut a.extends
        } else {
            &mut a.includes
        };
        modules.push(id);
    }

    pub fn is_abstract(&self) -> bool {
        self.form == Form::Abstract
    }
    pub fn is_alias(&self) -> bool {
        self.form == Form::Alias
    }
    pub fn is_lib(&self) -> bool {
        self.form == Form::Library
    }
    pub fn is_class(&self) -> bool {
        self.kind == DeclarationKind::Class && !self.foreign && !self.is_alias()
    }
    pub fn is_struct(&self) -> bool {
        self.kind == DeclarationKind::Struct && !self.foreign
    }

    pub fn accepts_block(&self) -> bool {
        self.yields
            || self
                .parameters
                .iter()
                .any(|p| p.kind == ParameterKind::Block)
    }

    pub fn callable(&self) -> bool {
        matches!(
            self.kind,
            DeclarationKind::Method | DeclarationKind::Function
        )
    }

    pub fn is_type(&self) -> bool {
        matches!(
            self.kind,
            DeclarationKind::Module
                | DeclarationKind::Class
                | DeclarationKind::Enum
                | DeclarationKind::Annotation
                | DeclarationKind::Struct
        )
    }

    pub fn symbol_name(&self) -> String {
        if self.callable() && !self.owner().is_empty() {
            format!(
                "{}{}{}",
                self.owner(),
                if self.class_method { "." } else { "#" },
                self.name
            )
        } else {
            self.qualified()
        }
    }

    pub fn qualified(&self) -> String {
        qualify(self.owner(), &self.name)
    }
}

// Declarations are in source order. Lexical nesting preserves separate
// outlines for reopened classes, even when they share a qualified name.
pub fn outline(
    mut declarations: &[Declaration],
) -> impl Iterator<Item = (&Declaration, &[Declaration])> {
    std::iter::from_fn(move || {
        while let Some((item, rest)) = declarations.split_first() {
            if item.generated {
                declarations = rest;
                continue;
            }
            let (children, remaining) = rest.split_at(item.descendants);
            declarations = remaining;
            return Some((item, children));
        }
        None
    })
}

pub fn lexical_owner(doc: &Document, node: Node) -> String {
    let mut names: Vec<_> = crate::syntax::ancestors(node)
        .filter_map(|n| match n.kind() {
            "block" => record_name(doc, n.parent()?),
            kind if crate::syntax::is_namespace(kind) => n.child_by_field_name("name"),
            _ => None,
        })
        .map(|n| crate::types::parse::Syntax::path_head(doc.source(n)))
        .collect();
    names.reverse();
    names.join("::")
}

pub fn qualify(owner: &str, name: &str) -> String {
    if owner.is_empty() || name.starts_with("::") {
        name.trim_start_matches("::").to_owned()
    } else {
        format!("{owner}::{name}")
    }
}

// Empty parentheses have no param_list. Only a direct child can close
// the signature, regardless of parentheses in a default or the body.
pub fn return_anchor<'a>(method: Node<'a>, name: Node<'a>) -> Option<Node<'a>> {
    if name.next_sibling().is_some_and(|n| n.kind() == "(") {
        method
            .children(&mut method.walk())
            .find(|n| n.kind() == ")" && !n.is_missing())
    } else {
        Some(name)
    }
}

// Syntax-only checks and reflection can borrow the original annotation.
pub(crate) fn declared_type(paths: &Interner, doc: &Document, node: Node) -> Option<TypeRef> {
    Some(paths.typed(declared_spelling(doc, node)?))
}

pub fn declared_spelling<'a>(doc: &'a Document, node: Node) -> Option<&'a str> {
    let mut cursor = node.walk();
    let mut types = node
        .children_by_field_name("type", &mut cursor)
        .filter(|n| n.is_named());
    let first = types.next()?;
    let end = types.last().unwrap_or(first);
    Some(traced_type!(&doc.text[first.start_byte()..end.end_byte()]))
}

fn ancestors(
    paths: &Interner,
    doc: &Document,
    superclass: Option<Node>,
    body: Option<Node>,
) -> Option<Box<Ancestors>> {
    let mut result = Ancestors {
        superclass: superclass.map(|ty| paths.intern(doc.source(ty))),
        ..Default::default()
    };
    if let Some(body) = body {
        for child in body.named_children(&mut body.walk()) {
            let modules = match child.kind() {
                "include" => &mut result.includes,
                "extend" => &mut result.extends,
                _ => continue,
            };
            if let Some(ty) = child.named_child(0)
                && (matches!(ty.kind(), "constant" | "generic_instance_type")
                    || child.kind() == "extend" && ty.kind() == "self")
            {
                modules.push(paths.intern(doc.source(ty)));
            }
        }
    }
    (result.superclass.is_some() || !result.includes.is_empty() || !result.extends.is_empty())
        .then(|| Box::new(result))
}

pub fn default_value(param: Node) -> Option<Node> {
    param
        .children_by_field_name("default", &mut param.walk())
        .find(Node::is_named)
}

fn parameters(paths: &Interner, doc: &Document, method: Node) -> Vec<Parameter> {
    use ParameterKind::*;
    let Some(params) = method.child_by_field_name("params") else {
        return vec![];
    };
    let mut after_splat = false;
    let mut result = Vec::new();
    for param in params.children(&mut params.walk()) {
        let kind = match param.kind() {
            "param" if after_splat => Named,
            "param" | "fun_param" => Positional,
            "splat_param" => {
                after_splat = true;
                if param.child_by_field_name("name").is_none() {
                    continue;
                }
                Splat
            }
            "double_splat_param" => Keywords,
            "block_param" => Block,
            "..." => Splat,
            // An unnamed lib argument is a bare type node. Keep its slot
            // so hints for later named arguments line up with the call.
            _ if method.kind() == "fun_def" && param.is_named() && !param.is_extra() => {
                result.push(Parameter {
                    instance_field: None,
                    name: String::new(),
                    label: doc.source(param).into(),
                    ty: Some(paths.typed(doc.source(param))),
                    required: true,
                    kind: Positional,
                });
                continue;
            }
            _ => continue,
        };
        let name = param
            .child_by_field_name("extern_name")
            .or_else(|| param.child_by_field_name("name"))
            .map_or("", |id| doc.source(id).trim_start_matches('@'));
        result.push(Parameter {
            instance_field: param
                .child_by_field_name("name")
                .filter(|n| n.kind() == "instance_var")
                .map(|n| doc.source(n).into()),
            name: name.into(),
            label: doc.source(param).into(),
            ty: declared_type(paths, doc, param),
            required: matches!(kind, Positional | Named)
                && param.child_by_field_name("default").is_none(),
            kind,
        });
    }
    result
}

pub fn literal_type(paths: &Interner, doc: &Document, node: Node) -> Option<TypeRef> {
    Some(paths.typed(literal_spelling(doc, node)?))
}

pub fn literal_spelling(doc: &Document, node: Node) -> Option<&'static str> {
    Some(traced_type!(match node.kind() {
        "integer" => return integer_type(doc.source(node)).ok(),
        "pseudo_constant" => match doc.source(node) {
            "__FILE__" | "__DIR__" => "String",
            "__LINE__" => "Int32",
            "__END_LINE__" if default_value(node.parent()?) == Some(node) => "Int32",
            _ => return None,
        },
        "sizeof" | "instance_sizeof" | "alignof" | "instance_alignof" | "offsetof" => "Int32",
        "float" if doc.source(node).ends_with("f32") => "Float32",
        "float" => "Float64",
        "string" | "heredoc_start" | "command" => "String",
        // Reads of the two special globals implicitly assert non-nil.
        // A numbered capture is an index into the current match data.
        "special_variable" => match doc.source(node) {
            "$~" => "Regex::MatchData",
            "$?" => "Process::Status",
            capture => {
                let digits = capture.strip_prefix('$')?;
                digits.trim_end_matches('?').parse::<i32>().ok()?;
                if digits.ends_with('?') {
                    "String?"
                } else {
                    "String"
                }
            }
        },
        "char" => "Char",
        "regex" => "Regex",
        "tuple" => "Tuple",
        "array" => "Array",
        "hash" => "Hash",
        "named_tuple" => "NamedTuple",
        "boolean" | "true" | "false" => "Bool",
        "nil" => "Nil",
        "symbol" => "Symbol",
        _ => return None,
    }))
}

// A declared restriction wins. For untyped blocks keep bounded argument
// summaries for each yield, evaluated later against the actual receiver.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub enum BlockInputs {
    Unknown,
    Unused,
    Sites(Box<[YieldSite]>),
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct YieldSite {
    pub start: usize,
    pub values: Box<[YieldInput]>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct YieldInput {
    pub value: Summary,
    pub splat: bool,
}

fn yields(
    paths: &Interner,
    doc: &Document,
    method: Node,
    params: &[Parameter],
) -> (bool, BlockInputs) {
    let block = params.iter().find(|p| p.kind == ParameterKind::Block);
    // Rescue, else and ensure are siblings of the main body. A method can
    // even consist solely of an exception handler.
    if !doc.source(method).contains("yield") {
        // A method that accepts a block without ever invoking it contributes
        // no values to a union receiver's block inputs (e.g. Nil#try).
        if let Some(param) = block
            && param.ty.is_none()
            && !param.name.is_empty()
            && let Some(body) = method.child_by_field_name("body")
            && !doc.source(body).contains(&param.name)
            && !body.has_error()
            && method.child_by_field_name("rescue").is_none()
            && method.child_by_field_name("ensure").is_none()
        {
            return (false, BlockInputs::Unused);
        }
        return (false, BlockInputs::Unknown);
    }
    let mut sites = Vec::new();
    let mut cursor = method.walk();
    loop {
        let node = cursor.node();
        if node.is_named() && node.kind() == "yield" {
            if block.is_some_and(|p| p.ty.is_some()) {
                return (true, BlockInputs::Unknown);
            }
            if sites.len() >= crate::deferred::budget(Limits::INDEX_YIELD_SITES) {
                Limits::hit("INDEX_YIELD_SITES");
                return (true, BlockInputs::Unknown);
            }
            let Some(args) = node
                .named_children(&mut node.walk())
                .find(|n| n.kind() == "argument_list")
            else {
                return (true, BlockInputs::Unknown);
            };
            if args.named_child_count() > Limits::INDEX_YIELD_ARGS {
                Limits::hit("INDEX_YIELD_ARGS");
                return (true, BlockInputs::Unknown);
            }
            // Resolve local writes in the clause containing this yield.
            let clause = method.child_containing_descendant(node).unwrap_or(method);
            let body = clause.child_by_field_name("body").unwrap_or(clause);
            let mut values = Vec::new();
            for arg in args
                .named_children(&mut args.walk())
                .filter(|n| !n.is_extra())
            {
                let splat = arg.kind() == "splat";
                let expr = if splat {
                    arg.named_child(0).unwrap_or(arg)
                } else {
                    arg
                };
                let mut budget = Steps::new(
                    crate::deferred::budget(Limits::INDEX_INPUT_STEPS),
                    "INDEX_INPUT_STEPS",
                );
                let value = summarize_input(paths, doc, method, body, expr, 0, &mut budget)
                    .unwrap_or(Summary::Unknown);
                values.push(YieldInput { value, splat });
            }
            sites.push(YieldSite {
                start: node.start_byte(),
                values: values.into_boxed_slice(),
            });
        }
        if (node == method || !matches!(node.kind(), "method_def" | "macro_def"))
            && cursor.goto_first_child()
        {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return if sites.is_empty() {
                    (false, BlockInputs::Unknown)
                } else {
                    (true, BlockInputs::Sites(sites.into_boxed_slice()))
                };
            }
        }
    }
}

// Nested scans borrow the caller's remaining steps, including the limit
// name, so a write inside a yield is charged to that yield.
#[derive(Clone)]
pub struct Steps {
    remaining: usize,
    name: &'static str,
}

impl Steps {
    pub fn new(remaining: usize, name: &'static str) -> Self {
        Self { remaining, name }
    }

    fn visit(&mut self) -> Option<()> {
        if self.remaining == 0 {
            Limits::hit(self.name);
            return None;
        }
        self.remaining -= 1;
        Some(())
    }
}

// Resolve local copies at their reads while the syntax tree is available.
// Alias chains and branches share a statement budget per input.
fn summarize_input<'a>(
    paths: &Interner,
    doc: &'a Document,
    method: Node<'a>,
    body: Node<'a>,
    expr: Node<'a>,
    depth: u8,
    budget: &mut Steps,
) -> Option<Summary> {
    if depth > crate::deferred::depth(Limits::INDEX_INPUT_DEPTH) {
        Limits::hit("INDEX_INPUT_DEPTH");
        return None;
    }
    budget.visit()?;
    match expr.kind() {
        "identifier" => {
            let Some(writes) = conditions::writes(doc, body, expr, budget, false) else {
                // A block parameter shadows the enclosing method's locals.
                // Follow its actual receiver, never a same-named outer input.
                // A nested block can also capture it from a block around it.
                let (block, params) = crate::syntax::ancestors(expr)
                    .take_while(|n| *n != body)
                    .filter(|n| n.kind() == "block")
                    .filter_map(|n| Some((n, n.child_by_field_name("params")?)))
                    .find(|(_, params)| {
                        crate::syntax::offsets(doc.source(*params), doc.source(expr))
                            .next()
                            .is_some()
                    })?;
                let names = params
                    .named_children(&mut params.walk())
                    .filter(|n| !n.is_extra())
                    .collect::<Vec<_>>();
                if names.len() > Limits::INDEX_YIELD_ARGS {
                    Limits::hit("INDEX_YIELD_ARGS");
                    return None;
                }
                if doc.source(params).contains(['(', '*'])
                    || names
                        .iter()
                        .any(|n| !matches!(n.kind(), "param" | "block_body_param"))
                {
                    return None;
                }
                let position = names
                    .iter()
                    .position(|n| doc.source(*n) == doc.source(expr))?;
                let local = block.child_by_field_name("body")?;
                if conditions::writes(doc, local, expr, budget, false)?.as_slice() != [None] {
                    return None;
                }
                let call = block.parent()?;
                let mut send = calls::Call::from_expr(doc, call)?;
                send.expand_splats(doc)?;
                if Limits::reached("INDEX_SEND_ARGS", send.args.len() > Limits::INDEX_SEND_ARGS) {
                    return None;
                }
                let source = match call.child_by_field_name("receiver") {
                    Some(recv) => {
                        summarize_input(paths, doc, method, body, recv, depth + 1, budget)?
                    }
                    None if call.kind() == "call" && call.child(0)?.kind() != "::" => {
                        Summary::Receiver
                    }
                    None => return None,
                };
                return Some(Summary::Yielded {
                    source: Box::new(source),
                    name: doc.source(send.method).into(),
                    labels: send
                        .args
                        .iter()
                        .map(|arg| arg.name.map(str::to_owned))
                        .collect(),
                    position,
                    count: names.len(),
                });
            };
            if writes.is_empty() {
                return Some(Summary::Named(paths.typed("NoReturn")));
            }
            if writes.as_slice() == [None] {
                return summarize_expr(paths, doc, method, expr);
            }
            // A loop-carried write can reach its own left operand. Retain the
            // initial value and the update without recursively chasing the cycle.
            let mut writes = writes;
            let update = loop_update(paths, doc, body, &mut writes, budget);
            let mut arms = Vec::new();
            summarize_writes(paths, doc, method, expr, writes, &mut arms, |rhs| {
                summarize_input(paths, doc, method, body, rhs, depth + 1, budget)
            })?;
            let initial = alternatives(arms)?;
            Some(match update {
                Some((operator, rhs)) => Summary::LoopUpdate {
                    operator,
                    operands: Box::new([initial, rhs]),
                },
                None => initial,
            })
        }
        "tuple" => summarize_tuple(expr, |field| {
            summarize_input(paths, doc, method, body, field, depth + 1, budget)
        }),
        "hash" => summarize_hash(paths, doc, expr, |field| {
            summarize_input(paths, doc, method, body, field, depth + 1, budget)
        })
        .or_else(|| literal_summary(paths, doc, expr).map(Summary::Named)),
        "array" => summarize_array(paths, doc, expr, |element| {
            summarize_input(paths, doc, method, body, element, depth + 1, budget)
        })
        .or_else(|| literal_summary(paths, doc, expr).map(Summary::Named)),
        "instance_var" | "class_var" | "constant" => returns::collect(paths, doc, method, expr),
        "call" if cast_target(doc, expr).is_some() => summarize_expr(paths, doc, method, expr),
        // Follow the receiver using the same reaching writes, casts and
        // argument bindings as a direct yield. Class factories and self.new
        // still use their normal constructor summaries below.
        "index_call" | "call"
            if expr.child_by_field_name("receiver").is_some_and(|n| {
                !matches!(n.kind(), "constant" | "generic_instance_type" | "self")
            }) =>
        {
            projection(paths, doc, expr, |receiver| {
                summarize_input(paths, doc, method, body, receiver, depth + 1, budget)
            })
        }
        // The same block's result cannot establish its input.
        "yield" => None,
        "op_assign" => summarize_value(paths, doc, method, expr, depth),
        _ => summarize_expr(paths, doc, method, expr),
    }
}

fn loop_update<'a>(
    paths: &Interner,
    doc: &Document,
    body: Node<'a>,
    writes: &mut Vec<Option<Node<'a>>>,
    budget: &mut Steps,
) -> Option<(Box<str>, Summary)> {
    let [_, Some(id)] = writes.as_slice() else {
        return None;
    };
    let update = id
        .parent()
        .filter(|n| n.kind() == "op_assign" && n.child_by_field_name("lhs") == Some(*id))?;
    let op = update
        .named_children(&mut update.walk())
        .find(|n| n.kind() == "operator")?;
    let operator = doc.source(op).strip_suffix('=')?;
    let rhs = literal_type(paths, doc, update.child_by_field_name("rhs")?)?;
    if crate::types::numbers::parent(&rhs).is_none()
        || conditions::writes(doc, body, *id, budget, false)? != *writes
    {
        return None;
    }
    writes.pop();
    Some((operator.into(), Summary::Named(rhs)))
}

fn summarize(paths: &Interner, doc: &Document, method: Node) -> Option<Summary> {
    let body = method.child_by_field_name("body")?;
    if body.byte_range().len() > deferred::budget(Limits::INDEX_BODY_BYTES) {
        Limits::hit("INDEX_BODY_BYTES");
        return None;
    }
    if can_defer(method)
        && method.child_by_field_name("rescue").is_none()
        && method.child_by_field_name("ensure").is_none()
        && let Some(expr) = inline_body(method)
    {
        // A class factory can delegate to a sibling overload. Preserve an
        // agreed constructor shape even when no target flags are available.
        if method.child_by_field_name("class").is_some()
            && let Some(call) = returns::constructor(doc, expr, returns::Evidence::Shape)
        {
            return Some(Summary::Construct(Box::new(call)));
        }
        return Some(Summary::InlineMacro(doc.fragment(method)));
    }
    let flow = flow::Flow::collect(
        doc,
        method,
        crate::deferred::budget(Limits::INDEX_FLOW_STEPS),
    )?;
    if flow.values.is_empty() {
        return (!flow.incomplete).then(|| Summary::Named(paths.typed("NoReturn")));
    }
    if body.named_child_count() == 1
        && method.child_by_field_name("rescue").is_none()
        && let Some(expr) = body.named_child(0)
        && let Some(summary) =
            checked_getter(doc, expr).or_else(|| returns::forward(doc, method, expr))
    {
        return Some(summary);
    }
    let mut arms = Vec::new();
    if flow.incomplete {
        add_alternative(&mut arms, Summary::Unknown)?;
    }
    let is_local = |expr: Node| {
        expr.kind() == "identifier"
            && flow.writes.iter().any(|n| {
                n.start_byte() < expr.start_byte()
                    && n.children_by_field_name("lhs", &mut n.walk())
                        .any(|lhs| doc.source(flow::write_target(lhs)) == doc.source(expr))
            })
    };
    let mut tuple_steps = crate::deferred::budget(Limits::INDEX_WRITE_STEPS);
    for exit in flow.values {
        let Some(expr) = exit else {
            add_alternative(&mut arms, Summary::Named(paths.typed("Nil")))?;
            continue;
        };
        // Project one reaching assignment per returned field. Recursively
        // chasing locals here would multiply work by the width of the tuple.
        if expr.kind() == "tuple" || flow::exit_tuple(expr) {
            let captured = |node: Node| {
                node.kind() == "identifier" && conditions::captured(doc, body, doc.source(node))
            };
            let tuple = summarize_tuple(expr, |field| {
                if captured(field) {
                    return None;
                }
                if !is_local(field) {
                    // A nested tuple has no reaching writes of its own.
                    if field.kind() == "tuple"
                        && mentions(field, &|node| is_local(node) || captured(node))
                    {
                        return None;
                    }
                    return summarize_value(paths, doc, method, field, 1).or_else(|| {
                        // A bare name can be a call on the receiver.
                        matches!(
                            field.kind(),
                            "identifier" | "instance_var" | "class_var" | "call"
                        )
                        .then(|| returns::collect(paths, doc, method, field))?
                    });
                }
                let value = conditions::assigned_before(doc, body, field, &mut tuple_steps)?;
                summarize_value(paths, doc, method, value, 1)
            });
            add_alternative(&mut arms, tuple.unwrap_or(Summary::Unknown))?;
            continue;
        }
        if expr.kind() == "identifier" && conditions::captured(doc, body, doc.source(expr)) {
            add_alternative(&mut arms, Summary::Unknown)?;
            continue;
        }
        let local = is_local(expr);
        if local && expr.parent() == Some(body) {
            let writes = conditions::reaching_writes(doc, body, doc.source(expr))?;
            if writes.iter().all(Option::is_none) {
                return None;
            }
            summarize_writes(paths, doc, method, expr, writes, &mut arms, |rhs| {
                summarize_expr(paths, doc, method, rhs)
                    .or_else(|| returns::collect(paths, doc, method, rhs))
            })?;
        } else if local {
            add_alternative(
                &mut arms,
                returns::guarded_local(paths, doc, method, expr)
                    .or_else(|| returns::invariant_local(paths, doc, body, expr, &flow.writes))
                    .unwrap_or(Summary::Unknown),
            )?;
        } else {
            let summary = summarize_expr(paths, doc, method, expr)
                .or_else(|| returns::collect(paths, doc, method, expr));
            add_alternative(&mut arms, summary.unwrap_or(Summary::Unknown))?;
        }
    }
    alternatives(arms)
}

// Charge the width of the symbolic result. The flow and reaching-write
// walks have separate budgets for the number of statements visited.
fn add_alternative<T: Eq>(arms: &mut Vec<T>, value: T) -> Option<()> {
    if !arms.contains(&value) {
        if Limits::reached(
            "INDEX_ALTERNATIVES",
            arms.len() == crate::deferred::budget(Limits::INDEX_ALTERNATIVES),
        ) {
            return None;
        }
        arms.push(value);
    }
    Some(())
}

fn alternatives(mut arms: Vec<Summary>) -> Option<Summary> {
    if arms.len() > 1 {
        return Some(Summary::Alternatives(arms.into_boxed_slice()));
    }
    arms.pop()
        .filter(|s| !matches!(s, Summary::Unknown | Summary::Recursion))
}

fn summarize_writes<'a>(
    paths: &Interner,
    doc: &'a Document,
    method: Node<'a>,
    expr: Node<'a>,
    writes: Vec<Option<Node<'a>>>,
    arms: &mut Vec<Summary>,
    mut summarize_rhs: impl FnMut(Node<'a>) -> Option<Summary>,
) -> Option<()> {
    for write in writes {
        let Some(id) = write else {
            // A conditional write may leave an incoming argument unchanged,
            // or leave a newly introduced variable nil.
            add_alternative(
                arms,
                summarize_expr(paths, doc, method, expr)
                    .unwrap_or_else(|| Summary::Named(paths.typed("Nil"))),
            )?;
            continue;
        };
        let assign = flow::binding_parent(id)?;
        let rhs = match flow::assigned(assign, id) {
            Some(flow::Assigned::Direct(rhs)) => rhs,
            Some(flow::Assigned::Unpack(target, values)) => {
                let source = if let [value] = values.as_slice() {
                    summarize_rhs(*value).unwrap_or(Summary::Unknown)
                } else {
                    summarize_fields(values.into_iter(), &mut summarize_rhs)?
                };
                add_alternative(
                    arms,
                    Summary::Unpack {
                        target,
                        source: Box::new(source),
                    },
                )?;
                continue;
            }
            None => {
                add_alternative(arms, Summary::Unknown)?;
                continue;
            }
        };
        let Some(flow) = flow::Flow::expression(doc, rhs) else {
            add_alternative(arms, Summary::Unknown)?;
            continue;
        };
        if flow.incomplete {
            add_alternative(arms, Summary::Unknown)?;
        }
        for rhs in flow.values {
            add_alternative(
                arms,
                match rhs {
                    Some(n) => summarize_rhs(n).unwrap_or(Summary::Unknown),
                    None => Summary::Named(paths.typed("Nil")),
                },
            )?;
        }
    }
    Some(())
}

// A common unannotated bang getter returns the non-nil value of another
// getter. Require the nil check, raising branch and the same returned local.
fn checked_getter(doc: &Document, expr: Node) -> Option<Summary> {
    if expr.kind() != "if" {
        return None;
    }
    let cond = expr.child_by_field_name("cond")?;
    let assignment = cond.child_by_field_name("receiver")?.named_child(0)?;
    let getter = assignment.child_by_field_name("rhs")?;
    let fail = expr.child_by_field_name("then")?.named_child(0)?;
    let success = expr
        .child_by_field_name("else")?
        .child_by_field_name("body")?;
    if doc.source(cond.child_by_field_name("method")?) == "nil?"
        && assignment.kind() == "assign"
        && getter.kind() == "identifier"
        && fail.child_by_field_name("receiver").is_none()
        && doc.source(fail.child_by_field_name("method")?) == "raise"
        && success.named_child_count() == 1
        && doc.source(success.named_child(0)?) == doc.source(assignment.child_by_field_name("lhs")?)
    {
        return Some(Summary::NonNilGetter(doc.source(getter).into()));
    }
    None
}

fn passes_block(call: Node) -> bool {
    call.child_by_field_name("block").is_some()
        || call.child_by_field_name("arguments").is_some_and(|args| {
            args.named_children(&mut args.walk())
                .any(|n| n.kind() == "block_argument")
        })
}

pub fn logical_assignment(doc: &Document, expr: Node) -> Option<bool> {
    let operator = expr
        .named_children(&mut expr.walk())
        .find(|n| n.kind() == "operator")?;
    match doc.source(operator) {
        "||=" => Some(false),
        "&&=" => Some(true),
        _ => None,
    }
}

// An argument can carry a different concrete receiver on every call.
// Keep the chain and use ordinary method lookup when that receiver is known.
fn projection<'a>(
    paths: &Interner,
    doc: &Document,
    expr: Node<'a>,
    mut source: impl FnMut(Node<'a>) -> Option<Summary>,
) -> Option<Summary> {
    let receiver = expr.child_by_field_name("receiver")?;
    if let Some(index) = returns::index_call(expr) {
        let args = index.child_by_field_name("arguments")?;
        if args.named_child_count() != 1 {
            return None;
        }
        return Some(Summary::Indexed {
            operands: Box::new([source(receiver)?, source(args.named_child(0)?)?]),
            subscript: returns::Subscript::new(doc, expr, index),
        });
    }
    let method = expr.child_by_field_name("method")?;
    let name = doc.source(method).to_owned();
    let class = matches!(receiver.kind(), "constant" | "generic_instance_type");
    if class && method.kind() == "identifier" {
        returns::check_block(doc, expr)?;
        return Some(Summary::ClassCall {
            owner: paths.typed(doc.source(receiver)),
            name,
            call: Box::new(returns::CallShape::new(
                doc,
                expr,
                returns::Evidence::Shape,
            )?),
        });
    }
    returns::check_block(doc, expr)?;
    let (arity, block, args) = if expr.child_by_field_name("arguments").is_some() {
        let shape = returns::CallShape::new(doc, expr, returns::Evidence::Projection(paths))?;
        let args = shape.args?;
        let store = !args.inputs.is_empty() || args.labels.iter().any(Option::is_some);
        (
            args.labels.len(),
            shape.block,
            store.then(|| Box::new(args)),
        )
    } else {
        (0, expr.child_by_field_name("block").is_some(), None)
    };
    if !(method.kind() == "identifier" || method.kind() == "operator" && arity == 0 && !block) {
        return None;
    }
    Some(Summary::Projection {
        args,
        source: Box::new(source(receiver)?),
        name,
        arity,
        block_result: block.then(|| block_summary(paths, doc, None, expr)),
    })
}

// The shorthand grammar includes the dot in the method name.
pub fn cast_target<'a>(doc: &Document, expr: Node<'a>) -> Option<(Node<'a>, bool)> {
    let name = doc.source(expr.child_by_field_name("method")?);
    let optional = match name.trim_start_matches('.').trim_start() {
        "as" => false,
        "as?" => true,
        _ => return None,
    };
    let args = expr.child_by_field_name("arguments")?;
    if args.has_error() || args.named_child_count() != 1 {
        return None;
    }
    Some((args.named_child(0)?, optional))
}

fn cast_type(paths: &Interner, doc: &Document, expr: Node) -> Option<TypeRef> {
    let (ty, optional) = cast_target(doc, expr)?;
    let ty = doc.source(ty);
    Some(if optional {
        paths.typed(&format!("{ty}?"))
    } else {
        paths.typed(ty)
    })
}

fn can_defer(method: Node) -> bool {
    method.kind() == "method_def"
        && !method.has_error()
        && method.byte_range().len() <= Limits::INDEX_BODY_BYTES
}

pub fn method_fragment(doc: &Document) -> Option<Node<'_>> {
    let root = doc.complete_root()?;
    if root.named_child_count() != 1 {
        return None;
    }
    root.named_child(0).filter(|m| m.kind() == "method_def")
}

pub fn inline_body(method: Node) -> Option<Node> {
    let body = method.child_by_field_name("body")?;
    let mut cursor = body.walk();
    let mut statements = body.named_children(&mut cursor).filter(|n| !n.is_extra());
    let node = statements.next()?;
    (matches!(
        node.kind(),
        "macro_expression" | "macro_begin" | "macro_if" | "macro_unless" | "macro_for"
    ) && statements.next().is_none())
    .then_some(node)
}

fn receiver_projection(
    paths: &Interner,
    doc: &Document,
    method: Node,
    expr: Node,
    depth: u8,
) -> Option<Summary> {
    if depth > crate::deferred::depth(Limits::INDEX_VALUE_DEPTH) {
        Limits::hit("INDEX_VALUE_DEPTH");
        return None;
    }
    match expr.kind() {
        "yield" => Some(Summary::BlockResult),
        "expressions" if expr.named_child_count() == 1 => {
            receiver_projection(paths, doc, method, expr.named_child(0)?, depth + 1)
        }
        "identifier" => {
            let mut budget = crate::deferred::budget(Limits::INDEX_WRITE_STEPS);
            let body = method.child_by_field_name("body")?;
            let writes = conditions::writes_before(doc, body, expr, &mut budget)?;
            if writes.as_slice() == [None] {
                return summarize_expr(paths, doc, method, expr);
            }
            // Follow literal initializers and sends to an argument without
            // chasing other locals back into this projection.
            let mut arms = Vec::new();
            summarize_writes(paths, doc, method, expr, writes, &mut arms, |rhs| {
                if let Some(ty) = literal_summary(paths, doc, rhs) {
                    return Some(Summary::Named(ty));
                }
                projection(paths, doc, rhs, |obj| {
                    argument_summary(paths, doc, method, doc.source(obj))
                        .filter(|_| obj.kind() == "identifier")
                        .filter(|_| {
                            conditions::writes_before(doc, body, obj, &mut budget)
                                .is_some_and(|writes| writes.as_slice() == [None])
                        })
                })
            })?;
            alternatives(arms)
        }
        "instance_var" | "class_var" => returns::collect(paths, doc, method, expr),
        "call"
            if cast_target(doc, expr).is_some()
                || expr.child_by_field_name("receiver").is_none() =>
        {
            summarize_value(paths, doc, method, expr, depth + 1)
        }
        "call" | "index_call" => projection(paths, doc, expr, |obj| {
            receiver_projection(paths, doc, method, obj, depth + 1)
        }),
        _ => literal_summary(paths, doc, expr).map(Summary::Named),
    }
}

fn summarize_expr(paths: &Interner, doc: &Document, method: Node, expr: Node) -> Option<Summary> {
    summarize_value(paths, doc, method, expr, 0)
}

fn summarize_value(
    paths: &Interner,
    doc: &Document,
    method: Node,
    expr: Node,
    depth: u8,
) -> Option<Summary> {
    if depth > crate::deferred::depth(Limits::INDEX_VALUE_DEPTH) {
        Limits::hit("INDEX_VALUE_DEPTH");
        return None;
    }
    let input = || returns::Evidence::Factory(paths, method, depth + 1);
    // A factory can delegate to a different new overload with the same arity.
    if method.child_by_field_name("class").is_some()
        && let Some(call) = returns::constructor(doc, expr, input())
    {
        return Some(Summary::Construct(Box::new(call)));
    }
    // Resolve overloads against the complete index before treating a call
    // as recursive. A same-name overload can have a different result.
    if expr.kind() == "call"
        && expr.child_by_field_name("receiver").is_none()
        && doc.source(expr.child_by_field_name("method")?)
            == doc.source(method.child_by_field_name("name")?)
        && expr
            .child_by_field_name("arguments")
            .map_or(0, |a| a.named_child_count())
            == method
                .child_by_field_name("params")
                .map_or(0, |p| p.named_child_count())
    {
        return Some(Summary::Recursion);
    }
    if expr.kind() == "call"
        && let Some(ty) = cast_type(paths, doc, expr)
    {
        return Some(Summary::Named(ty));
    }
    if expr.kind() == "array"
        && let Some(ty) = expr
            .children_by_field_name("of", &mut expr.walk())
            .find(|n| n.kind() == "typeof")
    {
        if ty.has_error()
            || Limits::reached(
                "LITERAL_ITEMS",
                ty.named_child_count() > Limits::LITERAL_ITEMS,
            )
        {
            return None;
        }
        let mut arms = Vec::new();
        for operand in ty.named_children(&mut ty.walk()).filter(|n| !n.is_extra()) {
            let input = receiver_projection(paths, doc, method, operand, depth + 1);
            add_alternative(&mut arms, input.unwrap_or(Summary::Unknown))?;
        }
        return Some(Summary::ArrayOf(Box::new(
            alternatives(arms).unwrap_or(Summary::Unknown),
        )));
    }
    match expr.kind() {
        "call" | "index_call" if returns::index_call(expr).is_some() => {
            returns::collect(paths, doc, method, expr)
                .or_else(|| receiver_projection(paths, doc, method, expr, depth))
        }
        "call"
            if expr.child_by_field_name("receiver").is_none() && expr.child(0)?.kind() != "::" =>
        {
            returns::check_block(doc, expr)?;
            let name = returns::member_name(doc, method, expr.child_by_field_name("method")?)?;
            let call = returns::CallShape::new(
                doc,
                expr,
                returns::Evidence::Send(paths, method, depth + 1),
            )?;
            Some(Summary::Send {
                name: name.into(),
                block_result: call
                    .block
                    .then(|| block_summary(paths, doc, Some(method), expr)),
                args: call.args?,
            })
        }
        "call" => {
            let class = expr.child_by_field_name("receiver")?;
            let operator = expr.child_by_field_name("method")?;
            if class.kind() == "self" && operator.kind() == "operator" && !passes_block(expr) {
                let args = expr.child_by_field_name("arguments")?;
                if args.named_child_count() != 1 {
                    return None;
                }
                let mut arg = args.named_child(0)?;
                if arg.kind() == "expressions" && arg.named_child_count() == 1 {
                    arg = arg.named_child(0)?;
                }
                let operand = receiver_projection(paths, doc, method, arg, 0)
                    .or_else(|| literal_summary(paths, doc, arg).map(Summary::Named))?;
                return Some(Summary::Operator {
                    name: doc.source(operator).into(),
                    operand: Box::new(operand),
                });
            }
            let owner = if class.kind() == "constant" {
                doc.source(class)
            } else if method.child_by_field_name("class").is_none()
                && class.kind() == "call"
                && class
                    .child_by_field_name("receiver")
                    .is_some_and(|r| r.kind() == "self")
                && class
                    .child_by_field_name("method")
                    .is_some_and(|m| doc.source(m) == "class")
                && class.child_by_field_name("arguments").is_none()
                && class.child_by_field_name("block").is_none()
            {
                // Specialize self at dispatch, including inherited factory calls.
                "self"
            } else {
                return receiver_projection(paths, doc, method, expr, 0);
            };
            let name = doc.source(operator);
            Some(Summary::ClassCall {
                owner: paths.typed(owner),
                name: name.to_owned(),
                call: Box::new(returns::CallShape::new(doc, expr, input())?),
            })
        }
        "self" => Some(Summary::Receiver),
        "yield" => Some(Summary::BlockResult),
        "op_assign" => {
            let and = logical_assignment(doc, expr)?;
            let body = method.child_by_field_name("body")?;
            let operand = |node: Node| {
                let value = match node.kind() {
                    "identifier" | "instance_var" => {
                        let mut budget = Steps::new(
                            crate::deferred::budget(Limits::INDEX_OPERAND_STEPS),
                            "INDEX_OPERAND_STEPS",
                        );
                        summarize_input(paths, doc, method, body, node, depth + 1, &mut budget)
                    }
                    _ => summarize_value(paths, doc, method, node, depth + 1),
                };
                value.unwrap_or(Summary::Unknown)
            };
            Some(Summary::LogicalAssignment {
                and,
                operands: Box::new([
                    operand(expr.child_by_field_name("lhs")?),
                    operand(expr.child_by_field_name("rhs")?),
                ]),
            })
        }
        "array" | "hash" => {
            let body = method.child_by_field_name("body")?;
            let mut budget = Steps::new(
                crate::deferred::budget(Limits::INDEX_OPERAND_STEPS),
                "INDEX_OPERAND_STEPS",
            );
            summarize_item(paths, doc, method, body, expr, depth, &mut budget)
        }
        kind if kind == "tuple" || flow::exit_tuple(expr) => summarize_tuple(expr, |field| {
            summarize_value(paths, doc, method, field, depth + 1)
        }),
        "identifier" => {
            let arg = argument_summary(paths, doc, method, doc.source(expr))?;
            if matches!(arg, Summary::Pack(_)) {
                return Some(arg);
            }
            Some(conditions::guarded_argument(doc, method, expr, arg))
        }
        _ => literal_summary(paths, doc, expr).map(Summary::Named),
    }
}

// A bare * separates named arguments without taking a parameter slot.
pub fn has_parameter_slot(param: &Node) -> bool {
    !param.is_extra()
        && (param.kind() != "splat_param" || param.child_by_field_name("name").is_some())
}

// An inline expansion and the original body refer to the same parameter slots.
pub fn argument_summary(
    paths: &Interner,
    doc: &Document,
    method: Node,
    name: &str,
) -> Option<Summary> {
    let params = method.child_by_field_name("params")?;
    for (index, param) in params
        .named_children(&mut params.walk())
        .filter(has_parameter_slot)
        .enumerate()
    {
        if param
            .child_by_field_name("name")
            .is_some_and(|id| doc.source(id) == name)
        {
            return match param.kind() {
                "splat_param" | "double_splat_param" => Some(Summary::Pack(index)),
                "block_param" => {
                    let (mut args, output) = captured_signature(doc, param)?;
                    args.push(output);
                    Some(Summary::Named(
                        paths.typed(&format!("Proc({})", args.join(", "))),
                    ))
                }
                "param" => Some(Summary::Argument {
                    index,
                    default: default_value(param).and_then(|n| literal_summary(paths, doc, n)),
                }),
                _ => None,
            };
        }
    }
    None
}

fn mentions<'a>(expr: Node<'a>, wanted: &impl Fn(Node<'a>) -> bool) -> bool {
    let mut pending = vec![expr];
    while let Some(node) = pending.pop() {
        if wanted(node) {
            return true;
        }
        pending.extend(node.named_children(&mut node.walk()));
    }
    false
}

// An item of a returned literal. Unlike a block's own input, it can hold
// the block's result.
fn summarize_item<'a>(
    paths: &Interner,
    doc: &'a Document,
    method: Node<'a>,
    body: Node<'a>,
    item: Node<'a>,
    depth: u8,
    budget: &mut Steps,
) -> Option<Summary> {
    if depth > crate::deferred::depth(Limits::INDEX_VALUE_DEPTH) {
        Limits::hit("INDEX_VALUE_DEPTH");
        return None;
    }
    match item.kind() {
        "yield" => Some(Summary::BlockResult),
        "array" => summarize_array(paths, doc, item, |element| {
            summarize_item(paths, doc, method, body, element, depth + 1, budget)
        })
        .or_else(|| literal_summary(paths, doc, item).map(Summary::Named)),
        "hash" => summarize_hash(paths, doc, item, |field| {
            summarize_item(paths, doc, method, body, field, depth + 1, budget)
        })
        .or_else(|| literal_summary(paths, doc, item).map(Summary::Named)),
        "identifier" => {
            summarize_input(paths, doc, method, body, item, depth, budget).or_else(|| {
                // Without a write or a parameter, the name calls a method.
                let writes = conditions::writes(doc, body, item, budget, false)?;
                (writes.as_slice() == [None]
                    && argument_summary(paths, doc, method, doc.source(item)).is_none())
                .then(|| returns::collect(paths, doc, method, item))?
            })
        }
        _ => summarize_input(paths, doc, method, body, item, depth, budget),
    }
}

// An explicitly typed hash already specifies its result. For a plain
// literal, join keys and values independently, including unresolved items.
fn summarize_hash<'a>(
    paths: &Interner,
    doc: &Document,
    expr: Node<'a>,
    mut summarize: impl FnMut(Node<'a>) -> Option<Summary>,
) -> Option<Summary> {
    if expr.has_error()
        || expr.child_by_field_name("of_key").is_some()
        || Limits::reached(
            "LITERAL_ITEMS",
            expr.named_child_count() > Limits::LITERAL_ITEMS,
        )
    {
        return None;
    }
    let mut keys = Vec::new();
    let mut values = Vec::new();
    let mut all_literal = true;
    for entry in expr
        .named_children(&mut expr.walk())
        .filter(|n| !n.is_extra())
    {
        if entry.kind() != "hash_entry" {
            return None;
        }
        for (index, arms) in [(0, &mut keys), (1, &mut values)] {
            let field = entry.named_child(index)?;
            let value = summarize(field).unwrap_or(Summary::Unknown);
            all_literal &= matches!(&value, Summary::Named(ty) if literal_summary(paths, doc, field).as_ref() == Some(ty));
            add_alternative(arms, value)?;
        }
    }
    // Keep the compact literal summary for fully literal hashes.
    if keys.is_empty() || all_literal {
        return None;
    }
    Some(Summary::HashOf(Box::new([
        alternatives(keys).unwrap_or(Summary::Unknown),
        alternatives(values).unwrap_or(Summary::Unknown),
    ])))
}

// An explicitly typed array already specifies its result. For a plain
// literal, join the elements, including unresolved ones, so the caller can
// specialize them. Splats keep the literal's own summary.
fn summarize_array<'a>(
    paths: &Interner,
    doc: &Document,
    expr: Node<'a>,
    mut summarize: impl FnMut(Node<'a>) -> Option<Summary>,
) -> Option<Summary> {
    if expr.has_error()
        || expr.child_by_field_name("of").is_some()
        || Limits::reached(
            "LITERAL_ITEMS",
            expr.named_child_count() > Limits::LITERAL_ITEMS,
        )
    {
        return None;
    }
    let mut arms = Vec::new();
    let mut resolved = false;
    for element in expr
        .named_children(&mut expr.walk())
        .filter(|n| !n.is_extra())
    {
        if element.kind() == "splat" {
            return None;
        }
        let value = summarize(element).unwrap_or(Summary::Unknown);
        resolved |= match &value {
            Summary::Unknown => false,
            Summary::Named(ty) => literal_summary(paths, doc, element).as_ref() != Some(ty),
            _ => true,
        };
        add_alternative(&mut arms, value)?;
    }
    // Keep the compact literal summary unless an element adds evidence.
    resolved.then(|| Summary::ArrayOf(Box::new(alternatives(arms).unwrap_or(Summary::Unknown))))
}

fn summarize_tuple<'a>(
    expr: Node<'a>,
    summarize_field: impl FnMut(Node<'a>) -> Option<Summary>,
) -> Option<Summary> {
    summarize_fields(expr.named_children(&mut expr.walk()), summarize_field)
}

fn summarize_fields<'a>(
    nodes: impl ExactSizeIterator<Item = Node<'a>>,
    mut summarize_field: impl FnMut(Node<'a>) -> Option<Summary>,
) -> Option<Summary> {
    if Limits::reached("INDEX_TUPLE_WIDTH", nodes.len() > Limits::INDEX_TUPLE_WIDTH) {
        return None;
    }
    let mut fields = Vec::new();
    for field in nodes.filter(|n| !n.is_extra()) {
        if field.kind() == "splat" {
            return None;
        }
        fields.push(summarize_field(field).unwrap_or(Summary::Unknown));
    }
    Some(Summary::Tuple(fields.into_boxed_slice()))
}

fn literal_summary(paths: &Interner, doc: &Document, expr: Node) -> Option<TypeRef> {
    literal_at_depth(paths, doc, expr, 0)
}

fn literal_at_depth(paths: &Interner, doc: &Document, expr: Node, depth: u8) -> Option<TypeRef> {
    if depth > Limits::INDEX_LITERAL_DEPTH {
        Limits::hit("INDEX_LITERAL_DEPTH");
        return None;
    }
    let annotation = |field| {
        let ty = expr
            .children_by_field_name(field, &mut expr.walk())
            .find(Node::is_named)?;
        Some(doc.source(ty))
    };
    match expr.kind() {
        "uninitialized_var" if !expr.has_error() => {
            Some(paths.typed(doc.source(expr.named_child(0)?)))
        }
        "array" | "hash" | "range" => {
            if let Some(ty) = annotation("of") {
                return Some(paths.typed(&format!("Array({ty})")));
            }
            if let Some(k) = annotation("of_key") {
                return Some(paths.typed(&format!("Hash({k}, {})", annotation("of_value")?)));
            }
            let name = crate::types::collection_literal(paths, expr, |child| {
                literal_at_depth(paths, doc, child, depth + 1)
                    .map(|name| crate::types::Receiver { name, class: false })
            })?;
            Some(paths.typed(&name))
        }
        _ => literal_type(paths, doc, expr),
    }
}

fn initializer_type(paths: &Interner, doc: &Document, expr: Node) -> Option<TypeRef> {
    if expr.kind() == "call" && doc.source(expr.child_by_field_name("method")?) == "new" {
        let receiver = expr.child_by_field_name("receiver")?;
        if matches!(receiver.kind(), "constant" | "generic_instance_type") {
            return Some(paths.typed(doc.source(receiver)));
        }
    }
    literal_at_depth(paths, doc, expr, 0)
}

// A captured block is a Proc. Omitting its return type discards the
// caller's value, even though an ordinary yield would preserve that value.
fn captured_signature<'a>(doc: &'a Document, param: Node<'a>) -> Option<(Vec<&'a str>, &'a str)> {
    let Some(ty) = declared_spelling(doc, param) else {
        return Some((Vec::new(), "Nil"));
    };
    let (inputs, output) = types::generics::proc_signature(ty)?;
    Some((inputs, if output.is_empty() { "Nil" } else { output }))
}

fn block_summary(
    paths: &Interner,
    doc: &Document,
    method: Option<Node>,
    expr: Node,
) -> Box<TypeRef> {
    Box::new(sent_block_result(paths, doc, method, expr).unwrap_or_else(|| paths.typed(UNKNOWN)))
}

fn sent_block_result(
    paths: &Interner,
    doc: &Document,
    method: Option<Node>,
    expr: Node,
) -> Option<TypeRef> {
    if let Some(value) = single_block_value(expr) {
        return literal_summary(paths, doc, value);
    }
    let args = expr.child_by_field_name("arguments")?;
    let read = args
        .named_children(&mut args.walk())
        .find(|n| n.kind() == "block_argument")?
        .named_child(0)?;
    // Only a terminal cast fixes the output independently of the yielded value.
    if read.kind() == "implicit_object_call" && !read.has_error() {
        return cast_type(paths, doc, read);
    }
    if read.kind() != "identifier" {
        return None;
    }
    let method = method?;
    let params = method.child_by_field_name("params")?;
    let param = params.named_children(&mut params.walk()).find(|p| {
        p.kind() == "block_param"
            && p.child_by_field_name("name")
                .is_some_and(|n| doc.source(n) == doc.source(read))
    })?;
    let mut steps = crate::deferred::budget(Limits::INDEX_WRITE_STEPS);
    let body = method.child_by_field_name("body")?;
    if conditions::writes_before(doc, body, read, &mut steps)?.as_slice() != [None] {
        return None;
    }
    Some(paths.typed(captured_signature(doc, param)?.1))
}

// Keep only a single expression so params, rescue clauses or early exits
// cannot hide a second result.
fn single_block_value(call: Node) -> Option<Node> {
    let block = call.child_by_field_name("block")?;
    let body = block.child_by_field_name("body")?;
    if block.has_error() || block.named_child_count() != 1 {
        return None;
    }
    let mut cursor = body.walk();
    let mut values = body.named_children(&mut cursor).filter(|n| !n.is_extra());
    let value = values.next()?;
    if values.next().is_some() || value.child_by_field_name("block").is_some() {
        return None;
    }
    Some(value)
}

// Only retain evidence that survives closing the document. A parameter's
// restriction describes the incoming value, not an arbitrary later write.
fn field_initializer(paths: &Interner, doc: &Document, node: Node, id: Node) -> Option<Summary> {
    let mut rhs = match node.kind() {
        "param" => node
            .children_by_field_name("default", &mut node.walk())
            .find(Node::is_named)?,
        "assign" | "op_assign" => {
            let single = ["lhs", "rhs"].iter().all(|key| {
                node.children_by_field_name(key, &mut node.walk())
                    .filter(Node::is_named)
                    .count()
                    == 1
            });
            if single {
                node.child_by_field_name("rhs")?
            } else {
                match flow::assigned(node, id)? {
                    flow::Assigned::Direct(value) => value,
                    flow::Assigned::Unpack(..) => return None,
                }
            }
        }
        _ => return None,
    };
    // Each assignment in a scalar chain evaluates to the value written.
    while rhs.kind() == "assign" && rhs.named_child_count() == 2 {
        rhs = rhs.child_by_field_name("rhs")?;
    }
    if rhs.kind() == "identifier" && node.kind() == "assign" {
        let method = syntax::ancestors(rhs).find(|n| n.kind() == "method_def")?;
        let body = method.child_by_field_name("body")?;
        let name = doc.source(rhs);
        let mut budget = Limits::INDEX_WRITE_STEPS;
        return match conditions::writes_before(doc, body, rhs, &mut budget)?.as_slice() {
            [None] => {
                let params = method.child_by_field_name("params")?;
                let param = params.named_children(&mut params.walk()).find(|p| {
                    p.kind() == "param"
                        && p.child_by_field_name("name")
                            .is_some_and(|id| doc.source(id) == name)
                })?;
                declared_type(paths, doc, param).map(Summary::Named)
            }
            [Some(id)] => match flow::assigned(flow::binding_parent(*id)?, *id)? {
                flow::Assigned::Direct(value) => {
                    initializer_type(paths, doc, value).map(Summary::Named)
                }
                flow::Assigned::Unpack(..) => None,
            },
            _ => None,
        };
    }
    if matches!(rhs.kind(), "if" | "unless" | "case" | "conditional") {
        let flow = flow::Flow::expression(doc, rhs)?;
        let mut arms = Vec::new();
        if flow.incomplete {
            add_alternative(&mut arms, Summary::Unknown)?;
        }
        for exit in flow.values {
            let arm = match exit {
                Some(value) => initializer_type(paths, doc, value)
                    .map(Summary::Named)
                    .unwrap_or(Summary::Unknown),
                None => Summary::Named(paths.typed("Nil")),
            };
            add_alternative(&mut arms, arm)?;
        }
        return alternatives(arms);
    }
    if let Some(ty) = initializer_type(paths, doc, rhs) {
        return Some(Summary::Named(ty));
    }
    match rhs.kind() {
        "instance_var" | "class_var" => returns::collect(paths, doc, node, rhs),
        "call" => projection(paths, doc, rhs, |mut receiver| {
            if receiver.kind() == "expressions" && receiver.named_child_count() == 1 {
                receiver = receiver.named_child(0)?;
            }
            if matches!(receiver.kind(), "instance_var" | "class_var") {
                return returns::collect(paths, doc, node, receiver);
            }
            initializer_type(paths, doc, receiver).map(Summary::Named)
        }),
        _ => None,
    }
}

impl Index {
    pub fn collect(doc: &Document) -> Self {
        Self::collect_in(doc, &Default::default())
    }

    pub fn collect_in(doc: &Document, paths: &crate::types::Interner) -> Self {
        let mut index = Self {
            paths: paths.clone(),
            incomplete: doc.tree.root_node().has_error() || !doc.recovered_dots.is_empty(),
            ..Self::default()
        };
        index.visit(doc, doc.tree.root_node(), "");
        index.declarations.shrink_to_fit();
        #[cfg(feature = "trace-types")]
        index.trace_types();
        index.templates = templates::Site::collect(doc);
        index.template_origins = origins::templates(doc);
        index.guarded_templates = doc.has_guards() && templates::Site::possible_text(&doc.text);
        index
    }

    // Scope the directive to this declaration and its lexical children. A
    // reopening of the same type can introduce its own public declarations.
    fn hide_since(&mut self, declarations: usize, sites: usize) {
        for d in &mut self.declarations[declarations..] {
            d.nodoc = true;
        }
        for site in &mut self.sites[sites..] {
            site.nodoc = true;
        }
    }

    pub fn hide_in_completion(&mut self) {
        self.hide_since(0, 0);
    }

    fn visit(&mut self, doc: &Document, node: Node, owner: &str) {
        let Some(site) = sites::Site::collect(doc, node, owner, &mut self.incomplete_sites) else {
            return self.visit_node(doc, node, owner);
        };
        let first = self.declarations.len();
        let sites = self.sites.len();
        let hidden = site.nodoc;
        self.sites.push(site);
        self.visit_node(doc, node, owner);
        if node.kind() == "call" && self.declarations.len() > first {
            self.sites[sites].fallback = first..self.declarations.len();
            for d in &mut self.declarations[first..] {
                if d.generated || d.start == node.start_byte() {
                    d.macro_origin = Some(MacroOrigin::Provisional);
                }
            }
        }
        if hidden {
            self.hide_since(first, sites);
        }
    }

    fn visit_node(&mut self, doc: &Document, node: Node, owner: &str) {
        let in_enum = || {
            node.parent()
                .and_then(|n| n.parent())
                .is_some_and(|n| n.kind() == "enum_def")
        };
        let (kind, field) = match node.kind() {
            "macro_for" => {
                self.macro_for(doc, node, owner);
                return;
            }
            "macro_begin" => {
                self.macro_begin(doc, node, owner);
                return;
            }
            "call" => {
                self.index_provisional(doc, node, owner);
                return;
            }
            "include" if owner.is_empty() => {
                if let Some(module) = node.named_child(0)
                    && matches!(module.kind(), "constant" | "generic_instance_type")
                {
                    self.global_includes.push(doc.source(module).to_owned());
                }
                return;
            }
            "require" => {
                if let Some(path) = node.named_child(0) {
                    let path = doc.source(path);
                    if let Some(path) = path.strip_prefix('"').and_then(|p| p.strip_suffix('"')) {
                        self.requires.push(path.to_string());
                        return;
                    }
                }
                self.incomplete = true;
                return;
            }
            "class_def" | "alias" | "type_def" => (DeclarationKind::Class, "name"),
            "struct_def" | "c_struct_def" | "union_def" => (DeclarationKind::Struct, "name"),
            "enum_def" => (DeclarationKind::Enum, "name"),
            "module_def" | "lib_def" => (DeclarationKind::Module, "name"),
            "annotation_def" => (DeclarationKind::Annotation, "name"),
            "method_def" | "abstract_method_def" => (DeclarationKind::Method, "name"),
            "macro_def" | "fun_def" => (DeclarationKind::Function, "name"),
            "type_declaration" => (DeclarationKind::Field, "var"),
            "param" | "block_param" => (DeclarationKind::Field, "name"),
            "assign" => (DeclarationKind::Field, "lhs"),
            "const_assign" => (
                if in_enum() {
                    DeclarationKind::EnumMember
                } else {
                    DeclarationKind::Constant
                },
                "lhs",
            ),
            "global_var" => (DeclarationKind::Variable, "name"),
            "constant" if in_enum() => {
                self.declare(doc, node, node, owner, DeclarationKind::EnumMember);
                return;
            }
            "c_struct_fields" | "union_fields" => {
                let mut cursor = node.walk();
                for id in node
                    .children_by_field_name("name", &mut cursor)
                    .filter(|n| n.is_named())
                {
                    self.declare(doc, node, id, owner, DeclarationKind::Field);
                }
                return;
            }
            "expressions" | "begin" | "visibility_modifier" | "ERROR" => {
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    self.visit(doc, child, owner);
                }
                return;
            }
            _ => return,
        };
        let Some(id) = node
            .child_by_field_name(field)
            .and_then(|n| match n.kind() {
                "generic_type" => n.named_child(0),
                "$" => n.next_named_sibling(),
                _ => Some(n),
            })
        else {
            return;
        };
        let kind = match (kind, id.kind()) {
            (DeclarationKind::Field, "class_var") => DeclarationKind::Variable,
            (DeclarationKind::Field, "instance_var") => DeclarationKind::Field,
            (DeclarationKind::Field, _) => return,
            _ => kind,
        };
        self.declare(doc, node, id, owner, kind);
    }

    // Crystal joins the values assigned to a field in every method. Record
    // the remaining writes, including those in branches and blocks. A field
    // with a written type needs no other evidence.
    fn field_writes(&mut self, doc: &Document, method: Node, owner: &str, declared: &[usize]) {
        if !doc.source(method).contains('@') {
            return;
        }
        let instance = method.child_by_field_name("class").is_none();
        let constructor = instance
            && method
                .child_by_field_name("name")
                .is_some_and(|id| doc.source(id) == "initialize");
        let mut pending = vec![method];
        while let Some(node) = pending.pop() {
            if node.is_error()
                || matches!(node.kind(), "param_list")
                || node.kind().starts_with("macro_")
            {
                continue;
            }
            let logical = match node.kind() {
                "assign" => Some(None),
                "op_assign" => logical_assignment(doc, node).map(Some),
                _ => None,
            };
            if let Some(logical) = logical {
                for id in node
                    .children_by_field_name("lhs", &mut node.walk())
                    .filter(|id| {
                        (instance && id.kind() == "instance_var" || id.kind() == "class_var")
                            && !id.is_missing()
                            && !declared.contains(&id.id())
                    })
                {
                    let lazy = match logical {
                        Some(false) if id.kind() == "instance_var" => LazyField::OrAssign,
                        // A block may never run, which leaves the field nil.
                        _ if constructor
                            && id.kind() == "instance_var"
                            && !syntax::ancestors(id).take_while(|&n| n != method).any(|n| {
                                matches!(n.kind(), "block" | "proc" | "while" | "until")
                            }) =>
                        {
                            LazyField::Nested
                        }
                        _ => LazyField::Later,
                    };
                    let name = doc.source(id);
                    let ty = field_initializer(&self.paths, doc, node, id);
                    let known = self.fields.get(owner).is_some_and(|ids| {
                        ids.iter().map(|&i| &self.declarations[i]).any(|d| {
                            d.name == name
                                && (d.field_restriction || d.lazy_field == Some(lazy) && d.ty == ty)
                        })
                    });
                    if known {
                        continue;
                    }
                    let kind = if id.kind() == "class_var" {
                        DeclarationKind::Variable
                    } else {
                        DeclarationKind::Field
                    };
                    self.declare(doc, node, id, owner, kind);
                    let write = self.declarations.last_mut().unwrap();
                    write.generated = true;
                    write.lazy_field = Some(lazy);
                    write.saved = None;
                    write.signature = match &write.ty {
                        Some(Summary::Named(ty)) => format!("{name} : {ty}"),
                        _ => name.to_owned(),
                    };
                }
            }
            let start = pending.len();
            pending.extend(node.named_children(&mut node.walk()));
            pending[start..].reverse();
        }
    }

    // Reverse lookup is only needed for an open receiver. Build this after
    // expansion so generated names and visibility are final. Store offsets,
    // never a second copy of the declarations or their names. Protected
    // methods are included because access depends on the calling type.
    pub fn instance_methods(&self, name: &str) -> impl Iterator<Item = &Declaration> {
        let ids = self.by_member.get_or_init(|| {
            let mut ids: Vec<_> = self
                .methods
                .values()
                .flatten()
                .copied()
                .filter(|&i| {
                    let d = &self.declarations[i];
                    d.kind == DeclarationKind::Method
                        && !d.class_method
                        && !d.private
                        && !d.owner().is_empty()
                        && d.macro_scope.is_none()
                        && d.name != "initialize"
                })
                .collect();
            ids.sort_unstable_by_key(|&i| &self.declarations[i].name);
            ids
        });
        let start = ids.partition_point(|&i| self.declarations[i].name.as_str() < name);
        let count = ids[start..].partition_point(|&i| self.declarations[i].name == name);
        ids[start..start + count]
            .iter()
            .map(|&i| &self.declarations[i])
    }

    // Includes can be added after the owner is indexed (e.g. record).
    // Index only explicit edges, including those on reopened types.
    pub fn including(&self, name: &str) -> impl Iterator<Item = &Declaration> {
        let by_name = self.by_mixin.get_or_init(|| {
            let mut owners = PathMap::default();
            for &id in self.constants.values().flatten() {
                for mixin in self.declarations[id].mixins(false) {
                    let base = crate::types::parse::Syntax::path_head(mixin);
                    let leaf = base.rsplit("::").next().unwrap();
                    owners.push(&self.paths, leaf, id);
                }
            }
            owners
        });
        by_name
            .get(name)
            .into_iter()
            .flatten()
            .map(|&id| &self.declarations[id])
    }

    fn push(&mut self, mut declaration: Declaration) {
        declaration.rebind(&self.paths);
        // Assign one binder to the whole method, including when an expansion
        // imports this declaration into a different generation.
        let data = &mut *declaration;
        if data.kind == DeclarationKind::Method
            && let Some(vars) = data.saved.as_deref().and_then(SavedSource::variables)
            && let Some(scope) = self.paths.next_scope()
        {
            for ty in data.parameters.iter_mut().filter_map(|p| p.ty.as_mut()) {
                ty.bind(scope, &vars);
            }
            if let Some(Summary::Named(ty)) = &mut data.ty {
                ty.bind(scope, &vars);
            }
            if let Some(fragment) = declaration.deferred_mut() {
                fragment.reset(Some(scope));
            }
        }
        self.register(declaration);
    }

    fn register(&mut self, declaration: Declaration) {
        self.by_member.take();
        self.by_mixin.take();
        self.has_method_missing |=
            declaration.name == "method_missing" && declaration.macro_scope.is_some();
        let pos = self.declarations.len();
        let owner = || {
            if declaration.paths.shared_with(&self.paths) {
                declaration.owner
            } else {
                self.paths.intern(declaration.owner())
            }
        };
        if declaration.is_type()
            || matches!(
                declaration.kind,
                DeclarationKind::Constant | DeclarationKind::EnumMember
            )
        {
            self.constants
                .push(&self.paths, &declaration.qualified(), pos);
        } else if matches!(
            declaration.kind,
            DeclarationKind::Field | DeclarationKind::Variable
        ) {
            self.fields.push_id(&self.paths, owner(), pos);
        } else if declaration.callable() {
            self.methods.push_id(&self.paths, owner(), pos);
        }
        self.declarations.push(declaration);
    }

    fn declare(
        &mut self,
        doc: &Document,
        node: Node,
        id: Node,
        owner: &str,
        kind: DeclarationKind,
    ) {
        self.declare_as(doc, node, id, owner, kind, None);
    }

    fn declare_as(
        &mut self,
        doc: &Document,
        node: Node,
        id: Node,
        owner: &str,
        kind: DeclarationKind,
        alias: Option<&str>,
    ) {
        if id.is_missing() || id.start_byte() == id.end_byte() {
            return;
        }
        let class = node.child_by_field_name("class");
        let full = node
            .parent()
            .filter(|n| n.kind() == "visibility_modifier")
            .unwrap_or(node);
        // Accessors get synthetic signatures. Keep the visibility of the
        // original declaration independently of its display text.
        let visibility = full.child_by_field_name("visibility").map(|n| n.kind());
        let body = node.child_by_field_name("body");
        let mut cursor = node.walk();
        // Stop at the declaration's own terminator, never inside a parameter
        // default or a return type. Retain multiline signatures and visibility.
        let end = node
            .children(&mut cursor)
            .take_while(|c| {
                Some(*c) != body && !matches!(c.kind(), ";" | "end" | "rescue" | "ensure")
            })
            .filter(|c| c.kind() != "comment")
            .last()
            .map_or(node.end_byte(), |n| n.end_byte());
        let mut signature = doc.text[full.start_byte()..end].trim_end();
        // Avoid keeping a whole table or heredoc in the closed-file index.
        if matches!(
            node.kind(),
            "const_assign" | "assign" | "op_assign" | "type_declaration"
        ) && signature.contains('\n')
        {
            signature = &doc.text[full.start_byte()..id.end_byte()];
        }
        let (mut ty, summary_limit) = Limits::capture(|| {
            declared_type(&self.paths, doc, node)
                .filter(|name| name.as_str() != UNKNOWN)
                .map(Summary::Named)
                .or_else(|| {
                    if kind == DeclarationKind::Method {
                        summarize(&self.paths, doc, node)
                    } else if node.kind() == "macro_def" {
                        macros::expression(&self.paths, doc, body?)
                    } else if matches!(kind, DeclarationKind::Field | DeclarationKind::Variable) {
                        field_initializer(&self.paths, doc, node, id)
                    } else if node.kind() == "const_assign" {
                        returns::constant(&self.paths, doc, node, owner)
                    } else {
                        None
                    }
                })
        });
        // The grammar splits an external variable's '$' from its identifier.
        let (name, selection) = if node.kind() == "global_var" {
            let start = node.start_byte();
            (
                &doc.text[start..id.end_byte()],
                doc.byte_span(start, id.end_byte()),
            )
        } else {
            (doc.source(id), doc.span(id))
        };
        let name = alias.unwrap_or(name);
        let type_body = body.filter(|_| {
            matches!(
                node.kind(),
                "class_def" | "struct_def" | "module_def" | "enum_def"
            )
        });
        // Crystal's :ditto: copies the preceding documentation, optionally
        // appending a paragraph. A copied comment does not replace the original.
        let (mut docs, mut nodoc) = doc_comment(doc, full);
        if let Some(text) = docs.as_deref().map(str::trim)
            && (text == ":ditto:" || text.starts_with(":ditto:\n"))
        {
            nodoc = self.last_doc.is_some_and(|i| self.declarations[i].nodoc);
            let previous = self
                .last_doc
                .and_then(|i| self.declarations[i].documentation.as_deref())
                .unwrap_or("");
            let extra = text[":ditto:".len()..].trim_start_matches('\n');
            let combined = format!("{previous}\n\n{extra}");
            docs = (!combined.trim().is_empty()).then(|| combined.trim_matches('\n').to_owned());
        } else if matches!(
            kind,
            DeclarationKind::Method
                | DeclarationKind::Function
                | DeclarationKind::Constant
                | DeclarationKind::EnumMember
        ) || node.kind() == "type_declaration"
        {
            self.last_doc = Some(self.declarations.len());
        }
        let is_macro = node.kind() == "macro_def";
        let scope = if is_macro {
            Some(match body {
                Some(b) => macros::MacroScope::collect(doc, b),
                None => macros::MacroScope::empty(doc, node),
            })
        } else {
            None
        };
        let parameters = if matches!(kind, DeclarationKind::Method | DeclarationKind::Function) {
            parameters(&self.paths, doc, node)
        } else {
            vec![]
        };
        let ((yields, block_inputs), block_limit) = Limits::capture(|| match node.kind() {
            "method_def" => yields(&self.paths, doc, node, &parameters),
            _ => (
                scope.as_ref().is_some_and(|s| s.yields),
                BlockInputs::Unknown,
            ),
        });
        let mut preceding = full;
        while let Some(annotation) = preceding
            .prev_named_sibling()
            .filter(|n| n.kind() == "annotation")
        {
            // Crystal constructs the slice directly. The primitive has
            // neither a body nor a written return type.
            if owner == "Slice"
                && name == "literal"
                && class.is_some()
                && ty.is_none()
                && matches!(
                    doc.source(annotation),
                    "@[Primitive(:slice_literal)]" | "@[::Primitive(:slice_literal)]"
                )
            {
                ty = Some(Summary::Named(self.paths.typed("self")));
            }
            preceding = annotation;
        }
        let annotations = (preceding != full).then(|| {
            doc.text[preceding.start_byte()..full.start_byte()]
                .trim()
                .into()
        });
        let value = node
            .child_by_field_name("rhs")
            .or_else(|| node.child_by_field_name("value"))
            .filter(|_| {
                matches!(
                    kind,
                    DeclarationKind::Field
                        | DeclarationKind::Variable
                        | DeclarationKind::Constant
                        | DeclarationKind::EnumMember
                )
            })
            .map(|rhs| doc.source(rhs).into());
        let deferred = if summary_limit.is_some() || block_limit.is_some() {
            deferred::Deferred::new(doc, node)
        } else {
            None
        };
        let bindings = bindings(
            doc,
            node.child_by_field_name("forall").or_else(|| {
                node.child_by_field_name("name")
                    .filter(|name| name.kind() == "generic_type" && !name.has_error())?
                    .child_by_field_name("params")
            }),
        );
        let saved = (!bindings.is_empty()
            || annotations.is_some()
            || value.is_some()
            || deferred.is_some())
        .then(|| {
            Box::new(SavedSource {
                bindings,
                annotations,
                value,
                deferred,
            })
        });
        let declaration = Declaration(std::sync::Arc::new(DeclarationData {
            form: match node.kind() {
                "alias" => Form::Alias,
                "lib_def" => Form::Library,
                _ if syntax::is_abstract_declaration(node) => Form::Abstract,
                _ => Form::Ordinary,
            },
            start: full.start_byte(),
            saved,
            ancestors: ancestors(
                &self.paths,
                doc,
                node.child_by_field_name("superclass"),
                type_body,
            ),
            name: name.to_string(),
            paths: self.paths.clone(),
            owner: match class.map(|n| doc.source(n)) {
                Some(target) if target != "self" => self.paths.intern(&qualify(owner, target)),
                _ => self.paths.intern(owner),
            },
            kind,
            private: visibility == Some("private"),
            protected: visibility == Some("protected"),
            descendants: 0,
            generated: false,
            macro_origin: None,
            instance_accessor: false,
            field_restriction: matches!(kind, DeclarationKind::Field | DeclarationKind::Variable)
                && node.kind() == "type_declaration",
            lazy_field: (kind == DeclarationKind::Field && node.kind() == "op_assign")
                .then_some(LazyField::OrAssign),
            implicit_enum_method: false,
            literal_enum: node.kind() == "enum_def"
                && !node.has_error()
                && body.is_some_and(|b| {
                    b.named_children(&mut b.walk()).all(|child| {
                        child.is_extra() || matches!(child.kind(), "constant" | "const_assign")
                    })
                }),
            class_method: class.is_some()
                || (kind == DeclarationKind::Function && !owner.is_empty()),
            foreign: matches!(
                node.kind(),
                "c_struct_fields" | "union_fields" | "c_struct_def" | "union_def" | "type_def"
            ) || matches!(node.kind(), "fun_def" | "global_var")
                && node
                    .parent()
                    .and_then(|n| n.parent())
                    .is_some_and(|n| n.kind() == "lib_def"),
            signature: signature.to_string(),
            return_slot: if (node.kind() == "method_def"
                || kind == DeclarationKind::Constant && node.kind() == "const_assign")
                && node.child_by_field_name("type").is_none()
            {
                return_anchor(node, id)
                    .and_then(|n| n.end_byte().checked_sub(full.start_byte()))
                    .filter(|&end| signature.is_char_boundary(end))
                    .map(|end| end as u32)
            } else {
                None
            },
            documentation: docs.map(String::into_boxed_str),
            nodoc,
            yields,
            block_inputs,
            block_inputs_limited: block_limit.is_some(),
            summary_limited: summary_limit.is_some(),
            macro_scope: is_macro.then(|| Box::new(scope.unwrap_or_default())),
            parameters: parameters.into(),
            ty,
            range: doc.span(full),
            selection,
        }));
        let nested = declaration.is_type().then(|| declaration.qualified());
        let pos = self.declarations.len();
        self.push(declaration);
        // External variables and C fields expose a reader and writer at
        // the field's declaration. The '$' belongs only to the variable.
        if self.declarations[pos].foreign
            && matches!(kind, DeclarationKind::Field | DeclarationKind::Variable)
        {
            for suffix in ["", "="] {
                let mut accessor = self.declarations[pos].clone();
                accessor.kind = DeclarationKind::Method;
                accessor.selection = doc.span(id);
                let ty = match &self.declarations[pos].ty {
                    Some(Summary::Named(ty)) => Some(ty),
                    _ => None,
                };
                accessor.accessor(
                    doc.source(id),
                    suffix,
                    kind == DeclarationKind::Variable,
                    ty,
                );
                self.push(accessor);
            }
        }
        if kind == DeclarationKind::Method
            && class.is_none()
            && let Some(params) = node.child_by_field_name("params")
        {
            let mut cursor = params.walk();
            for param in params.named_children(&mut cursor) {
                if matches!(param.kind(), "param" | "block_param") {
                    self.visit(doc, param, owner);
                }
            }
        }
        // Keep direct constructor and setter writes. Lazy defaults can
        // also occur inside alternatives. Never cross a block boundary.
        let mut declared = vec![];
        if kind == DeclarationKind::Method
            && class.is_none()
            && let Some(body) = body
            && (name == "initialize"
                || !owner.is_empty() && (name.ends_with('=') || doc.source(body).contains("||=")))
        {
            let mut pending = vec![(body, true)];
            while let Some((node, direct)) = pending.pop() {
                match node.kind() {
                    "expressions" | "if" | "unless" | "then" | "else" | "elsif" | "case"
                    | "when" | "in" | "conditional" | "return" => {
                        let start = pending.len();
                        pending.extend(
                            node.named_children(&mut node.walk())
                                .map(|child| (child, node == body)),
                        );
                        pending[start..].reverse();
                    }
                    "assign" | "op_assign" => {
                        let direct = direct && node.kind() == "assign";
                        if let Some(rhs) = node.child_by_field_name("rhs") {
                            pending.push((rhs, direct));
                        }
                        let Some(field) = node.child_by_field_name("lhs").filter(|f| {
                            f.kind() == "instance_var"
                                && !f.is_missing()
                                && !f.byte_range().is_empty()
                        }) else {
                            continue;
                        };
                        let setter =
                            direct && name.strip_suffix('=') == doc.source(field).strip_prefix('@');
                        if (direct && name == "initialize")
                            || setter
                            || (node.kind() == "op_assign"
                                && logical_assignment(doc, node) == Some(false))
                        {
                            self.declare(doc, node, field, owner, DeclarationKind::Field);
                            self.declarations.last_mut().unwrap().generated = true;
                            declared.push(field.id());
                        }
                    }
                    _ => {}
                }
            }
        }
        if node.kind() == "method_def" && !owner.is_empty() {
            self.field_writes(doc, node, owner, &declared);
        }
        if let (Some(owner), Some(body)) = (nested, body) {
            let sites = self.sites.len();
            self.visit(doc, body, &owner);
            if kind == DeclarationKind::Enum {
                self.implicit_enum_methods(doc, full, body, id, &owner);
            }
            if nodoc {
                self.hide_since(pos + 1, sites);
            }
        }
        self.declarations[pos].descendants = self.declarations.len() - pos - 1;
        // Missing an 'end' can leave the next method inside this body.
        // Recover it as a sibling. Crystal methods cannot nest.
        if kind == DeclarationKind::Method
            && doc.tree.root_node().has_error()
            && let Some(body) = body
        {
            let mut cursor = body.walk();
            for child in body.named_children(&mut cursor) {
                if matches!(
                    child.kind(),
                    "method_def" | "abstract_method_def" | "visibility_modifier"
                ) {
                    self.visit(doc, child, owner);
                }
            }
        }
    }
}

#[test]
fn index_uses_owners_and_real_source_spans() {
    let doc = Document::new(
        &mut crate::parser(),
        "require \"./user\"\nmodule App\n class User\n def name : String\n \"hi\"\n end\n end\nend"
            .into(),
        1,
    );
    let index = Index::collect(&doc);
    assert_eq!(index.requires, ["./user"]);
    assert_eq!(
        index.declarations.len(),
        3,
        "{}",
        doc.tree.root_node().to_sexp()
    );
    let name = &index.declarations[2];
    assert_eq!(name.owner(), "App::User");
    assert_eq!(name.ty, Some(Summary::Named(index.paths.typed("String"))));
    assert_eq!(name.selection.start.character, 5);
}

#[cfg(test)]
mod member_tests {
    use super::*;

    #[test]
    fn nodoc_follows_declarations_and_their_children_but_not_reopenings() {
        let text = r#"# :nodoc:
class Client
  getter internal : Int32
  generate
end
class Client
  # :nodoc:
  @[Deprecated]
  def old; end
  # :ditto:
  def older; end
  # Description mentioning :nodoc: is ordinary prose.
  def current; end
end"#;
        let mut parser = crate::parser();
        let doc = Document::new(&mut parser, text.into(), 1);
        let mut index = Index::collect(&doc);
        assert!(index.add_expansion(
            &doc,
            &mut parser,
            (4, 3),
            "Client",
            "def generated; end",
            &Default::default(),
        ));
        let public: Vec<_> = index
            .declarations
            .iter()
            .filter(|d| !d.nodoc)
            .map(|d| d.name.as_str())
            .collect();
        assert_eq!(public, ["Client", "current"]);
        let edited = Document::new(&mut parser, text.replace("# :nodoc:", ""), 2);
        assert!(!Index::collect(&doc).same_macro_declarations(&Index::collect(&edited)));
    }

    #[test]
    fn importing_a_declaration_rebinds_nested_returns_and_yield_inputs() {
        let text = r#"def build(item)
  yield [1]
  {Widget.new, compute { 1 }, "done", item.try(&.as?(Article))}
end"#;
        let generated = Index::fragment(&mut crate::parser(), text.into(), "Factory").unwrap();
        let mut dest = Index::default();
        dest.push(generated.declarations[0].clone());
        let d = &dest.declarations[0];
        let Some(Summary::Tuple(parts)) = &d.ty else {
            panic!("{:?}", d.ty)
        };
        let [
            Summary::ClassCall { owner, .. },
            Summary::Send {
                block_result: Some(result),
                ..
            },
            Summary::Named(value),
            Summary::Projection {
                block_result: Some(projected),
                ..
            },
        ] = &**parts
        else {
            panic!("{parts:?}")
        };
        let BlockInputs::Sites(sites) = &d.block_inputs else {
            panic!()
        };
        let Summary::Named(input) = &sites[0].values[0].value else {
            panic!()
        };
        for (ty, text) in [
            (owner, "Widget"),
            (result, "Int32"),
            (value, "String"),
            (input, "Array(Int32)"),
            (projected, "Article?"),
        ] {
            assert_eq!(ty.as_str(), text);
            assert!(std::ptr::eq(ty.as_str(), dest.paths.typed(text).as_str()));
        }
    }

    #[test]
    fn type_parameters_belong_to_the_declared_name_only() {
        let src = "private abstract class App::Box(T, *U) < Parent(V); end\nmodule Marker(\n T,\n K); end\nclass Box < Parent(T); end";
        let doc = Document::new(&mut crate::parser(), src.into(), 1);
        let index = Index::collect(&doc);
        let declarations = &index.declarations;
        assert_eq!(declarations[0].type_parameters(), Some(vec!["T", "*U"]));
        assert_eq!(declarations[1].type_parameters(), Some(vec!["T", "K"]));
        assert_eq!(declarations[2].type_parameters(), None);
        assert!(declarations.iter().all(|d| !d.has_forall()));
    }

    #[test]
    fn forall_restrictions_survive_import_and_do_not_capture_constants() {
        let src = "def copy(x : T, y : Box(T), z : Lib::T) : T forall T; x; end";
        let f = Index::fragment(&mut crate::parser(), src.into(), "Factory").unwrap();
        let mut dest = Index::default();
        dest.push(f.declarations[0].clone());
        for index in [&f, &dest] {
            let method = &index.declarations[0];
            let ty = |slot: usize| method.parameters[slot].ty.as_ref().unwrap();
            assert!(ty(0).is_parameter());
            assert!(!ty(1).is_parameter());
            assert!(!ty(2).is_parameter());
            let Some(Summary::Named(result)) = &method.ty else {
                panic!()
            };
            assert!(result.is_parameter());
            assert!(!index.paths.typed("T").is_parameter());
        }
    }

    #[test]
    fn importing_an_alternative_rebinds_both_literal_and_constant_exits() {
        let src = "def result; @value || FALLBACK || source.try(&.as?(Widget)) || 0; end";
        let mut fragment = Index::fragment(&mut crate::parser(), src.into(), "Factory").unwrap();
        let mut dest = Index::default();
        dest.push(fragment.declarations.pop().unwrap());
        let Some(Summary::Paths(exits)) = &dest.declarations[0].ty else {
            panic!("{:?}", dest.declarations[0].ty)
        };
        let returns::Source::Constant(name) = &exits[1].source else {
            panic!()
        };
        let returns::Source::Call {
            block_result: Some(result),
            ..
        } = &exits[2].source
        else {
            panic!()
        };
        let returns::Source::Literal(literal) = &exits[3].source else {
            panic!()
        };
        for (ty, expected) in [
            (name, "FALLBACK"),
            (literal, "Int32"),
            (result.as_ref(), "Widget?"),
        ] {
            assert!(std::ptr::eq(
                ty.as_str(),
                dest.paths.typed(expected).as_str()
            ));
        }
    }

    #[test]
    fn reverse_lookup_keeps_overloads_and_rebuilds_after_an_overlay() {
        let text = r#"def emit; end
class Writer
  getter ready : Bool
  def emit; end
  def emit(x); end
  def self.emit(x); end
  private def emit(a, b); end
  protected def emit(a, b, c); end
  macro emit(name); end
end"#;
        let doc = Document::new(&mut crate::parser(), text.into(), 0);
        let mut index = Index::collect(&doc);
        assert_eq!(index.instance_methods("ready").count(), 1);
        assert_eq!(index.instance_methods("emit").count(), 3);
        assert_eq!(index.instance_methods("em").count(), 0);
        let mut added = index.instance_methods("emit").next().unwrap().clone();
        added.set_owner("Printer");
        index.push(added);
        assert_eq!(index.instance_methods("emit").count(), 4);
        assert_eq!(index.instance_methods("ready").count(), 1);
    }
}
