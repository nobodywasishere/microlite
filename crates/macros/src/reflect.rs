//! Follow declaration handles, reading bodies on demand. Resolve an
//! unrestricted return type or an incomplete constant to unknown rather
//! than evaluating Crystal code to fill in the gaps.
use super::{CompilerTarget, Context, Eval, Value};
use crate::{
    document::Document,
    index::{Declaration, ParameterKind, Summary, declared_spelling, qualify},
    target::CONSTANTS,
    types::{
        generics,
        parse::{Kind, List, Syntax},
        unions,
    },
};
use microlite_index::DeclarationKind;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[derive(Default)]
pub(super) struct Reads {
    pub owners: HashSet<String>,
    // Owners whose instance or class variables were listed.
    pub fields: HashSet<String>,
    pub methods: HashSet<(usize, usize)>,
    pub method_names: HashSet<String>,
    pub method_tables: HashSet<String>,
}

// Narrow lookups to files that can contribute a declaration. Macros may
// append members to an earlier file after later files have been registered.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct Owners {
    files: HashMap<String, Vec<usize>>,
    // Active only while collecting declarations. Interactive readers can
    // share the frozen index without recording further dependencies.
    #[serde(skip)]
    reads: std::sync::Mutex<Option<Reads>>,
}

impl Owners {
    pub(super) fn trace(&self) {
        *self.reads.lock().unwrap() = Some(Reads::default());
    }

    pub(super) fn take_reads(&self) -> Reads {
        self.reads.lock().unwrap().take().unwrap_or_default()
    }

    fn observe(&self, path: &str) {
        if let Some(reads) = self.reads.lock().unwrap().as_mut() {
            reads.owners.insert(path.to_owned());
        }
    }

    fn observe_fields(&self, path: &str) {
        if let Some(reads) = self.reads.lock().unwrap().as_mut() {
            reads.fields.insert(path.to_owned());
        }
    }

    // Both a successful lookup and a miss can change after a rename.
    fn observe_method_name(&self, owner: &str, name: &str) {
        if let Some(reads) = self.reads.lock().unwrap().as_mut() {
            reads.method_names.insert(qualify(owner, name));
        }
    }

    pub(super) fn len(&self) -> usize {
        self.files.len()
    }

    pub fn files_for(&self, path: &str) -> &[usize] {
        self.files.get(path).map(Vec::as_slice).unwrap_or_default()
    }

    pub(super) fn register(&mut self, file: usize, index: &crate::index::Index, from: usize) {
        if !index.global_includes.is_empty() {
            self.add("", file);
        }
        for d in index.declarations.iter().skip(from) {
            if d.is_type()
                || matches!(
                    d.kind,
                    DeclarationKind::Constant | DeclarationKind::EnumMember
                )
            {
                let path = d.qualified();
                self.add(
                    path.rsplit_once("::").map_or("", |(parent, _)| parent),
                    file,
                );
                self.add(&path, file);
            } else if d.callable()
                || matches!(d.kind, DeclarationKind::Field | DeclarationKind::Variable)
            {
                self.add(d.owner(), file);
            }
        }
    }

    fn add(&mut self, owner: &str, file: usize) {
        if let Some(files) = self.files.get_mut(owner) {
            if files.last() != Some(&file)
                && let Err(i) = files.binary_search(&file)
            {
                files.insert(i, file);
            }
        } else {
            self.files.insert(owner.into(), vec![file]);
        }
    }
}

fn syntax(text: &str) -> Document {
    Document::new(&mut crate::parser(), text.into(), 0)
}

fn expression(doc: &Document) -> Option<tree_sitter::Node<'_>> {
    let root = doc.complete_root()?;
    if root.named_child_count() != 1 {
        return None;
    }
    root.named_child(0)
}

fn literal(text: &str) -> Option<Value> {
    let doc = syntax(text);
    let node = expression(&doc)?;
    if node.kind().starts_with("macro_") {
        return None;
    }
    Value::syntax(&doc, node)
}

impl Eval<'_> {
    pub(super) fn resolve(&mut self, path: &str, optional: bool, depth: usize) -> Option<Value> {
        if let Some(types) = &self.types
            && let Some(ty) = types.arguments.get(path)
        {
            let ty = ty.as_ref()?;
            return Some(
                ty.parse()
                    .map_or_else(|_| Value::Type(ty.clone()), Value::Int),
            );
        }
        self.ctx
            .resolve_with(path, optional, &mut self.scopes, |uri, d| {
                let text = d.initializer()?;
                let doc = syntax(text);
                let node = expression(&doc)?;
                if !node.kind().starts_with("macro_") {
                    return Value::syntax(&doc, node);
                }

                // A macro constant holds the syntax it emits. Evaluate it where it
                // was defined, with fresh bindings but the caller's remaining budget.
                let ctx = Context {
                    inputs: self.ctx.inputs.map(|view| view.at(uri)),
                    owner: d.owner(),
                    uri,
                    before: d.start,
                    ..*self.ctx
                };
                let mut inner = Eval::new(&ctx, &doc, node);
                inner.remaining = self.remaining.checked_sub(text.len())?;
                let result = inner.emit(&doc, node, depth);
                self.remaining = inner.remaining;
                result?;
                literal(&inner.output)
            })
    }
}

fn key(value: &Value) -> Option<&str> {
    match value {
        Value::Str(k) | Value::Symbol(k) | Value::Id(k) | Value::Type(k) | Value::Ast(_, k) => {
            Some(k)
        }
        _ => None,
    }
}

fn base(name: &str) -> &str {
    generics::base(Syntax::instance(name).unwrap_or(name)).trim_start_matches("::")
}

fn application<'s, 'a>(ty: &'s Syntax<'a>) -> (&'a str, Option<&'s List<'a>>) {
    let (path, args) =
        generics::application(ty).map_or((ty.text(), None), |(name, args)| (name, Some(args)));
    (path.trim_start_matches("::"), args)
}

fn field<'a>(item: &Syntax<'a>) -> Option<(&'a str, &'a str)> {
    let Kind::Field { name, ty } = &item.kind else {
        return None;
    };
    Some((name.trim_matches('"'), ty.text()))
}

// Root types Crystal::Program installs even before loading the prelude.
// Keep lexical lookup first: App::String can shadow ::String.
pub fn builtin(name: &str) -> Option<(DeclarationKind, Option<&'static str>)> {
    Some(match name {
        "Object" => (DeclarationKind::Class, None),
        "Reference" => (DeclarationKind::Class, Some("Object")),
        "String" | "Array" | "Hash" | "Regex" | "Exception" => {
            (DeclarationKind::Class, Some("Reference"))
        }
        "Value" => (DeclarationKind::Struct, Some("Object")),
        "Nil" | "Bool" | "Char" | "Symbol" | "Number" | "Struct" | "Enum" | "Class" => {
            (DeclarationKind::Struct, Some("Value"))
        }
        "Range" | "Slice" | "Pointer" | "Tuple" | "NamedTuple" | "StaticArray" | "Proc" => {
            (DeclarationKind::Struct, Some("Struct"))
        }
        "Enumerable" | "Indexable" | "Crystal" | "GC" => (DeclarationKind::Module, None),
        "Void" | "NoReturn" | "Union" => (DeclarationKind::Intrinsic, None),
        _ => (
            DeclarationKind::Struct,
            Some(crate::types::numbers::parent(name)?),
        ),
    })
}

// Normalize type syntax once before looking up the named type. Arrows
// and tuple braces have no declaration of their own.
fn nominal<'a>(ty: &Syntax<'a>) -> Cow<'a, str> {
    Cow::Owned(match &ty.kind {
        Kind::Group(inner) => return nominal(inner),
        Kind::NamedTuple(fields) => format!("NamedTuple({})", fields.texts().join(", ")),
        Kind::Tuple(fields) => format!("Tuple({})", fields.texts().join(", ")),
        Kind::Proc { params, result, .. } => {
            let mut types = params.texts();
            types.push(result.as_deref().map_or("Nil", Syntax::text));
            format!("Proc({})", types.join(", "))
        }
        Kind::Pointer(inner) => format!("Pointer({})", inner.text()),
        Kind::StaticArray { element, size } => {
            format!("StaticArray({}, {})", element.text(), size.text())
        }
        _ => return Cow::Borrowed(ty.text()),
    })
}

fn primitive(ty: &str) -> bool {
    matches!(ty, "Bool" | "Char" | "Symbol" | "Nil")
        || matches!(crate::types::numbers::parent(ty), Some("Int" | "Float"))
}

fn visibility(d: &Declaration) -> Value {
    Value::Symbol(
        if d.private {
            "private"
        } else if d.protected {
            "protected"
        } else {
            "public"
        }
        .into(),
    )
}

fn type_expr(ty: Option<&str>) -> Value {
    let Some(ty) = ty else { return Value::Nop };
    let syntax = Syntax::parse(ty);
    let kind = match syntax.as_ref().map(|ty| &ty.kind) {
        Some(Kind::Metaclass(_)) => "Metaclass",
        Some(Kind::Proc { .. }) => "ProcNotation",
        Some(Kind::TypeOf(_)) => "TypeOf",
        _ if syntax.as_ref().is_some_and(|ty| unions::arms(ty).len() > 1) => "Union",
        Some(
            Kind::Tuple(_)
            | Kind::NamedTuple(_)
            | Kind::Pointer(_)
            | Kind::StaticArray { .. }
            | Kind::Path { args: Some(_), .. }
            | Kind::Member { args: Some(_), .. },
        ) => "Generic",
        _ => "Path",
    };
    Value::Ast(kind.into(), ty.into())
}

impl Context<'_> {
    fn declaration(&self, f: usize, i: usize) -> Option<&Declaration> {
        let d = self.files.get(f)?.1.declarations.get(i)?;
        // Iterating a method table need not inspect every signature. Record
        // the handle when a macro actually reads the method or an argument.
        if d.kind == DeclarationKind::Method
            && let Some(owners) = self.owners
            && let Some(reads) = owners.reads.lock().unwrap().as_mut()
        {
            reads.methods.insert((f, i));
        }
        Some(d)
    }

    fn visible(&self, uri: &str, d: &Declaration) -> bool {
        uri != self.uri || d.start == 0 || d.start < self.before
    }

    fn files_for(&self, path: &str) -> impl Iterator<Item = (usize, &str, &crate::index::Index)> {
        let subset = self.owners.map(|map| map.files_for(path));
        (0..subset.map_or(self.files.len(), <[usize]>::len)).map(move |i| {
            let file = subset.map_or(i, |files| files[i]);
            let (uri, index) = self.files[file];
            (file, uri, index)
        })
    }

    fn definitions<'a>(&'a self, path: &'a str) -> impl Iterator<Item = &'a Declaration> {
        self.located_definitions(path).map(|(_, d)| d)
    }

    fn located_definitions<'a>(
        &'a self,
        path: &'a str,
    ) -> impl Iterator<Item = (&'a str, &'a Declaration)> {
        self.files_for(path).flat_map(move |(_, uri, index)| {
            index
                .constants
                .get(path)
                .into_iter()
                .flatten()
                .filter_map(move |&i| {
                    let d = &index.declarations[i];
                    self.visible(uri, d).then_some((uri, d))
                })
        })
    }

    // Search the lexical namespaces first. Absolute paths bypass them.
    fn lookup_with(scope: &str, path: &str, known: impl Fn(&str) -> bool) -> Option<String> {
        let mut owner = if path.starts_with("::") {
            ""
        } else {
            base(scope)
        };
        let name = base(path);
        loop {
            let qualified = qualify(owner, name);
            if known(&qualified) || builtin(&qualified).is_some() {
                return Some(qualify(owner, path));
            }
            if owner.is_empty() {
                break;
            }
            owner = owner.rsplit_once("::").map_or("", |p| p.0);
        }
        None
    }

    fn lookup(&self, scope: &str, path: &str) -> Option<String> {
        Self::lookup_with(scope, path, |name| {
            self.target.predefined(name) || self.definitions(name).next().is_some()
        })
    }

    // For an unqualified constant, Crystal searches included modules and
    // superclasses before the enclosing namespace. Resolve the hierarchy
    // edges themselves with lexical lookup to avoid recursive searches.
    fn lookup_member(
        &self,
        mut scope: &str,
        path: &str,
        scopes: &mut BTreeMap<String, Vec<String>>,
    ) -> Option<String> {
        let head = base(path);
        if !path.starts_with("::") && !head.contains("::") {
            while !scope.is_empty() {
                // Unqualified names in the same expansion search the same
                // ancestors. Keep this local to the expansion so new declarations
                // and dependency tracking are observed on the next invocation.
                if !scopes.contains_key(scope) {
                    scopes.insert(scope.to_owned(), self.hierarchy(scope)?);
                }
                for ancestor in &scopes[scope] {
                    let owner = base(ancestor);
                    let member = qualify(owner, head);
                    if self.target.predefined(&member) || self.definitions(&member).next().is_some()
                    {
                        return Some(qualify(owner, path));
                    }
                }
                scope = scope.rsplit_once("::").map_or("", |p| p.0);
            }
        }
        self.lookup(scope, path)
    }

    pub(super) fn resolve(&self, path: &str) -> Option<Value> {
        self.resolve_with(path, false, &mut BTreeMap::new(), |_, d| {
            literal(d.initializer()?)
        })
    }

    fn resolve_with(
        &self,
        path: &str,
        optional: bool,
        scopes: &mut BTreeMap<String, Vec<String>>,
        read: impl FnOnce(&str, &Declaration) -> Option<Value>,
    ) -> Option<Value> {
        // A depth-first traversal with explicit leave events distinguishes
        // a cycle from a diamond and evaluates each shared alias only once.
        let mut pending = Vec::new();
        for ty in unions::arms(&Syntax::parse(path)?) {
            let Some(member) = self.lookup_member(self.owner, &nominal(ty), scopes) else {
                return optional.then_some(Value::Nil);
            };
            pending.push((member, false));
        }
        let mut visiting = BTreeSet::new();
        let mut done = BTreeSet::new();
        let mut names = BTreeSet::new();
        while let Some((member, leaving)) = pending.pop() {
            if leaving {
                visiting.remove(&member);
                done.insert(member);
                continue;
            }
            if done.contains(&member) {
                continue;
            }
            if let Some((uri, d)) = self.located_definitions(base(&member)).next() {
                if !d.is_type() {
                    if !pending.is_empty() || !names.is_empty() {
                        return None;
                    }
                    return read(uri, d);
                }
                if d.is_alias() {
                    let Summary::Named(target) = d.ty.as_ref()? else {
                        return None;
                    };
                    if !visiting.insert(member.clone()) {
                        return None;
                    }
                    let class = Syntax::instance(&member).is_some();
                    pending.push((member.clone(), true));
                    for arm in unions::arms(&Syntax::parse(target)?) {
                        let mut resolved = self.lookup_member(d.owner(), &nominal(arm), scopes)?;
                        if class && Syntax::instance(&resolved).is_none() {
                            resolved.push_str(".class");
                        }
                        pending.push((resolved, false));
                    }
                    continue;
                }
            } else if self.target.predefined(&member) {
                return (pending.is_empty() && names.is_empty())
                    .then(|| self.target.compiler_constant(&member))
                    .flatten();
            }
            names.insert(member);
        }
        if names.len() > 1 {
            names.remove("NoReturn");
        }
        let nil = names.remove("Nil");
        let mut names = names.into_iter().collect::<Vec<_>>();
        if nil {
            if let [one] = names.as_slice() {
                return Some(Value::Type(format!("{one}?")));
            }
            names.push("Nil".into());
        }
        (!names.is_empty()).then(|| Value::Type(names.join(" | ")))
    }

    pub(super) fn render(&self, value: &Value) -> Option<String> {
        Some(match *value {
            Value::Method(f, i) => self.declaration(f, i)?.signature.clone(),
            Value::Arg(f, i, p) => self.declaration(f, i)?.parameters.get(p)?.label.clone(),
            Value::Field(f, i) => self.declaration(f, i)?.name.trim_start_matches('@').into(),
            _ => return value.render(),
        })
    }

    pub(super) fn superclass(&self, owner: &str) -> Option<String> {
        if let Some(d) = self.definitions(owner).find(|d| d.superclass().is_some()) {
            return self.lookup(d.owner(), d.superclass()?);
        }
        if let Some((_, parent)) = builtin(owner) {
            return parent.map(str::to_owned);
        }
        Self::default_parent(self.definitions(owner).next()?).map(str::to_owned)
    }

    fn default_parent(d: &Declaration) -> Option<&'static str> {
        match d.kind {
            DeclarationKind::Struct => Some("Struct"),
            DeclarationKind::Class if d.is_class() => Some("Reference"),
            DeclarationKind::Enum => Some("Enum"),
            _ => None,
        }
    }

    // Build reverse edges once. Reopenings preserve first-declaration order,
    // including when the superclass is specified in another file.
    fn subclasses(&self, root: &str, recursive: bool) -> Option<Value> {
        let mut positions = BTreeMap::new();
        let mut types = Vec::new();
        for &(uri, index) in self.files {
            for d in &index.declarations {
                if !matches!(
                    d.kind,
                    DeclarationKind::Class | DeclarationKind::Enum | DeclarationKind::Struct
                ) || !self.visible(uri, d)
                {
                    continue;
                }
                let name = d.qualified();
                if let Some(&i) = positions.get(&name) {
                    if d.superclass().is_some() {
                        types[i] = d;
                    }
                } else {
                    positions.insert(name, types.len());
                    types.push(d);
                }
            }
        }
        let mut children = BTreeMap::<String, Vec<String>>::new();
        for d in types {
            let name = d.qualified();
            let parent = if let Some(parent) = d.superclass() {
                Self::lookup_with(d.owner(), parent, |ty| positions.contains_key(ty))
            } else if let Some((_, parent)) = builtin(&name) {
                parent.map(str::to_owned)
            } else {
                Self::default_parent(d).map(str::to_owned)
            };
            if let Some(parent) = parent {
                // Foo(T) sees every specialization. Foo(Int32) sees only its own.
                let key = if parent == root {
                    parent
                } else {
                    base(&parent).to_owned()
                };
                children.entry(key).or_default().push(name);
            }
        }
        // Crystal enumerates each branch depth first. Consuming each list
        // also terminates on temporarily cyclic source while editing.
        let mut pending = children.remove(root).unwrap_or_default();
        pending.reverse();
        let mut result = Vec::new();
        while let Some(child) = pending.pop() {
            if child == root {
                continue;
            }
            if recursive && let Some(deeper) = children.remove(&child) {
                pending.extend(deeper.into_iter().rev());
            }
            result.push(Value::Type(child));
        }
        Some(Value::Array(result))
    }

    // The last include wins. Merge reopenings and stop at cycles in
    // partially edited class and module hierarchies.
    pub(super) fn hierarchy(&self, owner: &str) -> Option<Vec<String>> {
        let mut pending = vec![owner.to_string()];
        let mut ordered = Vec::new();
        let mut seen = BTreeSet::new();
        while let Some(name) = pending.pop() {
            let ty = base(&name);
            if !seen.insert(ty.to_string()) {
                continue;
            }
            if let Some(parent) = self.superclass(ty) {
                pending.push(parent);
            }
            for d in self.definitions(ty) {
                // A superclass can be an alias. Follow nominal targets in
                // their declaring scope using the same cycle guard as includes.
                if d.is_alias()
                    && let Some(Summary::Named(target)) = &d.ty
                    && Syntax::parse(target).is_some_and(|t| matches!(t.kind, Kind::Path { .. }))
                    && let Some(path) = self.lookup(d.owner(), target)
                {
                    pending.push(path);
                }
                for included in d.mixins(false) {
                    if let Some(module) = self.lookup(ty, included) {
                        pending.push(module);
                    }
                }
            }
            ordered.push(name);
        }
        Some(ordered)
    }

    pub(super) fn defines_class_method(&self, owner: &str, name: &str) -> bool {
        let owner = base(owner);
        if let Some(owners) = self.owners {
            owners.observe_method_name(owner, name);
        }
        self.files_for(owner).any(|(_, uri, index)| {
            index.methods.get(owner).into_iter().flatten().any(|&id| {
                let d = &index.declarations[id];
                d.kind == DeclarationKind::Method
                    && d.class_method
                    && d.name == name
                    && self.visible(uri, d)
            })
        })
    }

    fn members(&self, path: &str, class: bool, name: &str, args: &[Value]) -> Option<Value> {
        let fields = matches!(name, "instance_vars" | "class_vars");
        let mut seen = BTreeSet::new();
        let mut out = vec![];
        let scopes = if matches!(name, "methods" | "class_vars") {
            vec![path.into()]
        } else {
            self.hierarchy(path)?
        };
        for scope in scopes {
            let owner = base(&scope);
            if let Some(owners) = self.owners {
                owners.observe(owner);
                if fields {
                    owners.observe_fields(owner);
                } else if name != "has_method?"
                    && let Some(reads) = owners.reads.lock().unwrap().as_mut()
                {
                    // Even enumerating an empty collection observes its length.
                    reads.method_tables.insert(owner.to_owned());
                }
                if name == "has_method?"
                    && let Some(method) = args.first().and_then(key)
                {
                    owners.observe_method_name(owner, method);
                }
            }
            for (f, uri, index) in self.files_for(owner) {
                let ids = if fields {
                    &index.fields
                } else {
                    &index.methods
                };
                for &i in ids.get(owner).into_iter().flatten() {
                    let d = &index.declarations[i];
                    if !self.visible(uri, d) {
                        continue;
                    }
                    if fields {
                        if (d.kind == DeclarationKind::Variable) != (name == "class_vars")
                            || !d.name.starts_with('@')
                            // A write can describe only part of the type.
                            || d.lazy_field.is_some_and(|lazy| lazy.is_write())
                            || !seen.insert(&d.name)
                        {
                            continue;
                        }
                        out.push(Value::Field(f, i));
                    } else if d.kind == DeclarationKind::Method && d.class_method == class {
                        if name == "has_method?" {
                            if key(args.first()?)? == d.name {
                                return Some(Value::Bool(true));
                            }
                        } else {
                            out.push(Value::Method(f, i));
                        }
                    }
                }
            }
        }
        Some(if name == "has_method?" {
            Value::Bool(false)
        } else {
            Value::Array(out)
        })
    }

    fn constants(&self, owner: &str) -> Option<Value> {
        let mut seen = BTreeSet::new();
        let mut out = vec![];
        if owner == "Crystal" {
            for &name in CONSTANTS {
                if !self.target.predefined(&format!("Crystal::{name}")) {
                    continue;
                }
                seen.insert(name.to_owned());
                out.push(Value::Id(name.into()));
            }
        }
        for (_, uri, index) in self.files_for(owner) {
            for d in &index.declarations {
                if !(d.is_type()
                    || matches!(
                        d.kind,
                        DeclarationKind::Constant | DeclarationKind::EnumMember
                    ))
                    || !self.visible(uri, d)
                {
                    continue;
                }
                let name = if d.name.contains("::") {
                    let qualified = d.qualified();
                    let (parent, name) = qualified.rsplit_once("::").unwrap_or(("", &qualified));
                    if parent != owner {
                        continue;
                    }
                    name.to_owned()
                } else if d.owner() == owner {
                    d.name.clone()
                } else {
                    continue;
                };
                if seen.insert(name.clone()) {
                    out.push(Value::Id(name));
                }
            }
        }
        Some(Value::Array(out))
    }

    fn includers(&self, ty: &str) -> Value {
        let mut types = Vec::new();
        let mut seen = BTreeSet::new();
        for &(uri, index) in self.files {
            for d in &index.declarations {
                if !d.is_type() || !self.visible(uri, d) {
                    continue;
                }
                for class in [false, true] {
                    if d.mixins(class).any(|module| {
                        self.lookup(&d.qualified(), module)
                            .is_some_and(|resolved| resolved == ty || base(&resolved) == ty)
                    }) {
                        let mut name = d.qualified();
                        if class {
                            name.push_str(".class");
                        }
                        if seen.insert(name.clone()) {
                            types.push(Value::Type(name));
                        }
                    }
                }
            }
        }
        Value::Array(types)
    }

    // Like Crystal's stable_abi?, decline extensible structs and modules.
    // The target, never the WASM process, determines address width.
    pub(super) fn layout(&self, path: &str, depth: usize) -> Option<(u32, u32)> {
        let depth = depth.checked_sub(1)?;
        let Value::Type(ty) = self.resolve(path)? else {
            return None;
        };
        let pointer = || match self.target.arch? {
            "x86_64" | "aarch64" => Some(8u32),
            "i386" | "arm" | "wasm32" => Some(4),
            "avr" => Some(2),
            _ => None,
        };
        let align_up = |n: u32, a: u32| n.checked_next_multiple_of(a);
        let ty = Syntax::parse(&ty)?;
        let (path, args) = application(&ty);
        let size = match (path, args) {
            ("Nil", None) => return Some((0, 1)),
            ("Void" | "Bool" | "Int8" | "UInt8", None) => 1,
            ("Int16" | "UInt16" | "Float16", None) => 2,
            ("Int32" | "UInt32" | "Float32" | "Char" | "Symbol", None) => 4,
            ("Int64" | "UInt64" | "Float64", None) => 8,
            ("Int128" | "UInt128", None) => 16,
            _ if matches!(ty.kind, Kind::Metaclass(_)) => 4,
            ("Pointer", Some(_)) => pointer()?,
            ("Proc", Some(_)) => return Some((2 * pointer()?, pointer()?)),
            ("StaticArray", Some(args)) => {
                let [item, count] = &*args.items else {
                    return None;
                };
                let (size, align) = self.layout(item.text(), depth)?;
                return Some((size.checked_mul(count.text().parse().ok()?)?, align));
            }
            ("Tuple" | "NamedTuple", Some(args)) => {
                let mut size = 0;
                let mut align = 1;
                for item in &args.items {
                    let item = if path == "NamedTuple" {
                        field(item)?.1
                    } else {
                        item.text()
                    };
                    let (n, a) = self.layout(item, depth)?;
                    size = align_up(size, a)?.checked_add(n)?;
                    align = align.max(a);
                }
                return Some((align_up(size, align)?, align));
            }
            // A nilable reference is a nullable pointer. A tagged value
            // union needs the compiler's layout and is left unresolved.
            _ => {
                let ty = match &ty.kind {
                    Kind::Nilable(inner) => inner.text(),
                    _ => ty.text(),
                };
                if !matches!(
                    self.reflect(&Value::Type(ty.to_owned()), "class?", &[]),
                    Some(Value::Bool(true))
                ) {
                    return None;
                }
                pointer()?
            }
        };
        let alignment = match (self.target.arch, self.target.os) {
            (Some("i386"), Some("linux" | "darwin")) if size == 8 => 4,
            (Some("avr"), _) => 1,
            (Some("arm"), _) if size == 16 => 8,
            (None, _) if size > 4 => return None,
            _ => size,
        };
        Some((size, alignment))
    }

    // Match Crystal's codegen/types.cr on types whose fields are available.
    // Unknown fields cannot prove pointer absence. Traverse cyclic layouts once.
    fn inner_pointers(&self, ty: &str) -> Option<bool> {
        let mut pending = vec![ty.to_owned()];
        let mut seen = BTreeSet::new();
        let mut unknown = false;
        while let Some(name) = pending.pop() {
            if !seen.insert(name.clone()) {
                continue;
            }
            let syntax = Syntax::parse(&name)?;
            let parts = unions::arms(&syntax);
            if parts.len() > 1 {
                pending.extend(parts.into_iter().map(|ty| ty.text().to_owned()));
                continue;
            }
            let (path, args) = application(&syntax);
            if matches!(syntax.kind, Kind::Metaclass(_)) || primitive(path) {
                continue;
            }
            match path {
                "Void" | "Pointer" | "Proc" => return Some(true),
                "StaticArray" => pending.push(args?.items.first()?.text().to_owned()),
                "Tuple" => pending.extend(args?.items.iter().map(|ty| ty.text().to_owned())),
                "NamedTuple" => {
                    for entry in &args?.items {
                        pending.push(field(entry)?.1.into());
                    }
                }
                _ => {
                    let kind = self
                        .definitions(path)
                        .find(|d| d.is_type())
                        .map(|d| d.kind)
                        .or_else(|| builtin(path).map(|p| p.0));
                    match kind {
                        Some(DeclarationKind::Enum) => continue,
                        Some(DeclarationKind::Class) => return Some(true),
                        Some(DeclarationKind::Struct) => {
                            let Value::Array(fields) =
                                self.members(path, false, "instance_vars", &[])?
                            else {
                                return None;
                            };
                            for field in fields {
                                if let Some(Value::Type(name)) = self.reflect(&field, "type", &[]) {
                                    pending.push(name);
                                } else {
                                    unknown = true;
                                }
                            }
                        }
                        _ => unknown = true,
                    }
                }
            }
        }
        (!unknown).then_some(false)
    }

    fn reflect_type(
        &self,
        ty: &str,
        name: &str,
        args: &[Value],
        resolve: impl FnOnce(&str) -> Option<Value>,
    ) -> Option<Value> {
        use Value::*;
        // @top_level is spelled "::". It names a scope without a type expression.
        let syntax = Syntax::parse(ty);
        let (instance, class) = match syntax.as_ref().map(|ty| &ty.kind) {
            Some(Kind::Metaclass(inner)) => (Some(inner.as_ref()), true),
            _ => (syntax.as_ref(), false),
        };
        let (path, slots) = instance.map_or((ty.trim_start_matches("::"), None), application);
        let instance = instance.map_or(ty, Syntax::text);
        let arms = || {
            syntax.as_ref().map_or_else(
                || vec![ty],
                |ty| unions::arms(ty).into_iter().map(Syntax::text).collect(),
            )
        };
        let decl = || self.definitions(path).find(|d| d.is_type());
        let kind = || {
            decl()
                .map(|d| d.kind)
                .or_else(|| builtin(path).map(|b| b.0))
        };
        Some(match (name, args) {
            ("class", []) if !class => Type(format!("{ty}.class")),
            ("class" | "resolve" | "resolve?", []) => Type(ty.into()),
            ("instance", []) => Type(instance.into()),
            ("name", [Bool(false)]) if matches!(path, "Tuple" | "NamedTuple" | "Proc") => {
                Id(ty.into())
            }
            ("name", [Bool(false)]) => Id(if class {
                format!("{path}.class")
            } else {
                path.into()
            }),
            ("name", [] | [Bool(true)]) => Id(ty.into()),
            ("size", []) if matches!(path, "Tuple" | "NamedTuple") => {
                Int(slots?.items.len() as i64)
            }
            ("keys", []) if path == "NamedTuple" => Array(
                slots?
                    .items
                    .iter()
                    .map(|part| Some(Id(field(part)?.0.into())))
                    .collect::<Option<_>>()?,
            ),
            ("[]", [arg]) if path == "Tuple" => {
                let Int(i) = *arg else { return Some(Nil) };
                let types = &slots?.items;
                let pos = if i < 0 { types.len() as i64 + i } else { i };
                types
                    .get(pos as usize)
                    .map_or(Nil, |v| Type(v.text().into()))
            }
            ("[]", [arg]) if path == "NamedTuple" => {
                let (Symbol(want) | Id(want)) = arg else {
                    return Some(Nil);
                };
                slots?
                    .items
                    .iter()
                    .find_map(|entry| {
                        let (k, v) = field(entry)?;
                        (k == want).then(|| Type(v.into()))
                    })
                    .unwrap_or(Nil)
            }
            ("type_vars", []) if class => Array(vec![]),
            ("type_vars", []) => {
                if let Some(slots) = slots {
                    if path == "NamedTuple" {
                        return Some(Array(vec![Type(instance.into())]));
                    }
                    let args = slots.texts();
                    if path == "Proc" {
                        let (output, inputs) = args.split_last()?;
                        return Some(Array(vec![
                            Type(format!("Tuple({})", inputs.join(", "))),
                            Type((*output).into()),
                        ]));
                    }
                    Array(
                        args.into_iter()
                            .map(|s| s.parse().map(Int).unwrap_or_else(|_| Type(s.into())))
                            .collect(),
                    )
                } else {
                    let params = self
                        .definitions(path)
                        .find_map(Declaration::type_parameters)
                        .unwrap_or_else(|| match path {
                            "Array" | "Pointer" | "Slice" | "Tuple" | "NamedTuple" => vec!["T"],
                            "StaticArray" => vec!["T", "N"],
                            "Hash" => vec!["K", "V"],
                            "Proc" => vec!["T", "R"],
                            _ => vec![],
                        });
                    Array(
                        params
                            .into_iter()
                            .map(|s| Id(s.trim_start_matches('*').into()))
                            .collect(),
                    )
                }
            }
            ("union?", []) => Bool(arms().len() > 1),
            ("nilable?", []) => Bool(arms().contains(&"Nil")),
            ("union_types", []) => Array(arms().into_iter().map(|a| Type(a.into())).collect()),
            ("struct?", []) => Bool(
                !class
                    && path != "Class"
                    && !primitive(path)
                    && matches!(kind()?, DeclarationKind::Struct | DeclarationKind::Enum),
            ),
            ("class?", []) => Bool(!class && kind()? == DeclarationKind::Class),
            ("module?", []) => Bool(
                !class && kind()? == DeclarationKind::Module && !decl().is_some_and(|d| d.is_lib()),
            ),
            ("abstract?", []) => Bool(
                matches!(
                    path,
                    "Object" | "Value" | "Struct" | "Enum" | "Number" | "Int" | "Float" | "Class"
                ) || decl().is_some_and(Declaration::is_abstract),
            ),
            ("private?", []) => Bool(decl().is_some_and(|d| d.private)),
            ("public?", []) => Bool(!decl().is_some_and(|d| d.private)),
            ("visibility", []) => Symbol(
                if decl().is_some_and(|d| d.private) {
                    "private"
                } else {
                    "public"
                }
                .into(),
            ),
            ("includers", []) => self.includers(ty),
            ("overrides?", [Type(other), method]) => {
                let inherited = self.hierarchy(base(other))?;
                let mut overrides = false;
                for owner in self.hierarchy(path)? {
                    if !inherited.contains(&owner) {
                        let Array(methods) = self.members(base(&owner), class, "methods", &[])?
                        else {
                            return None;
                        };
                        if methods.iter().any(|m| {
                            self.reflect(m, "name", &[]).as_ref().and_then(key) == key(method)
                        }) {
                            overrides = true;
                            break;
                        }
                    }
                }
                Bool(overrides)
            }
            ("has_inner_pointers?", []) => Bool(self.inner_pointers(ty)?),
            ("constants", []) => {
                if let Some(owners) = self.owners {
                    owners.observe(path);
                }
                return self.constants(path);
            }
            ("has_constant?" | "constant", [key_arg]) => {
                let full = qualify(path, key(key_arg)?);
                let exists = self.target.predefined(&full)
                    || self.definitions(&full).next().is_some()
                    || builtin(&full).is_some();
                if !exists && let Some(owners) = self.owners {
                    owners.observe(path);
                    owners.observe(&full);
                }
                if name == "has_constant?" {
                    Bool(exists)
                } else if exists {
                    resolve(&format!("::{full}"))?
                } else {
                    Nil
                }
            }
            ("methods" | "all_methods" | "instance_vars" | "class_vars", [])
            | ("has_method?", [_]) => {
                return self.members(path, class, name, args);
            }
            ("ancestors", []) => Array(
                self.hierarchy(path)?
                    .into_iter()
                    .skip(1)
                    .map(Type)
                    .collect(),
            ),
            ("superclass", []) => self.superclass(path).map_or(Nil, Type),
            ("subclasses" | "all_subclasses", []) => {
                return self.subclasses(ty, name == "all_subclasses");
            }
            ("<" | "<=" | ">" | ">=", [Type(other)]) => {
                let (child, parent) = if name.starts_with('<') {
                    (ty, other.as_str())
                } else {
                    (other.as_str(), ty)
                };
                let allowed = unions::members(parent);
                // Every possible runtime type must satisfy the restriction.
                for member in unions::members(child) {
                    if !self.hierarchy(member)?.iter().any(|ty| {
                        // Array(String) is also below the bare Array.
                        allowed.contains(&ty.as_str())
                            || ty.ends_with(')') && allowed.contains(&base(ty))
                    }) {
                        return Some(Bool(false));
                    }
                }
                Bool(name.ends_with('=') || child != parent)
            }
            ("annotations" | "annotation", _) => {
                return self.annotations(
                    self.definitions(path)
                        .filter_map(|d| d.annotations().map(|a| (d.owner(), a))),
                    name,
                    args,
                );
            }
            _ => return None,
        })
    }

    pub(super) fn reflect(&self, recv: &Value, name: &str, args: &[Value]) -> Option<Value> {
        self.reflect_with(recv, name, args, |path| self.resolve(path))
    }

    pub(super) fn reflect_with(
        &self,
        recv: &Value,
        name: &str,
        args: &[Value],
        resolve: impl FnOnce(&str) -> Option<Value>,
    ) -> Option<Value> {
        use Value::*;
        if matches!(name, "doc" | "doc_comment") && args.is_empty() {
            let text = match recv {
                Documented(_, comment) => Some(comment.as_str()),
                Method(f, i) | Field(f, i) => self.declaration(*f, *i)?.documentation.as_deref(),
                Type(ty) => self
                    .definitions(base(ty))
                    .find(|d| d.is_type())
                    .and_then(|d| d.documentation.as_deref()),
                _ => None,
            }
            .unwrap_or_default();
            return Some(if name == "doc" {
                Str(text.into())
            } else {
                Id(text.replace('\n', "\n# "))
            });
        }
        let (f, i) = match recv {
            Type(ty) => return self.reflect_type(ty, name, args, resolve),
            Ast(kind, text) if kind == "Annotation" => return annotation(text, name, args),
            Method(f, i) | Arg(f, i, _) | Field(f, i) => (*f, *i),
            _ => return None,
        };
        let d = self.declaration(f, i)?;
        if args.is_empty()
            && matches!(
                name,
                "body"
                    | "filename"
                    | "line_number"
                    | "column_number"
                    | "end_line_number"
                    | "end_column_number"
            )
        {
            let uri = self.files.get(f)?.0;
            if name == "filename" {
                return super::eval::location(uri, "__FILE__");
            }
            if d.generated {
                return None;
            }
            return self.inputs?.inspect(uri, |doc| {
                let at = doc.byte_offset(d.selection.start)?;
                let id = doc
                    .tree
                    .root_node()
                    .named_descendant_for_byte_range(at, at)?;
                let mut node = match recv {
                    Field(..) => id,
                    _ => crate::syntax::ancestors(id)
                        .find(|n| matches!(n.kind(), "method_def" | "abstract_method_def"))?,
                };
                if let Arg(_, _, p) = *recv {
                    node = node
                        .child_by_field_name("params")?
                        .named_children(&mut node.walk())
                        .filter(|n| !n.is_extra())
                        .nth(p)?;
                }
                let start = super::value::position(doc, node.start_byte(), node.start_position());
                let end = super::value::position(doc, node.end_byte(), node.end_position());
                Some(match name {
                    "body" if matches!(recv, Method(..)) => {
                        let Some(body) = node.child_by_field_name("body") else {
                            return Some(Nop);
                        };
                        Value::syntax(doc, body)?
                    }
                    "line_number" => Int(start.0 as i64 + 1),
                    "column_number" => Int(start.1 as i64 + 1),
                    "end_line_number" => Int(end.0 as i64 + 1),
                    "end_column_number" => Int(end.1 as i64),
                    _ => return None,
                })
            });
        }
        if matches!(name, "annotation" | "annotations") && !matches!(recv, Arg(..)) {
            return self.annotations(
                d.annotations().map(|a| (d.owner(), a)).into_iter(),
                name,
                args,
            );
        }
        if let Arg(_, _, p) = *recv {
            let param = d.parameters.get(p)?;
            if matches!(name, "annotation" | "annotations") {
                return self.annotations(
                    std::iter::once((d.owner(), param.label.as_str())),
                    name,
                    args,
                );
            }
        }
        if !args.is_empty() {
            return None;
        }
        if let Arg(_, _, p) = *recv {
            let param = d.parameters.get(p)?;
            return Some(match name {
                "name" => Id(param.name.clone()),
                "restriction" => type_expr(param.ty.as_deref()),
                "internal_name" | "default_value" => {
                    let doc = syntax(&format!("def call({})\nend", param.label));
                    let arg = doc
                        .tree
                        .root_node()
                        .named_child(0)?
                        .child_by_field_name("params")?
                        .named_child(0)?;
                    if name == "internal_name" {
                        Id(doc
                            .source(arg.child_by_field_name("name")?)
                            .trim_start_matches('@')
                            .into())
                    } else {
                        let value = arg
                            .children_by_field_name("default", &mut arg.walk())
                            .find(|n| n.is_named());
                        if let Some(node) = value {
                            Value::syntax(&doc, node)?
                        } else {
                            Nop
                        }
                    }
                }
                _ => return None,
            });
        }
        if matches!(recv, Field(..)) {
            return Some(match name {
                "name" | "id" => Id(d.name.trim_start_matches('@').into()),
                "type" => {
                    let Summary::Named(ty) = d.ty.as_ref()? else {
                        return None;
                    };
                    Type(self.lookup(d.owner(), ty).unwrap_or_else(|| ty.to_string()))
                }
                "has_default_value?" => Bool(d.initializer().is_some()),
                "default_value" => {
                    if let Some(text) = d.initializer() {
                        literal(text)?
                    } else {
                        Nil
                    }
                }
                _ => return None,
            });
        }
        let position = |kind| d.parameters.iter().position(|p| p.kind == kind);
        Some(match name {
            "name" => Id(d.name.clone()),
            "visibility" => visibility(d),
            "abstract?" => Bool(d.is_abstract()),
            "receiver" => {
                if d.class_method {
                    Ast("Var".into(), "self".into())
                } else {
                    Nop
                }
            }
            "accepts_block?" => Bool(d.accepts_block()),
            "args" => Array(
                d.parameters
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| {
                        !matches!(p.kind, ParameterKind::Block | ParameterKind::Keywords)
                    })
                    .map(|(p, _)| Arg(f, i, p))
                    .collect(),
            ),
            "splat_index" => position(ParameterKind::Splat).map_or(Nil, |p| Int(p as i64)),
            "double_splat" => position(ParameterKind::Keywords).map_or(Nop, |p| Arg(f, i, p)),
            "block_arg" => position(ParameterKind::Block).map_or(Nop, |p| Arg(f, i, p)),
            "free_vars" => Array(
                d.forall_variables()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|var| Id(var.into()))
                    .collect(),
            ),
            "return_type" => {
                let doc = syntax(&format!("{}\nend", d.signature));
                let mut node = doc.tree.root_node().named_child(0)?;
                if node.kind() == "visibility_modifier" {
                    node = node.named_child(1)?;
                }
                type_expr(declared_spelling(&doc, node))
            }
            _ => return None,
        })
    }

    fn annotations<'a>(
        &self,
        definitions: impl Iterator<Item = (&'a str, &'a str)>,
        name: &str,
        args: &[Value],
    ) -> Option<Value> {
        let wanted = match args {
            [] if name == "annotations" => None,
            [a] => Some(key(a)?),
            _ => return None,
        };
        let mut values = Vec::new();
        for (owner, source) in definitions {
            let doc = syntax(source);
            let root = doc.tree.root_node();
            for node in root
                .named_children(&mut root.walk())
                .filter(|n| n.kind() == "annotation")
            {
                let path = doc.source(node.named_child(0)?);
                if let Some(wanted) = wanted
                    && path != wanted
                    && self.lookup(owner, path).as_deref() != Some(wanted.trim_start_matches("::"))
                {
                    continue;
                }
                values.push(Value::Ast("Annotation".into(), doc.source(node).into()));
            }
        }
        Some(if name == "annotation" {
            values.pop().unwrap_or(Value::Nil)
        } else {
            Value::Array(values)
        })
    }
}

fn annotation(text: &str, name: &str, args: &[Value]) -> Option<Value> {
    use Value::*;
    let doc = syntax(text);
    let node = doc.tree.root_node().named_child(0)?;
    if name == "name" {
        return Some(Ast("Path".into(), doc.source(node.named_child(0)?).into()));
    }
    let mut positional = Vec::new();
    let mut named = Vec::new();
    if let Some(list) = node.child_by_field_name("arguments") {
        for arg in list
            .named_children(&mut list.walk())
            .filter(|a| !a.is_extra())
        {
            if arg.kind() == "named_expr" {
                let name = doc.source(arg.child_by_field_name("name")?);
                named.push((
                    Id(name.trim_matches('"').into()),
                    Value::syntax(&doc, arg.named_child(1)?)?,
                ));
            } else {
                positional.push(Value::syntax(&doc, arg)?);
            }
        }
    }
    Some(match (name, args) {
        ("args", []) => Tuple(positional),
        ("named_args", []) => Pairs(named.into(), true),
        ("[]", [Int(i)]) => {
            let i = if *i < 0 {
                *i + positional.len() as i64
            } else {
                *i
            };
            positional.get(i as usize).cloned().unwrap_or(Nil)
        }
        ("[]", [arg]) => {
            let k = key(arg)?;
            named
                .into_iter()
                .find(|(n, _)| key(n) == Some(k))
                .map_or(Nil, |(_, v)| v)
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::Index;
    use Value::*;

    fn index(text: &str) -> Index {
        Index::collect(&syntax(text))
    }

    fn context<'a>(files: &'a [(&'a str, &'a Index)]) -> Context<'a> {
        Context {
            files,
            inputs: None,
            owners: None,
            owner: "App::Child",
            uri: "app.cr",
            before: usize::MAX,
            target: &crate::target::DEFAULT_TARGET,
        }
    }

    fn names(ctx: &Context, ty: &Value, name: &str) -> Vec<String> {
        let Some(Array(items)) = ctx.reflect(ty, name, &[]) else {
            panic!("no {name}")
        };
        items
            .iter()
            .map(|item| {
                key(&ctx.reflect(item, "name", &[]).unwrap())
                    .unwrap()
                    .into()
            })
            .collect()
    }

    #[test]
    fn a_qualified_type_argument_does_not_make_the_outer_path_absolute() {
        let idx =
            index("module App; class Base; class Box(T); end; end; class Child < Base; end; end");
        let files = [("app.cr", &idx)];
        let ctx = context(&files);
        assert_eq!(
            ctx.resolve("Box(::String)"),
            Some(Type("App::Base::Box(::String)".into()))
        );
        assert_eq!(ctx.resolve("::Box(::String)"), None);
    }

    #[test]
    fn macro_receivers_distinguish_the_root_namespace_from_class_arguments() {
        let idx = index("OUTER = 123");
        let files = [("app.cr", &idx)];
        let ctx = context(&files);
        let root = Type("::".into());
        assert_eq!(
            ctx.reflect(&root, "constants", &[]),
            Some(Array(vec![Id("OUTER".into())]))
        );
        let ty = ctx.resolve("Array(Int32.class)").unwrap();
        assert_eq!(
            ctx.reflect(&ty, "type_vars", &[]),
            Some(Array(vec![Type("Int32.class".into())]))
        );
        let class = ctx.reflect(&ty, "class", &[]).unwrap();
        assert_eq!(ctx.reflect(&class, "instance", &[]), Some(ty));
        assert_eq!(ctx.reflect(&class, "type_vars", &[]), Some(Array(vec![])));
    }

    #[test]
    fn declaration_reflection_names_variadic_parameters_without_their_star() {
        let idx = index("class Pack; end\nclass Pack(Head, # first\n *Tail) < Base(Head); end");
        let files = [("app.cr", &idx)];
        let ctx = context(&files);
        let pack = ctx.resolve("Pack").unwrap();
        assert_eq!(
            ctx.reflect(&pack, "type_vars", &[]),
            Some(Array(vec![Id("Head".into()), Id("Tail".into())]))
        );
    }

    #[test]
    fn nominal_forms_and_reflections_use_the_outer_type() {
        let ctx = context(&[]);
        for (raw, kind, nominal) in [
            (
                "Array(Int32 -> String)",
                "Generic",
                "Array(Int32 -> String)",
            ),
            (
                "(Int32, String) -> Bool?",
                "ProcNotation",
                "Proc(Int32, String, Bool?)",
            ),
            ("Int32 ->", "ProcNotation", "Proc(Int32, Nil)"),
            ("{Int32, String}", "Generic", "Tuple(Int32, String)"),
            ("Int32*", "Generic", "Pointer(Int32)"),
            ("UInt8[4]", "Generic", "StaticArray(UInt8, 4)"),
            ("String | Int32.class", "Union", "Int32.class | String"),
        ] {
            assert_eq!(type_expr(Some(raw)).class_name(), kind, "{raw}");
            assert_eq!(ctx.resolve(raw), Some(Type(nominal.into())), "{raw}");
        }
        assert_eq!(ctx.resolve("Tuple(Int32, Array(String)"), None);
        assert_eq!(ctx.layout("UInt8[4]", 8), Some((4, 1)));
        assert_eq!(ctx.layout("{a: UInt8, b: Int32}", 8), Some((8, 4)));
    }

    #[test]
    fn named_tuple_reflection_keeps_quoted_labels_and_nested_values_together() {
        let ctx = context(&[]);
        let record = ctx
            .resolve(r#"{"a: b": Hash(String, Int32), count: Int32}"#)
            .unwrap();
        assert_eq!(
            ctx.reflect(&record, "keys", &[]),
            Some(Array(vec![Id("a: b".into()), Id("count".into())]))
        );
        assert_eq!(
            ctx.reflect(&record, "[]", &[Symbol("a: b".into())]),
            Some(Type("Hash(String, Int32)".into()))
        );
        assert_eq!(
            ctx.reflect(&record, "has_inner_pointers?", &[]),
            Some(Bool(true))
        );
    }

    #[test]
    fn owner_lookup_preserves_order_and_visibility_after_generated_members() {
        let doc = syntax("module App\n  generate\nend");
        let mut app = Index::collect(&doc);
        let other = index("class Other; end");
        let nested = index("class App::Child::Nested; end");
        let child = index("class App::Child\n  def later; end\nend");
        let mut owners = Owners::default();
        owners.register(0, &app, 0);
        let mut files = vec![("other.cr", &other); 1024];
        files.push(("nested.cr", &nested));
        files.push(("child.cr", &child));
        for (i, &(_, index)) in files.iter().enumerate() {
            owners.register(i + 1, index, 0);
        }

        let from = app.declarations.len();
        let fragment = Index::fragment(
            &mut crate::parser(),
            "def first; end\n@value : Int32\n@@count : Int32\nSCORE = 42".into(),
            "App::Child",
        )
        .unwrap();
        assert!(app.merge_fragment(
            fragment,
            13..13,
            &Default::default(),
            crate::index::expansions::SourceMap::Invocation(doc.byte_span(13, 21))
        ));
        owners.register(0, &app, from);
        files.insert(0, ("app.cr", &app));
        let child = Type("App::Child".into());
        for before in [13, 14] {
            let full = Context {
                before,
                ..context(&files)
            };
            let fast = Context {
                owners: Some(&owners),
                ..full
            };
            let providers = fast
                .files_for("App::Child")
                .map(|(i, _, _)| i)
                .collect::<Vec<_>>();
            assert_eq!(providers, [0, 1025, 1026]);
            assert_eq!(fast.files_for("Missing").count(), 0);
            for name in ["methods", "instance_vars", "class_vars", "constants"] {
                assert_eq!(
                    fast.reflect(&child, name, &[]),
                    full.reflect(&child, name, &[]),
                    "{name}"
                );
            }
            assert_eq!(
                fast.resolve("Nested"),
                Some(Type("App::Child::Nested".into()))
            );
            assert_eq!(fast.resolve("SCORE"), (before > 13).then_some(Int(42)));
            assert_eq!(
                names(&fast, &child, "methods"),
                if before > 13 {
                    vec!["first", "later"]
                } else {
                    vec!["later"]
                }
            );
        }
    }

    #[test]
    fn included_and_inherited_constants_precede_enclosing_namespaces() {
        let idx = index(
            r#"
NAMES = 1
module App
  NAMES = 2
  module Fields
    private NAMES = %w[title text]
  end
  class Parent
    include Fields
    COUNT = 3
  end
  class Child < Parent
  end
end
"#,
        );
        let files = [("app.cr", &idx)];
        let ctx = context(&files);
        assert_eq!(ctx.resolve("NAMES"), literal("%w[title text]"));
        assert_eq!(ctx.resolve("COUNT"), Some(Int(3)));
        assert_eq!(ctx.resolve("::NAMES"), Some(Int(1)));
    }

    #[test]
    fn constants_follow_lexical_scope_and_source_order() {
        let source = r#"TOP = 1
module App
  TOP = 2
  class Child
    FIRST = ["one", "two"]
    class Box(T)
    end
    alias Alias = Box
    snapshot
    LATER = 4
  end
end"#;
        let idx = index(source);
        let files = [("app.cr", &idx)];
        let mut ctx = context(&files);
        ctx.before = source.find("snapshot").unwrap();
        let ty = ctx.resolve("Child").unwrap();
        assert_eq!(ctx.resolve("TOP"), Some(Int(2)));
        assert_eq!(ctx.resolve("::TOP"), Some(Int(1)));
        assert_eq!(
            ctx.reflect(&ty, "constants", &[]),
            Some(Array(vec![
                Id("FIRST".into()),
                Id("Box".into()),
                Id("Alias".into())
            ]))
        );
        assert_eq!(
            ctx.reflect(&ty, "constant", &[Symbol("FIRST".into())]),
            Some(Array(vec![Str("one".into()), Str("two".into())]))
        );
        assert_eq!(
            ctx.reflect(&ty, "has_constant?", &[Id("LATER".into())]),
            Some(Bool(false))
        );
        assert_eq!(
            ctx.reflect(&ty, "constant", &[Str("TOP".into())]),
            Some(Nil)
        );
        assert_eq!(ctx.resolve("LATER"), None);
        assert_eq!(ctx.resolve("Alias"), ctx.resolve("Box"));
        let generic = ctx.resolve("Box").unwrap();
        assert_eq!(
            ctx.reflect(&generic, "type_vars", &[]),
            Some(Array(vec![Id("T".into())]))
        );
        let applied = ctx.resolve("Box(Int32)").unwrap();
        assert_eq!(
            ctx.reflect(&applied, "name", &[Bool(false)]),
            Some(Id("App::Child::Box".into()))
        );
        assert_eq!(
            ctx.reflect(&applied, "type_vars", &[]),
            Some(Array(vec![Type("Int32".into())]))
        );
    }

    #[test]
    fn method_flags_follow_syntax_even_with_misleading_string_defaults() {
        let idx = index(
            "module App\nabstract class Child\n  protected\tdef write(label = \"abstract def \"); end\n  abstract\tdef read\nend\nend",
        );
        let files = [("app.cr", &idx)];
        let ctx = context(&files);
        let ty = ctx.resolve("Child").unwrap();
        let Some(Array(methods)) = ctx.reflect(&ty, "methods", &[]) else {
            panic!()
        };
        assert_eq!(
            ctx.reflect(&methods[0], "visibility", &[]),
            Some(Symbol("protected".into()))
        );
        assert_eq!(
            ctx.reflect(&methods[0], "abstract?", &[]),
            Some(Bool(false))
        );
        assert_eq!(ctx.reflect(&methods[1], "abstract?", &[]), Some(Bool(true)));
    }

    #[test]
    fn methods_respect_reopenings_includes_metaclasses_and_parameters() {
        let inherited = index(
            "module App\nmodule Feature\n def extra; end\nend\nclass Parent\n def base; end\nend\nend",
        );
        let idx = index(
            "module App\nclass Child < Parent\n include Feature\n private def method(outside inside : Int32 = 3, *tail, **options, &block) : String\n end\n def self.create; end\nend\nclass Child\n def other; end\nend\nend",
        );
        let files = [("app.cr", &idx), ("features.cr", &inherited)];
        let ctx = context(&files);
        let ty = ctx.resolve("Child").unwrap();
        let class = ctx.reflect(&ty, "class", &[]).unwrap();
        assert_eq!(ctx.reflect(&class, "instance", &[]).as_ref(), Some(&ty));
        assert_eq!(names(&ctx, &class, "methods"), ["create"]);
        assert_eq!(names(&ctx, &ty, "methods"), ["method", "other"]);
        assert_eq!(
            names(&ctx, &ty, "all_methods"),
            ["method", "other", "extra", "base"]
        );
        assert_eq!(
            names(&ctx, &ty, "ancestors"),
            ["App::Feature", "App::Parent", "Reference", "Object"]
        );
        assert_eq!(
            ctx.reflect(&ty, "has_method?", &[Symbol("base".into())]),
            Some(Bool(true))
        );
        assert_eq!(ctx.reflect(&ty, "superclass", &[]), ctx.resolve("Parent"));
        let Some(Array(methods)) = ctx.reflect(&ty, "methods", &[]) else {
            panic!()
        };
        let m = &methods[0];
        assert_eq!(
            ctx.reflect(m, "visibility", &[]),
            Some(Symbol("private".into()))
        );
        assert_eq!(
            ctx.reflect(m, "return_type", &[]),
            Some(Ast("Path".into(), "String".into()))
        );
        assert_eq!(ctx.reflect(m, "accepts_block?", &[]), Some(Bool(true)));
        assert_eq!(ctx.reflect(m, "splat_index", &[]), Some(Int(1)));
        assert_eq!(names(&ctx, m, "args"), ["outside", "tail"]);
        let Some(Array(args)) = ctx.reflect(m, "args", &[]) else {
            panic!()
        };
        assert_eq!(
            ctx.reflect(&args[0], "internal_name", &[]),
            Some(Id("inside".into()))
        );
        assert_eq!(
            ctx.reflect(&args[0], "restriction", &[]),
            Some(Ast("Path".into(), "Int32".into()))
        );
        assert_eq!(ctx.reflect(&args[0], "default_value", &[]), Some(Int(3)));
        assert_eq!(
            ctx.render(&args[0]).as_deref(),
            Some("outside inside : Int32 = 3")
        );
        for (field, expected) in [("double_splat", "options"), ("block_arg", "block")] {
            let arg = ctx.reflect(m, field, &[]).unwrap();
            assert_eq!(ctx.reflect(&arg, "name", &[]), Some(Id(expected.into())));
        }
    }

    #[test]
    fn field_types_and_annotation_arguments_preserve_syntax() {
        let idx = index(
            r#"annotation Mark
end
module App
  @[Mark("old")]
  @[Mark("new", enabled: true)]
  class Child
    @[Mark("count")]
    @count : Int32 = 42
    @@label : String = "ok"
    def initialize(@name : String)
    end
  end
end"#,
        );
        let files = [("app.cr", &idx)];
        let ctx = context(&files);
        let ty = ctx.resolve("Child").unwrap();
        assert_eq!(names(&ctx, &ty, "instance_vars"), ["count", "name"]);
        assert_eq!(names(&ctx, &ty, "class_vars"), ["label"]);
        let Some(Array(fields)) = ctx.reflect(&ty, "instance_vars", &[]) else {
            panic!()
        };
        assert_eq!(
            ctx.reflect(&fields[0], "type", &[]),
            Some(Type("Int32".into()))
        );
        assert_eq!(ctx.reflect(&fields[0], "default_value", &[]), Some(Int(42)));
        let marker = [Type("Mark".into())];
        let annotation = ctx.reflect(&ty, "annotation", &marker).unwrap();
        assert_eq!(
            ctx.reflect(&annotation, "[]", &[Int(0)]),
            Some(Str("new".into()))
        );
        assert_eq!(
            ctx.reflect(&annotation, "[]", &[Symbol("enabled".into())]),
            Some(Bool(true))
        );
        let field = ctx.reflect(&fields[0], "annotation", &marker).unwrap();
        assert_eq!(
            ctx.reflect(&field, "[]", &[Int(0)]),
            Some(Str("count".into()))
        );
        assert_eq!(ctx.reflect(&fields[1], "annotation", &marker), Some(Nil));
    }

    #[test]
    fn actual_expansion_combines_annotations_constants_and_method_metadata() {
        let idx = index(
            r#"annotation Mark
end
module App
  class Child
    PREFIX = "read"
    @[Mark(suffix: "value")]
    def fetch(number : Int32) : String; end
    def skipped; end
  end
end"#,
        );
        let files = [("app.cr", &idx)];
        let ctx = context(&files);
        let doc = syntax("build");
        let call = doc.tree.root_node().named_child(0).unwrap();
        let macro_def = r#"macro build
          {% for m in @type.methods %}
            {% if tag = m.annotation(Mark) %}
              def {{ @type.constant("PREFIX").id }}_{{ tag[:suffix].id }}({{m.args.first}}) : {{m.return_type}}
                {{m.name}}({{m.args.first.name}})
              end
            {% end %}
          {% end %}
        end"#;
        let code = ctx
            .expand(
                &doc,
                call,
                crate::Invocation::Call {
                    template: macro_def,
                    line: 0,
                },
            )
            .unwrap()
            .source;
        assert_eq!(
            code.split_whitespace().collect::<Vec<_>>().join(" "),
            "def read_value(number : Int32) : String fetch(number) end"
        );
    }

    #[test]
    fn macro_union_members_follow_nested_aliases_in_their_own_scope() {
        let idx = index(
            r#"module App
  class Entry; end
  alias Pair = Entry | Int32
  alias Input = Pair | String
  alias Recursive = Input | Recursive
  alias Broken = Pair | Unavailable
  class Child
    class Entry; end
  end
end"#,
        );
        let files = [("app.cr", &idx)];
        let ctx = context(&files);
        for path in ["App::Input", "Input", "App::Pair | String"] {
            let ty = ctx.resolve(path).unwrap();
            assert_eq!(
                names(&ctx, &ty, "union_types"),
                ["App::Entry", "Int32", "String"]
            );
        }
        assert_eq!(ctx.resolve("Recursive"), None);
        assert_eq!(ctx.resolve("Broken"), None);
    }

    #[test]
    fn compiler_types_are_available_without_a_prelude_and_respect_lexical_names() {
        let idx = index("module App\nclass String\nend\nend");
        let files = [("app.cr", &idx)];
        let ctx = context(&files);
        assert_eq!(ctx.resolve("String"), Some(Type("App::String".into())));
        assert_eq!(ctx.resolve("::String"), Some(Type("String".into())));
        let ty = ctx.resolve("Int32").unwrap();
        assert_eq!(ctx.reflect(&ty, "struct?", &[]), Some(Bool(false)));
        assert_eq!(
            ctx.reflect(&ty, "<", &[Type("Number".into())]),
            Some(Bool(true))
        );
        let nilable = ctx.resolve("String?").unwrap();
        assert_eq!(ctx.reflect(&nilable, "nilable?", &[]), Some(Bool(true)));
        assert_eq!(
            ctx.reflect(&nilable, "union_types", &[]),
            Some(Array(vec![Type("App::String".into()), Type("Nil".into())]))
        );
        assert_eq!(ctx.resolve("NoSuchClass | Nil"), None);
        assert_eq!(ctx.resolve("App::Int32"), None);
    }

    #[test]
    fn generic_instances_are_below_their_bare_generic() {
        let idx = index("class Bag(T); end\nclass Sub(T) < Bag(T); end\nclass Other(T); end");
        let files = [("app.cr", &idx)];
        let ctx = context(&files);
        for (child, parent, below) in [
            ("Bag(String)", "Bag", true),
            ("Sub(Int32)", "Bag", true),
            ("Bag", "Bag(String)", false),
            ("Bag(String)", "Bag(Int32)", false),
            ("Bag(String)", "Other", false),
            ("Bag(String).class", "Bag", false),
        ] {
            assert_eq!(
                ctx.reflect(&Type(child.into()), "<", &[Type(parent.into())]),
                Some(Bool(below)),
                "{child} < {parent}"
            );
        }
    }

    #[test]
    fn subclasses_preserve_order_scope_reopenings_and_visibility() {
        let lib =
            index("class Base; end\nmodule App\n class Base; end\n class First < Base; end\nend");
        let source = r#"module App
  class First
  end
  abstract class Second < Base
  end
  class Foreign < ::Base
  end
  class Grandchild < First
  end
  class Leaf < Grandchild
  end
  snapshot
  class Later < Base
  end
end"#;
        let app = index(source);
        let files = [("lib.cr", &lib), ("app.cr", &app)];
        let mut ctx = context(&files);
        ctx.before = source.find("snapshot").unwrap();
        let base = ctx.resolve("Base").unwrap();
        assert_eq!(
            names(&ctx, &base, "subclasses"),
            ["App::First", "App::Second"]
        );
        assert_eq!(
            names(&ctx, &base, "all_subclasses"),
            ["App::First", "App::Grandchild", "App::Leaf", "App::Second"]
        );
        assert_eq!(
            names(&ctx, &ctx.resolve("::Base").unwrap(), "subclasses"),
            ["App::Foreign"]
        );
        assert!(names(&ctx, &ctx.resolve("Leaf").unwrap(), "subclasses").is_empty());
        ctx.before = usize::MAX;
        assert_eq!(
            names(&ctx, &base, "subclasses"),
            ["App::First", "App::Second", "App::Later"]
        );
    }

    #[test]
    fn generic_and_implicit_subclass_edges_stay_separate() {
        let idx = index(
            "class Event(T); end\nclass Text < Event(String); end\nclass Count < Event(Int32); end\nenum Color\n Red\nend",
        );
        let files = [("app.cr", &idx)];
        let ctx = context(&files);
        assert_eq!(
            names(&ctx, &ctx.resolve("Event").unwrap(), "subclasses"),
            ["Text", "Count"]
        );
        assert_eq!(
            names(&ctx, &ctx.resolve("Event(String)").unwrap(), "subclasses"),
            ["Text"]
        );
        assert_eq!(
            names(&ctx, &ctx.resolve("Enum").unwrap(), "subclasses"),
            ["Color"]
        );
    }

    #[test]
    fn subclass_traversal_stops_on_cycles_but_preserves_large_families() {
        let cycle = index("class A < B; end\nclass B < A; end");
        let files = [("app.cr", &cycle)];
        let ctx = context(&files);
        assert_eq!(
            names(&ctx, &ctx.resolve("A").unwrap(), "all_subclasses"),
            ["B"]
        );
        let mut src = String::from("class Base; end\n");
        for n in 0..1025 {
            src.push_str(&format!("class C{n} < Base; end\n"));
        }
        let many = index(&src);
        let files = [("app.cr", &many)];
        assert_eq!(
            names(&context(&files), &Type("Base".into()), "all_subclasses").len(),
            1025
        );
    }

    #[test]
    fn incomplete_and_cyclic_sources_stop() {
        let idx = index("alias A = B\nalias B = A\nmodule M\n include M\nend\nLARGE = ");
        let files = [("app.cr", &idx)];
        let ctx = context(&files);
        assert_eq!(ctx.resolve("A"), None);
        assert_eq!(ctx.resolve("LARGE"), None);
        assert_eq!(ctx.resolve("Unknown"), None);
        assert_eq!(
            ctx.reflect(&Type("M".into()), "ancestors", &[]),
            Some(Array(vec![]))
        );
        assert_eq!(ctx.reflect(&Method(99, 0), "name", &[]), None);
    }
}
