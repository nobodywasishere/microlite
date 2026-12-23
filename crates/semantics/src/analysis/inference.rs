//! Each immutable analysis snapshot gives every expression one type slot.
//! A change of tree, imports, macro expansion or target starts a fresh query.
//! Indexed method summaries survive independently with their source files.
use super::{
    Ctx, Declaration, Document, Node, Outcome, Reason, Receiver, conditions, declared_spelling,
    hints::parameter,
    unions::{self, UNKNOWN},
};
use crate::types::{Interner, display};
use microlite_index::DeclarationKind;
use microlite_types::Limits;
use std::collections::HashSet;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

// Only the active physical Crystal tree can reuse expression types. Node
// identities are stable until the next edit. No summary stack, declaration
// pointer or solver state lives in the snapshot.
pub struct CachedTypes {
    root: usize,
    slots: HashMap<usize, Slot>,
    paths: Interner,
    deps: Deps,
}

/// Retain the scope of each read. A literal operator such as * is an
/// ordinary member name, distinct from a scan of all declarations.
#[derive(Clone, Default)]
pub struct Deps {
    all_members: bool,
    owners: HashSet<Box<str>>,
    names: HashSet<Box<str>>,
    members: HashMap<Box<str>, HashSet<Box<str>>>,
    // Methods whose calls in this file supplied parameter types, and the
    // parameters that took a type from one.
    calls: HashSet<Box<str>>,
    sampled: HashSet<usize>,
    // A live local return may be more informative than its indexed
    // summary. Callers of that body can outlive the edited syntax node.
    local_bodies: HashSet<usize>,
}

impl Deps {
    pub(super) fn sample_calls(&mut self, name: &str) {
        if !self.calls.contains(name) {
            self.calls.insert(name.into());
        }
    }

    pub(super) fn sampled_parameter(&mut self, param: usize) {
        self.sampled.insert(param);
    }

    fn restore(&mut self, mut saved: Self) {
        // Usually the new query hasn't read anything yet. Keep the saved
        // maps intact while merging any reads made during setup.
        saved.all_members |= self.all_members;
        saved.owners.extend(self.owners.drain());
        saved.names.extend(self.names.drain());
        saved.calls.extend(self.calls.drain());
        saved.sampled.extend(self.sampled.drain());
        saved.local_bodies.extend(self.local_bodies.drain());
        for (owner, members) in self.members.drain() {
            saved.members.entry(owner).or_default().extend(members);
        }
        *self = saved;
    }
}

impl<'a> Ctx<'a> {
    pub(crate) fn depend_on_owner(&self, path: &str) {
        let mut deps = self.queries.deps.borrow_mut();
        if deps.all_members || deps.owners.contains(path) {
            return;
        }
        if let Some(name) = self.queries.lookup_names.borrow().last() {
            if let Some(names) = deps.members.get_mut(path) {
                if !names.contains(name) {
                    names.insert(name.clone());
                }
            } else {
                deps.members
                    .insert(path.into(), HashSet::from([name.clone()]));
            }
        } else {
            deps.owners.insert(path.into());
        }
    }

    pub(super) fn depend_on_all_members(&self) {
        self.queries.deps.borrow_mut().all_members = true;
    }

    pub(super) fn sampled(&self, param: Node) -> bool {
        self.queries.deps.borrow().sampled.contains(&param.id())
    }

    pub(super) fn depend_on_local_body(&self, node: usize) {
        self.queries.deps.borrow_mut().local_bodies.insert(node);
    }

    /// Run a lookup of one member name, so owners record only that member.
    pub(crate) fn looking_up<T>(&self, name: &str, run: impl FnOnce() -> T) -> T {
        self.queries.lookup_names.borrow_mut().push(name.into());
        let result = run();
        self.queries.lookup_names.borrow_mut().pop();
        result
    }

    pub(crate) fn depend_on_name(&self, name: &str) {
        let mut deps = self.queries.deps.borrow_mut();
        if !deps.names.contains(name) {
            deps.names.insert(name.into());
        }
    }
}

/// Why a declaration change invalidates this expression cache. Member
/// reads include misses, since a later edit can satisfy the original lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dependency {
    AllMembers,
    Name,
    Owner,
    QualifiedPath,
    Member,
}

impl CachedTypes {
    pub fn dependency(&self, owner: &str, qualified: &str, name: &str) -> Option<Dependency> {
        let deps = &self.deps;
        if deps.all_members {
            Some(Dependency::AllMembers)
        } else if deps.names.contains(name) {
            Some(Dependency::Name)
        } else if deps.owners.contains(owner) {
            Some(Dependency::Owner)
        } else if deps.owners.contains(qualified) {
            Some(Dependency::QualifiedPath)
        } else if deps
            .members
            .get(owner)
            .is_some_and(|names| names.contains(name))
        {
            Some(Dependency::Member)
        } else {
            None
        }
    }
    pub fn depends_on(&self, owner: &str, qualified: &str, name: &str) -> bool {
        self.dependency(owner, qualified, name).is_some()
    }

    /// Carry the slots of nodes that an incremental reparse reused into
    /// the new tree. Only a cache for the immediately previous tree can
    /// be carried: its nodes were alive while the new tree was built, so
    /// a shared id means a shared node.
    pub fn carry(
        mut self,
        old_root: usize,
        new_root: usize,
        edited: [&str; 2],
        keep: impl Fn(usize) -> bool,
    ) -> Option<Self> {
        if self.root != old_root
            || self.deps.local_bodies.iter().any(|&id| !keep(id))
            || self.deps.calls.iter().any(|name| {
                edited
                    .iter()
                    .any(|text| crate::syntax::offsets(text, name).next().is_some())
            })
        {
            // The cache's read set is shared by its slots. Retaining a
            // reused caller after editing a body it read could preserve a
            // stale return, even when the indexed declaration is equal.
            return None;
        }
        self.slots.retain(|&id, slot| {
            keep(id) && matches!(slot, Slot::Resolved(result) if result.is_complete())
        });
        (!self.slots.is_empty()).then(|| {
            self.root = new_root;
            self
        })
    }
}

#[cfg(feature = "test-probes")]
impl CachedTypes {
    pub fn release_probe(&self) -> impl Fn() -> bool + use<> {
        self.paths.release_probe()
    }
}

pub(super) enum Slot {
    Pending,
    Resolved(Outcome<Option<Receiver>>),
}

impl Slot {
    fn result(&self) -> Outcome<Option<Receiver>> {
        match self {
            Self::Resolved(result) => result.clone(),
            Self::Pending => Outcome::partial(None, Reason::RecursiveExpression),
        }
    }
}

#[derive(Default)]
pub(super) struct Inference<'a> {
    pub(super) depth: Cell<u8>,
    slots: RefCell<HashMap<usize, Slot>>,
    deferred: RefCell<Vec<Node<'a>>>,
    // Declaration identities outlive any nested initializer trees in this
    // query. Share their slots so cross-file cycles see pending evaluations.
    pub(super) constants: Rc<RefCell<HashMap<*const Declaration, Slot>>>,
    summaries: RefCell<Vec<Frame>>,
}

// Only detached summaries are shared here. An application with actual
// arguments or a block has its own bindings. Declarations come from the
// immutable indexes of this analysis and are compared by identity only.
struct Frame {
    declaration: *const super::Declaration,
    target: Receiver,
    value: Receiver,
    recursive: bool,
}

#[cfg(feature = "trace-types")]
fn trace(ty: &Receiver) {
    crate::type_trace::record(&ty.name);
    if ty.class && !ty.name.is_empty() {
        crate::type_trace::record(format!("{}.class", ty.name));
    }
}

impl<'a> Ctx<'a> {
    pub(super) fn summary(
        &self,
        target: &Receiver,
        declaration: &super::Declaration,
        budget: &mut u8,
        mut evaluate: impl FnMut(&mut u8) -> Option<Receiver>,
    ) -> Outcome<Option<Receiver>> {
        let frames = &self.queries.inference.summaries;
        if let Some(frame) = frames
            .borrow_mut()
            .iter_mut()
            .find(|f| std::ptr::eq(f.declaration, declaration) && &f.target == target)
        {
            frame.recursive = true;
            return Outcome::complete(Some(frame.value.clone()));
        }

        // A cycle initially contributes no exits. Re-evaluate only the
        // component whose result fed back into itself. Unrelated unresolved
        // paths still contribute '_'. Growing types share the caller's fuel.
        #[cfg(feature = "trace-types")]
        trace(target);
        let mut frame = Frame {
            declaration,
            target: target.clone(),
            value: self.paths.member("NoReturn"),
            recursive: false,
        };
        let result = self.queries.dependencies.capture(|| {
            loop {
                if *budget == 0 {
                    return None;
                }
                *budget -= 1;
                frames.borrow_mut().push(frame);
                let next = evaluate(budget);
                frame = frames.borrow_mut().pop().unwrap();
                let next = next?;
                // An ungrounded cycle never supplies evidence for its own
                // type. The seed must not escape as a proven NoReturn.
                if frame.recursive && next.name == "NoReturn" {
                    return None;
                }
                if !frame.recursive || next == frame.value {
                    return Some(next);
                }
                if *budget == 0 {
                    let mut partial = unions::Results::new(&self.paths);
                    partial.add_type(Some(next))?;
                    partial.add(UNKNOWN, false)?;
                    return partial.finish();
                }
                frame.value = next;
                frame.recursive = false;
            }
        });
        if *budget == 0 && result.is_complete() {
            Limits::hit("SUMMARY_BUDGET");
            Outcome::partial(result.value, Reason::SummaryBudget)
        } else {
            result
        }
    }

    pub fn restore_types(&mut self, cache: Option<CachedTypes>) {
        if let Some(saved) = cache
            && saved.root == self.doc.tree.root_node().id()
        {
            *self.queries.inference.slots.get_mut() = saved.slots;
            self.paths = saved.paths;
            // Reused slots keep the lookups that produced them.
            self.queries.deps.borrow_mut().restore(saved.deps);
        }
    }

    pub fn into_cached_types(self) -> Option<CachedTypes> {
        if self.expansion.is_some() || self.doc.template.is_some() {
            return None;
        }
        let complete = self.queries.dependencies.status().is_complete();
        let mut slots = self.queries.inference.slots.into_inner();
        // A missing dependency or an exhausted budget can leave some slots
        // partial. A complete slot only read complete results, so keep those
        // and let the next query recompute the rest with a fresh budget.
        if !complete {
            slots.retain(|_, slot| matches!(slot, Slot::Resolved(result) if result.is_complete()));
        }
        // Drop a large query as a unit. A prefix would depend on traversal
        // order and keep a potentially large backing allocation alive.
        if slots.is_empty() || slots.len() > 4096 || !self.paths.fits(4096, 256 * 1024) {
            return None;
        }
        // Normally the last query owns the whole read set. A nested analysis
        // that is still alive must keep an independent copy for later reads.
        let deps = Rc::unwrap_or_clone(self.queries.deps).into_inner();
        Some(CachedTypes {
            root: self.doc.tree.root_node().id(),
            slots,
            paths: self.paths,
            deps,
        })
    }

    pub fn hint_type(&self, expr: Node<'a>) -> Option<Receiver> {
        self.receiver(expr, 0)
    }

    pub fn receiver(&self, expr: Node<'a>, depth: u8) -> Option<Receiver> {
        let mut result = self.infer(expr, depth);
        let query = &self.queries.inference;
        // A long chain of assignments can exhaust the stack budget on a
        // cold query. Resolve the affected writes deepest first, just as
        // if each had been hovered separately. Retry the root only once.
        if query.depth.get() == 0 && !query.deferred.borrow().is_empty() {
            let writes = query.deferred.take();
            query.slots.borrow_mut().retain(|_, slot| {
                !matches!(
                    slot,
                    Slot::Resolved(Outcome {
                        reason: Some(Reason::ExpressionDepth),
                        ..
                    })
                )
            });
            for write in writes {
                let _ = self.infer(write, 0);
            }
            result = self.infer(expr, depth);
            query.deferred.borrow_mut().clear();
        }
        self.queries.dependencies.read(result)
    }

    fn infer(&self, expr: Node<'a>, depth: u8) -> Outcome<Option<Receiver>> {
        let query = &self.queries.inference;
        if (self.cancelled)() {
            return Outcome::partial(None, Reason::Cancelled);
        }
        let previous = query.depth.get();
        let depth = previous.max(depth);
        if Limits::expression(depth) {
            return Outcome::partial(None, Reason::ExpressionDepth);
        }
        if expr.is_missing() {
            return Outcome::complete(None);
        }
        if let Some(slot) = query.slots.borrow().get(&expr.id()) {
            // A nested read can see its binding while it is still pending.
            // A later top-level request can use the now-resolved binding.
            // Keep recursive reads memoized within the same traversal.
            let retry = previous == 0
                && matches!(slot, Slot::Resolved(result)
                if result.value.is_none() && result.reason == Some(Reason::RecursiveExpression));
            if !retry {
                return slot.result();
            }
        }
        query.slots.borrow_mut().insert(expr.id(), Slot::Pending);
        query.depth.set(depth + 1);
        let result = self.queries.dependencies.capture(|| {
            let ty = self.expression(expr, depth)?;
            if !Limits::fits_type(&ty.name) {
                return self
                    .queries
                    .dependencies
                    .read(Outcome::partial(None, Reason::TypeLength));
            }
            #[cfg(feature = "trace-types")]
            trace(&ty);
            Some(ty)
        });
        query.depth.set(previous);
        if result.reason == Some(Reason::ExpressionDepth)
            && expr.kind() == "identifier"
            && expr
                .parent()
                .is_some_and(|p| p.kind() == "assign" && p.child_by_field_name("lhs") == Some(expr))
            && query.deferred.borrow().len() < Limits::HINT_STATEMENTS
        {
            query.deferred.borrow_mut().push(expr);
        }
        query
            .slots
            .borrow_mut()
            .insert(expr.id(), Slot::Resolved(result.clone()));
        result
    }

    pub(super) fn constant_result(
        &self,
        uri: &str,
        declaration: &Declaration,
        budget: &mut u8,
    ) -> Option<Receiver> {
        let slots = &self.queries.inference.constants;
        let key = std::ptr::from_ref(declaration);
        let deps = &self.queries.dependencies;
        if let Some(slot) = slots.borrow().get(&key) {
            return deps.read(slot.result());
        }
        slots.borrow_mut().insert(key, Slot::Pending);
        let result = deps.capture(|| {
            if let Some(summary) = &declaration.ty {
                let target = self.paths.class(declaration.owner());
                let value = self.method_result(&target, declaration, budget);
                // A summary cannot evaluate a block, so `Array.new(n) { ... }`
                // leaves Array(T). The initializer's syntax binds T.
                if value
                    .as_ref()
                    .is_some_and(|v| self.leaks_parameters(&v.name))
                {
                    return self.initializer(uri, declaration).or(value);
                }
                if value.is_some() || matches!(summary, super::Summary::Named(_)) || *budget == 0 {
                    return value;
                }
            }
            // A projection omits the arguments that can select an overload.
            self.initializer(uri, declaration)
        });
        slots
            .borrow_mut()
            .insert(key, Slot::Resolved(result.clone()));
        deps.read(result)
    }

    fn initializer(&self, uri: &str, declaration: &Declaration) -> Option<Receiver> {
        let value = declaration.initializer()?;
        fn rhs_at(doc: &Document, at: usize) -> Option<Node<'_>> {
            let lhs = doc
                .tree
                .root_node()
                .named_descendant_for_byte_range(at, at + 1)?;
            lhs.parent()?.child_by_field_name("rhs")
        }
        if self.uri == uri
            && self.expansion.is_none()
            && !declaration.generated
            && let Some(at) = self.doc.byte_offset(declaration.selection.start)
            && let Some(rhs) = rhs_at(self.doc, at)
            && self.doc.source(rhs) == value
        {
            return self.hint_type(rhs);
        }

        // Other files keep source for initializers, not syntax trees. Restore
        // the declaration's lexical owner without capturing the reader's locals.
        let owner = declaration.owner();
        let (source, start) = if owner.is_empty() {
            (format!("{} = {value}", declaration.name), 0)
        } else {
            let prefix = format!("module {owner}\n");
            (
                format!("{prefix}{} = {value}\nend", declaration.name),
                prefix.len(),
            )
        };
        let doc = Document::new(&mut crate::parser(), source, 0);
        let rhs = rhs_at(&doc, start)?;
        let mut child = self.nested(uri, &doc);
        child.program.inputs = self.program.inputs.map(|inputs| inputs.at(uri));
        child
            .queries
            .inference
            .depth
            .set(self.queries.inference.depth.get());
        let result = child.hint_type(rhs);
        self.depend_on(&child);
        result
    }

    // typeof joins the operand types without evaluating the expressions.
    // In a type position it denotes the join itself; as a value it denotes
    // the corresponding metaclass.
    fn typeof_name(&self, expr: Node<'a>) -> Option<String> {
        if expr.has_error()
            || Limits::reached(
                "LITERAL_ITEMS",
                expr.named_child_count() > Limits::LITERAL_ITEMS,
            )
        {
            return None;
        }
        let mut types = unions::Results::new(&self.paths);
        for arg in expr
            .named_children(&mut expr.walk())
            .filter(|n| !n.is_extra())
        {
            types.add_type(self.hint_type(arg))?;
        }
        types.name().filter(|name| name != UNKNOWN)
    }

    pub(crate) fn type_expression(&self, node: Node<'a>) -> Option<String> {
        let text = self.doc.source(node);
        if !text.contains("typeof") {
            return Some(self.resolve_type(node, text));
        }
        // Use the parsed operands in this exact lexical context, including
        // caller locals spliced into an expanded macro. Keep the rest of
        // the written type under normal namespace substitution.
        if !Limits::fits_type(text) || node.has_error() {
            return None;
        }
        let mut stack = vec![node];
        let mut operands = HashMap::new();
        while let Some(child) = stack.pop() {
            if child.kind() == "typeof" {
                operands.insert(self.doc.source(child), self.typeof_name(child)?);
            } else {
                stack.extend(child.named_children(&mut child.walk()));
            }
        }
        let owner = self.owner(node);
        // The lexical owner does not supply concrete generic arguments.
        // Keep T symbolic in e.g. Pair(T, typeof(item)) inside Box(T).
        self.substitute_in(None, &owner, text, 0, &|part| {
            if part == "self" && !owner.is_empty() {
                Some(owner.clone())
            } else {
                operands.get(part).cloned()
            }
        })
    }

    pub(super) fn cast_result(&self, expr: Node<'a>) -> Option<Receiver> {
        let (ty, optional) = crate::index::cast_target(self.doc, expr)?;
        let mut name = self.type_expression(ty)?;
        if optional {
            name = unions::optional(&name)?;
        }
        Some(self.paths.member(&name))
    }

    fn expression(&self, expr: Node<'a>, depth: u8) -> Option<Receiver> {
        let value = |name: &str| Some(self.paths.member(name));
        let infer = |node| self.hint_type(node);
        let next = |node| infer(node).map(|t| display(Some(t)));
        match expr.kind() {
            "yield" => self.template_yield_type(expr).or_else(|| {
                let method = super::ancestors(expr).find(|n| n.kind() == "method_def")?;
                let params = method.child_by_field_name("params")?;
                let block = params
                    .named_children(&mut params.walk())
                    .find(|n| n.kind() == "block_param")?;
                let (_, output) = super::blocks::signature(declared_spelling(self.doc, block)?)?;
                (!output.is_empty()).then(|| self.paths.member(&self.resolve_type(expr, output)))
            }),
            "constant" => {
                let name = self.resolve_type(expr, self.doc.source(expr));
                for (uri, index) in self.contributing(&name) {
                    if let Some(ids) = index.constants.get(&name)
                        && let Some(d) = ids
                            .iter()
                            .map(|i| &index.declarations[*i])
                            .find(|d| !d.is_type())
                    {
                        if d.kind == DeclarationKind::EnumMember {
                            return value(d.owner());
                        }
                        return self.constant_result(
                            uri,
                            d,
                            &mut (Limits::EXPRESSION_DEPTH - depth),
                        );
                    }
                }
                Some(self.paths.class(&name))
            }
            "typeof" => {
                let name = self.typeof_name(expr)?;
                let ty = if unions::members(&name).len() > 1 {
                    format!("({name})")
                } else {
                    name
                };
                Some(self.paths.class(&ty))
            }
            "generic_instance_type" => Some(self.paths.class(&self.type_expression(expr)?)),
            "self" => Some(self.implicit(expr)),
            "pointerof" => {
                let var = expr.named_child(0)?;
                if !matches!(
                    var.kind(),
                    "identifier" | "instance_var" | "class_var" | "constant"
                ) || (var.kind() == "identifier" && self.local(var).is_none())
                {
                    return None;
                }
                let inner = self.hint_type(var);
                let inner = match &inner {
                    Some(ty) if ty.class => return None,
                    Some(ty) => ty.name.as_str(),
                    None => UNKNOWN,
                };
                value(&format!("Pointer({inner})"))
            }
            "uninitialized_var" => value(&self.type_expression(expr.named_child(0)?)?),
            "instance_var" if self.reads_field(expr) => self.object_field(expr, depth),
            "call" | "implicit_object_call" if let Some(field) = self.field_read(expr) => {
                self.object_field(field, depth)
            }
            "identifier" | "instance_var" | "class_var" => {
                let binding = self.binding(expr, self.doc.source(expr));
                let narrow = |recv| self.narrow(binding, expr, recv);
                let Some(id) = binding else {
                    if expr.kind() == "identifier"
                        && let Some(frame) = &self.expansion
                        && let Some(value) = (frame.lookup)(self.doc.source(expr))
                    {
                        return narrow(value);
                    }
                    if self.captured(expr) {
                        return narrow(
                            self.capture_type(self.doc.source(expr))
                                .as_deref()
                                .and_then(value),
                        );
                    }
                    if expr.kind() == "identifier" {
                        if let Some(local) = self.injected(expr) {
                            return local.ty;
                        }
                        return self.call_result(expr, depth);
                    }
                    let owner = self.implicit(expr);
                    if owner.class && expr.kind() == "instance_var" {
                        return None;
                    }
                    return self.field_type(&owner, self.doc.source(expr));
                };
                if expr != id
                    && expr.kind() == "identifier"
                    && let Some(ty) = self.captured_type(expr, depth)
                {
                    return Some(ty);
                }
                // A write does not narrow a field: another method can change it
                // before the read. The storage type covers this write too.
                if expr != id
                    && expr.kind() != "identifier"
                    && let Some(ty) = self.storage_type(expr)
                {
                    return Some(ty);
                }
                let repeated = if expr != id && expr.kind() == "identifier" {
                    self.repeated_writes(expr, id)
                } else {
                    vec![]
                };
                let narrow = |recv| narrow(self.with_writes(recv, &repeated));
                if let Some(root) = conditions::joined_at(id, expr) {
                    return narrow(self.joined_type(root, id, depth));
                }
                let def = super::binding_parent(id)?;
                if parameter(def.kind()) {
                    return narrow(infer(def));
                }
                if let Some(ty) = declared_spelling(self.doc, def).filter(|&ty| ty != UNKNOWN) {
                    return narrow(value(&self.resolve_type(expr, ty)));
                }
                if def.kind() == "out" {
                    return narrow(self.out_type(def, depth + 1));
                }
                if def.kind() == "rescue" {
                    return value("Exception");
                }
                if def.kind() == "op_assign" {
                    return narrow(infer(def));
                }
                if def.kind() == "assign" && id.kind() == "identifier" {
                    // Cache the value of this write once, before per-read narrowing.
                    if expr != id {
                        return narrow(infer(id));
                    }
                    return self
                        .assignment_type(def, id, infer)
                        .or_else(|| self.structural_receiver(id));
                }
                narrow(self.assignment_type(def, id, infer))
            }
            "call"
                if expr.child_by_field_name("receiver").is_some()
                    && expr.child_by_field_name("method").is_some_and(|m| {
                        matches!(self.doc.source(m), "is_a?" | "nil?" | "responds_to?")
                    }) =>
            {
                value("Bool")
            }
            "macro_expression" | "macro_begin" | "macro_if" | "macro_unless" | "macro_for" => {
                self.expanded(expr, None, depth, None).or_else(|| {
                    // A final stringify emits a quoted literal even when we
                    // cannot evaluate its receiver (e.g. a shell command).
                    let call = expr.named_child(0)?;
                    (expr.kind() == "macro_expression"
                        && !expr.has_error()
                        && expr.named_child_count() == 1
                        && call.kind() == "call"
                        && call.child_by_field_name("receiver").is_some()
                        && call.child_by_field_name("arguments").is_none()
                        && call.child_by_field_name("block").is_none()
                        && self.doc.source(call.child_by_field_name("method")?) == "stringify")
                        .then(|| self.paths.member("String"))
                })
            }
            "method_def" => self.inferred_return(expr),
            // A restriction on *args is per element. The body always sees
            // a tuple, whose length is unknown without specializing a call.
            "splat_param" | "double_splat_param" => {
                let named = expr.kind() == "double_splat_param";
                let container = if named { "NamedTuple" } else { "Tuple" };
                let Some(ty) = declared_spelling(self.doc, expr).filter(|&t| t != UNKNOWN) else {
                    let passed = self.argument_types(expr);
                    return if passed.is_empty() {
                        value(container)
                    } else {
                        self.with_arguments(expr, None, passed)
                    };
                };
                if let Some(pack) = ty.strip_prefix(if named { "**" } else { "*" }) {
                    let ty = self.resolve_type(expr, pack);
                    return value(if super::generics::base(&ty) == container {
                        &ty
                    } else {
                        container
                    });
                }
                if named {
                    // A value restriction supplies no field names.
                    return value(container);
                }
                let ty = self.resolve_type(expr, ty);
                if unions::members(&ty).len() > 1 {
                    value(&format!("Tuple(*({ty}))"))
                } else {
                    value(&format!("Tuple(*{ty})"))
                }
            }
            kind if parameter(kind) => {
                if let Some(ty) = declared_spelling(self.doc, expr).filter(|&ty| ty != UNKNOWN) {
                    return value(&self.resolve_type(expr, ty));
                }
                self.hint_parameter(expr)
            }
            "assign" | "const_assign" => {
                let mut cursor = expr.walk();
                let mut rhs = expr
                    .children_by_field_name("rhs", &mut cursor)
                    .filter(Node::is_named);
                let first = rhs.next()?;
                if rhs.next().is_some() {
                    return None;
                }
                // object[key] = value and object.name = value are calls, and
                // their value is whatever the method returns.
                expr.child_by_field_name("lhs")
                    .filter(|lhs| matches!(lhs.kind(), "index_call" | "assign_call"))
                    .and_then(infer)
                    .or_else(|| infer(first))
            }
            "expressions" | "then" | "else" => {
                // A sequence evaluates to its last expression.
                if expr.child_by_field_name("rescue").is_some() {
                    return None;
                }
                infer(
                    expr.named_children(&mut expr.walk())
                        .filter(|n| !n.is_extra())
                        .last()?,
                )
            }
            "op_assign" if crate::index::logical_assignment(self.doc, expr).is_none() => {
                self.call_result(expr, depth)
            }
            "or" | "and" | "op_assign" => {
                let and = match expr.kind() {
                    "op_assign" => crate::index::logical_assignment(self.doc, expr)?,
                    kind => kind == "and",
                };
                let (left, right) = super::conditions::operands(expr)?;
                let lhs = infer(left);
                if matches!(left.kind(), "true" | "false" | "nil") {
                    return if and == (left.kind() == "true") {
                        infer(right)
                    } else {
                        lhs
                    };
                }
                super::unions::logical(&self.paths, lhs, and, || infer(right))
            }
            "if" | "unless" | "elsif" | "conditional" | "case" | "select" | "begin"
            | "modifier_rescue" | "modifier_ensure" | "modifier_if" | "modifier_unless"
            | "while" | "until" => self.block_result(expr),
            "array" | "hash" | "range" => value(&self.collection_literal(expr)?),
            "array_like" | "hash_like" => self.named_collection_literal(expr, depth),
            kind if matches!(kind, "tuple" | "named_tuple")
                || crate::index::flow::exit_tuple(expr) =>
            {
                if Limits::reached(
                    "LITERAL_ITEMS",
                    expr.named_child_count() > Limits::LITERAL_ITEMS,
                ) {
                    return self
                        .queries
                        .dependencies
                        .read(Outcome::partial(None, Reason::TupleWidth));
                }
                let mut parts = Vec::new();
                for child in expr
                    .named_children(&mut expr.walk())
                    .filter(|n| !n.is_extra())
                {
                    let part = if child.kind() == "named_expr" {
                        format!(
                            "{}: {}",
                            self.doc.source(child.child_by_field_name("name")?),
                            display(infer(child.named_child(1)?))
                        )
                    } else {
                        display(infer(child))
                    };
                    parts.push(part);
                }
                value(&format!("{{{}}}", parts.join(", ")))
            }
            "method_proc" => {
                let call = crate::parameters::Call::from_expr(self.doc, expr)?;
                let mut types = call
                    .args
                    .iter()
                    .map(|arg| self.type_expression(arg.node))
                    .collect::<Option<Vec<_>>>()?;
                types.push(display(Some(self.call_result(expr, depth)?)));
                let name = format!("Proc({})", types.join(", "));
                Limits::fits_type(&name).then(|| self.paths.instance(&name))
            }
            "proc" => {
                let mut types = Vec::new();
                if let Some(params) = expr.child_by_field_name("params") {
                    for p in params
                        .named_children(&mut params.walk())
                        .filter(|p| !p.is_extra())
                    {
                        types.push(next(p)?);
                    }
                }
                let body = expr
                    .child_by_field_name("block")?
                    .child_by_field_name("body")?;
                types.push(next(body)?);
                value(&format!("Proc({})", types.join(", ")))
            }
            "not" => value("Bool"),
            "return" | "break" | "next" => value("NoReturn"),
            "call" | "implicit_object_call" => self
                .cast_result(expr)
                .or_else(|| self.call_result(expr, depth)),
            "index_call" | "assign_call" => self.call_result(expr, depth),
            _ => Some(Receiver {
                name: crate::index::literal_type(&self.paths, self.doc, expr)?,
                class: false,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{document::Document, target::DEFAULT_TARGET};

    fn query(doc: &Document) -> Ctx<'_> {
        Ctx::new("file:///main.cr", doc, vec![], &DEFAULT_TARGET)
    }

    #[test]
    fn restoring_member_reads_retains_both_sets_and_treats_operators_literally() {
        let doc = Document::new(&mut crate::parser(), "1".into(), 1);
        let expr = doc.tree.root_node().named_child(0).unwrap();
        let cold = query(&doc);
        cold.receiver(expr, 0).unwrap();
        cold.depend_on_name("*");
        cold.looking_up("first", || cold.depend_on_owner("Row"));
        let mut warm = query(&doc);
        warm.looking_up("last", || warm.depend_on_owner("Row"));
        warm.restore_types(cold.into_cached_types());
        let operator = warm.queries.deps.borrow().names.get("*").unwrap().as_ptr();
        let saved = warm.into_cached_types().unwrap();
        assert_eq!(saved.deps.names.get("*").unwrap().as_ptr(), operator);
        assert!(saved.depends_on("Matrix", "Matrix::*", "*"));
        assert!(saved.depends_on("Row", "Row::first", "first"));
        assert!(saved.depends_on("Row", "Row::last", "last"));
        assert!(!saved.depends_on("Row", "Row::size", "size"));
        assert!(!saved.depends_on("Other", "Other::first", "first"));
    }

    #[test]
    fn only_the_same_tree_reuses_an_interned_slot() {
        let mut parser = crate::parser();
        let doc = Document::new(&mut parser, "1".into(), 1);
        let expr = doc.tree.root_node().named_child(0).unwrap();
        let cold = query(&doc);
        let id = cold.receiver(expr, 0).unwrap().name;
        assert_eq!(id, "Int32");
        let saved = cold.into_cached_types().unwrap();
        let mut warm = query(&doc);
        warm.restore_types(Some(saved));
        assert_eq!(warm.receiver(expr, 0).unwrap().name, "Int32");
        let saved = warm.into_cached_types().unwrap();
        let Slot::Resolved(Outcome {
            value: Some(actual),
            reason: None,
        }) = &saved.slots[&expr.id()]
        else {
            panic!()
        };
        assert!(std::ptr::eq(actual.name.as_str(), id.as_str()));

        let other = Document::new(&mut parser, "1".into(), 1);
        let mut reopened = query(&other);
        reopened.restore_types(Some(saved));
        assert!(reopened.queries.inference.slots.borrow().is_empty());
    }

    #[test]
    fn nested_queries_and_restored_slots_share_types_without_writing_the_index() {
        let doc = Document::new(&mut crate::parser(), "{1, false}".into(), 1);
        let expr = doc.tree.root_node().named_child(0).unwrap();
        let index = crate::index::Index::default();
        let cold = Ctx::new("main", &doc, vec![("main", &index)], &DEFAULT_TARGET);
        let ty = cold.receiver(expr, 0).unwrap().name;
        assert_eq!(ty, "{Int32, Bool}");
        assert_eq!(ty.canonical(false).as_deref(), Some("{Int32, Bool}"));
        let nested = cold.nested("generated", &doc);
        nested.depend_on_name("existing");
        let generated = nested.receiver(expr, 0).unwrap();
        assert!(std::ptr::eq(ty.as_str(), generated.name.as_str()));
        let mut warm = query(&doc);
        warm.restore_types(cold.into_cached_types());
        nested.depend_on_name("later");
        assert!(nested.queries.deps.borrow().names.contains("existing"));
        assert!(warm.queries.deps.borrow().names.contains("existing"));
        assert!(!warm.queries.deps.borrow().names.contains("later"));
        let again = warm.paths.member(ty.as_str());
        assert!(std::ptr::eq(ty.as_str(), again.name.as_str()));
        assert!(index.paths.lookup(ty.as_str()).is_none());
    }

    #[test]
    fn a_pending_child_preserves_the_parent_result_and_the_reason_on_reuse() {
        let doc = Document::new(&mut crate::parser(), "{1, false}".into(), 1);
        let tuple = doc.tree.root_node().named_child(0).unwrap();
        let child = tuple.named_child(0).unwrap();
        let ctx = query(&doc);
        ctx.queries
            .inference
            .slots
            .borrow_mut()
            .insert(child.id(), Slot::Pending);

        for _ in 0..2 {
            let result = ctx.infer(tuple, 0);
            assert_eq!(result.reason, Some(Reason::RecursiveExpression));
            assert_eq!(result.value.unwrap().name, "{_, Bool}");
            assert!(matches!(
                ctx.queries.inference.slots.borrow().get(&child.id()),
                Some(Slot::Pending)
            ));
        }
        assert_eq!(ctx.receiver(tuple, 0).unwrap().name, "{_, Bool}");
        // Only complete slots are cached. A later query recomputes the rest.
        let saved = ctx.into_cached_types().unwrap();
        let flag = tuple.named_child(1).unwrap();
        assert_eq!(saved.slots.keys().copied().collect::<Vec<_>>(), [flag.id()]);
        let mut warm = query(&doc);
        warm.restore_types(Some(saved));
        assert_eq!(warm.receiver(tuple, 0).unwrap().name, "{Int32, Bool}");
        assert!(warm.queries.dependencies.status().is_complete());
    }

    #[test]
    fn an_expired_summary_can_return_evidence_without_proving_it_complete() {
        let doc = Document::new(&mut crate::parser(), "def number; 1; end".into(), 1);
        let index = crate::index::Index::collect(&doc);
        let ctx = query(&doc);
        let recv = ctx.paths.instance("Object");
        let method = &index.declarations[0];
        let mut budget = 1;
        let result = ctx.summary(&recv, method, &mut budget, |_| {
            Some(ctx.paths.instance("Int32"))
        });
        assert_eq!(result.reason, Some(Reason::SummaryBudget));
        assert_eq!(result.value.unwrap().name, "Int32");
        let expired = ctx.summary(&recv, method, &mut budget, |_| panic!("no fuel"));
        assert_eq!(expired.reason, Some(Reason::SummaryBudget));
        assert!(expired.value.is_none());
    }

    #[test]
    fn partial_queries_keep_complete_slots_and_over_budget_queries_are_discarded() {
        let mut parser = crate::parser();
        let doc = Document::new(&mut parser, "1\n2".into(), 1);
        let root = doc.tree.root_node();
        let literal = root.named_child(0).unwrap();
        let other = root.named_child(1).unwrap();
        for limit in ["depth", "solver", "recursive", "slots", "types", "bytes"] {
            let a = query(&doc);
            a.receiver(literal, 0).unwrap();
            match limit {
                "depth" => assert!(a.receiver(other, Limits::EXPRESSION_DEPTH).is_none()),
                "solver" => a
                    .queries
                    .dependencies
                    .read(Outcome::partial((), Reason::SolverBudget)),
                "recursive" => {
                    a.queries
                        .inference
                        .slots
                        .borrow_mut()
                        .insert(other.id(), Slot::Pending);
                    assert!(a.receiver(other, 0).is_none());
                }
                "slots" => {
                    a.queries
                        .inference
                        .slots
                        .borrow_mut()
                        .extend((0..4097).map(|k| (k, Slot::Resolved(Outcome::complete(None)))));
                }
                "types" => {
                    for i in 0..4097 {
                        a.paths.member(&format!("T{i}"));
                    }
                }
                "bytes" => {
                    a.paths.member(&"X".repeat(256 * 1024));
                }
                _ => unreachable!(),
            }
            let saved = a.into_cached_types();
            if matches!(limit, "depth" | "solver" | "recursive") {
                // Each slot captured its own reads, so a reason outside the
                // literal's slot cannot have changed its type.
                let saved = saved.expect(limit);
                assert_eq!(
                    saved.slots.keys().copied().collect::<Vec<_>>(),
                    [literal.id()],
                    "{limit}"
                );
            } else {
                assert!(saved.is_none(), "{limit}");
            }
        }
    }
}
