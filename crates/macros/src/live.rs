//! Expand declaration-level macros against one reachable program. Only
//! files receiving new declarations need a second index. A fragment never
//! replaces source text or changes imports. Only verbatim guard arms
//! preserve their own declaration positions.
use super::{CompilerTarget, Context, Document, Index, Node, Value, WORK_BYTES};
use crate::index::cache::Fragments;
use crate::{
    document::Span,
    index::{
        Declaration,
        sites::{Site, escapes_owner},
    },
};
use microlite_index::DeclarationKind;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

mod effects;
pub use effects::import_branches;

// A failed invocation may still bound its effects to specific owners.
// A hook can emit usable source even if a sibling has unbounded effects.
#[derive(Default)]
struct SiteEffects {
    rendered: bool,
    open_owners: HashSet<String>,
    unbounded: bool,
}

struct SiteExpansion {
    output: Option<(String, Option<Span>)>,
    effects: SiteEffects,
    reads: super::reflect::Reads,
}

fn render_site(
    site: &Site,
    ctx: &Context,
    parser: &mut tree_sitter::Parser,
    tables: Tables<'_>,
    depth: usize,
    effects: &mut SiteEffects,
) -> Option<(String, Option<Span>)> {
    let open_owners = &mut effects.open_owners;
    let macros = tables.macros;
    let doc = Document::new(parser, site.code.to_string(), 0);
    let root = doc.complete_root()?;
    if root.named_child_count() != 1 {
        return None;
    }
    let call = root.named_child(0)?;
    let Some(name) = site.name.as_deref() else {
        let source = super::inline_at(ctx, &doc, call, site.origin.0)
            .map(|expansion| expansion.source)
            .or_else(|| {
                // A known guard can wrap independent declarations and an
                // undecidable nested guard. Let the fragment index schedule
                // each nested statement, keeping splices and bindings intact.
                let arm = ctx.target.selected_arm(&doc, call)??;
                arm.named_children(&mut arm.walk())
                    .all(|n| match n.kind() {
                        "macro_content" => true,
                        "macro_if" | "macro_unless" | "macro_for" => {
                            effects::statement(&doc, arm, n)
                        }
                        _ => false,
                    })
                    .then(|| doc.source(arm).to_owned())
            });
        let Some(source) = source else {
            if effects::bound(
                ctx,
                &doc,
                call,
                parser,
                tables,
                open_owners,
                depth == 0 && ctx.owner.is_empty(),
            )
            .is_some()
                || possible_owners(ctx, &doc, call, parser, open_owners).is_some()
            {
                return Some((String::new(), None));
            }
            effects.unbounded |= opaque_splice(&doc) || calls_macro(&site.code, macros);
            return None;
        };
        // Nested expansions have already lost their original offsets.
        // Never project rewritten or interpolated text onto the source.
        let origin = if depth == 0 {
            ctx.target
                .selected_arm(&doc, call)
                .flatten()
                .filter(|&arm| doc.source(arm) == source)
                .map(|arm| doc.span(arm).shifted(site.anchor))
        } else {
            None
        };
        return Some((source, origin));
    };
    let candidates = macros.get(name)?;
    let mut owner = ctx.owner.to_owned();
    let mut explicit = false;
    let scopes = if let Some(target) = &site.hook {
        if name == "inherited" {
            // The hook runs on a new subclass and is inherited along
            // the superclass chain. Includes have their own hooks.
            let mut scopes = vec![ctx.type_name(target)?];
            while let Some(next) = ctx.superclass(scopes.last()?) {
                if scopes.contains(&next) {
                    return None;
                }
                scopes.push(next);
            }
            scopes
        } else if site.finished() {
            vec![target.clone()]
        } else {
            vec![ctx.type_name(target)?]
        }
    } else if let Some(receiver) = call.child_by_field_name("receiver") {
        explicit = true;
        if receiver.kind() != "self" {
            owner = ctx.type_name(doc.source(receiver))?;
        }
        ctx.hierarchy(&owner)?
    } else if ctx.owner.is_empty() || call.child(0).is_some_and(|c| c.kind() == "::") {
        vec![String::new()]
    } else {
        let mut scopes = ctx.hierarchy(ctx.owner)?;
        // Crystal's implicit module lookup tries Object before the
        // top level. Object is not a superclass of the module.
        if candidates.iter().any(|c| c.owner == "Object")
            && ctx.reflect(&Value::Type(owner.clone()), "module?", &[]) == Some(Value::Bool(true))
        {
            scopes.push("Object".into());
        }
        scopes.push(String::new());
        scopes
    };
    let mut hooks = String::new();
    for scope in scopes {
        for candidate in candidates.iter().rev() {
            let d = &ctx.files[candidate.file].1.declarations[candidate.index];
            if d.owner() != scope || explicit && d.private {
                continue;
            }
            let same = ctx.files[candidate.file].0 == ctx.uri;
            if site.finished() {
                if !same || d.start != site.start {
                    continue;
                }
            } else if same && d.start >= site.start && !(d.generated && d.start == site.start) {
                continue;
            }
            let local = Context {
                inputs: ctx.inputs.map(|view| view.at(ctx.files[candidate.file].0)),
                owner: &owner,
                ..*ctx
            };
            let Some(parsed) = candidate.parsed(ctx, parser) else {
                effects.unbounded = true;
                return None;
            };
            if let Some(super::Expansion { source: text, .. }) = super::expand_parsed(
                &local,
                parsed,
                d.range.start_line(),
                &doc,
                call,
                site.origin,
            ) {
                if site.hook.is_none() || site.finished() {
                    effects.rendered = true;
                    return Some((text, None));
                }
                if hooks.len() + text.len() >= WORK_BYTES {
                    effects.unbounded = true;
                    return None;
                }
                hooks.push_str(&text);
                hooks.push('\n');
            } else if site.hook.is_some() || crate::index::calls::accepts_call(&doc, call, d) {
                let bounded = super::macro_node(parsed).and_then(|node| {
                    effects::bound(ctx, parsed, node, parser, tables, open_owners, false)
                });
                if site.hook.is_some() {
                    effects.unbounded |= bounded.is_none();
                } else {
                    // Don't retry a matching but unresolved call in another scope.
                    return bounded.map(|()| (String::new(), None));
                }
            }
        }
        if site.hook.is_none() && ctx.defines_class_method(&scope, name) {
            break;
        }
    }
    // No applicable hook or macro is a successful no-op.
    Some((hooks, None))
}

impl Context<'_> {
    fn type_name(&self, name: &str) -> Option<String> {
        let Value::Type(name) = self.resolve(name)? else {
            return None;
        };
        Some(crate::types::generics::base(&name).to_owned())
    }
}

struct Candidate {
    file: usize,
    index: usize,
    owner: String,
    template: std::cell::OnceCell<Document>,
}

impl Candidate {
    fn parsed(&self, ctx: &Context, parser: &mut tree_sitter::Parser) -> Option<&Document> {
        let d = &ctx.files[self.file].1.declarations[self.index];
        let template = d.macro_scope.as_ref()?.template.as_deref()?;
        Some(
            self.template
                .get_or_init(|| Document::new(parser, template.to_string(), 0)),
        )
    }
}

type Macros = HashMap<String, Vec<Candidate>>;

#[derive(Clone, Copy)]
struct Tables<'a> {
    macros: &'a Macros,
    hooks: &'a Macros,
}

// Register ordinary macros for lookup now. Hooks only become active
// when visiting their file, after definitions from required files.
fn register(macros: &mut Macros, file: usize, index: &Index, from: usize) -> Vec<Candidate> {
    let mut hooks = Vec::new();
    for (id, d) in index.declarations.iter().enumerate().skip(from) {
        if d.macro_scope.is_some() {
            let candidate = Candidate {
                file,
                index: id,
                owner: d.owner().to_owned(),
                template: Default::default(),
            };
            if d.name == "method_added" {
                hooks.push(candidate);
            } else {
                macros.entry(d.name.clone()).or_default().push(candidate);
            }
        }
    }
    hooks
}

fn install(hooks: &mut Macros, added: Vec<Candidate>) {
    for hook in added {
        hooks.entry(hook.owner.clone()).or_default().push(hook);
    }
}

enum Job {
    Site(Site),
    Added { method: usize, hook: usize },
}

impl Job {
    fn expand(
        &self,
        file: usize,
        ctx: &Context,
        parser: &mut tree_sitter::Parser,
        tables: Tables<'_>,
        depth: usize,
    ) -> SiteExpansion {
        let mut effects = SiteEffects::default();
        // Capture reflection dependencies across lookup, rendering and
        // effect projection. Always close the trace, even on a failed hook.
        if let Some(owners) = ctx.owners {
            owners.trace();
        }
        let output = match self {
            Self::Site(site) => render_site(site, ctx, parser, tables, depth, &mut effects)
                .filter(|(text, _)| text.trim() != site.code.trim()),
            Self::Added { method, hook } => {
                let candidate = &tables.hooks[ctx.owner][*hook];
                candidate.parsed(ctx, parser).and_then(|parsed| {
                    let hook_ctx = Context {
                        inputs: ctx.inputs.map(|view| view.at(ctx.files[candidate.file].0)),
                        ..*ctx
                    };
                    super::method_hook(
                        &hook_ctx,
                        parsed,
                        ctx.files[candidate.file].1.declarations[candidate.index]
                            .range
                            .start_line(),
                        Value::Method(file, *method),
                    )
                    .map(|expansion| expansion.source)
                    .or_else(|| {
                        effects::bound(
                            ctx,
                            parsed,
                            super::macro_node(parsed)?,
                            parser,
                            tables,
                            &mut effects.open_owners,
                            false,
                        )?;
                        Some(String::new())
                    })
                    .map(|text| (text, None))
                })
            }
        };
        let reads = ctx
            .owners
            .map(super::Owners::take_reads)
            .unwrap_or_default();
        if output.is_none() {
            // A hook or a literal conditional can be confined to its
            // namespace. Otherwise it could have reopened arbitrary types.
            if let Self::Site(site) = self
                && !ctx.owner.is_empty()
                && (site.hook.is_some() || (site.name.is_none() && !escapes_owner(&site.code)))
            {
                effects.open_owners.insert(ctx.owner.to_owned());
            } else {
                effects.unbounded = true;
            }
        }
        SiteExpansion {
            output,
            effects,
            reads,
        }
    }
}

struct Work {
    file: usize,
    job: Job,
    trail: Trail,
    in_hook: bool,
}

impl Work {
    fn source(file: usize, site: &Site) -> Self {
        Self {
            file,
            job: Job::Site(site.clone()),
            trail: Trail::default(),
            in_hook: false,
        }
    }
}

// Physical invocations are independent. Only generated descendants of the
// same invocation share work. Catch direct and mutual recursion before
// re-indexing the same code, even if it produces no declarations.
#[derive(Clone, Default)]
struct Trail {
    ancestors: Vec<u64>,
    remaining: Option<std::rc::Rc<std::cell::Cell<usize>>>,
}

impl Trail {
    fn enter(&mut self, site: &Site) -> bool {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hash = DefaultHasher::new();
        (&site.owner, &site.hook, &site.code).hash(&mut hash);
        let id = hash.finish();
        if self.ancestors.contains(&id) {
            return false;
        }
        self.ancestors.push(id);
        true
    }

    fn charge(&mut self, bytes: usize) -> bool {
        let remaining = self
            .remaining
            .get_or_insert_with(|| std::rc::Rc::new(std::cell::Cell::new(WORK_BYTES)));
        let Some(next) = remaining.get().checked_sub(bytes) else {
            return false;
        };
        remaining.set(next);
        true
    }
}

// Only schedule matching instance defs, using handles rather than retaining
// a second copy of every method in every project. Hooks execute in order.
fn schedule(
    queue: &mut Vec<Work>,
    hooks: &Macros,
    file: usize,
    index: &Index,
    from: usize,
    incomplete: &mut bool,
) {
    if hooks.is_empty() {
        return;
    }
    let first = queue.len();
    // An included or inherited macro can install a new hook. Its owner's
    // later physical definitions are already indexed, but haven't run yet.
    let installed = from > 0
        && index.declarations[from..]
            .iter()
            .any(|d| d.name == "method_added" && d.macro_scope.is_some());
    let scan = if installed { 0 } else { from };
    'methods: for (method, d) in index.declarations.iter().enumerate().skip(scan) {
        if d.kind != DeclarationKind::Method || d.class_method {
            continue;
        }
        let Some(candidates) = hooks.get(d.owner()) else {
            continue;
        };
        for (hook, candidate) in candidates.iter().enumerate() {
            if method < from && (candidate.file != file || candidate.index < from) {
                continue;
            }
            if candidate.file == file
                && (index.declarations[candidate.index].start, candidate.index) >= (d.start, method)
            {
                continue;
            }
            if (queue.len() - first) * size_of::<Work>() >= WORK_BYTES {
                *incomplete = true;
                break 'methods;
            }
            queue.push(Work {
                file,
                job: Job::Added { method, hook },
                trail: Trail::default(),
                in_hook: true,
            });
        }
    }
    queue[first..].reverse();
    if first < queue.len() && (from == 0 || installed) {
        // Keep the LIFO stack in source order alongside ordinary macro calls.
        queue.sort_by_key(|work| {
            std::cmp::Reverse(match &work.job {
                Job::Site(s) => (s.start, 0),
                Job::Added { method, hook } => (index.declarations[*method].start, *hook),
            })
        });
    }
}

// A generated declaration starts at its invocation or the method that
// triggered method_added. Moving a macro across a declaration changes
// visibility even when both lists are individually unchanged.
fn anchors(
    old: &Index,
    next: &Index,
    names: &HashSet<String>,
    locations: &HashSet<String>,
    pairs: &[(usize, usize)],
) -> Option<BTreeMap<usize, (usize, Span, Span)>> {
    let mut anchors = BTreeMap::new();
    let mut order = Vec::new();
    // Match the filter in collect. A runtime call cannot
    // affect expansion if its name was never installed, even by a macro.
    let active = |site: &&Site| site.name.as_ref().is_none_or(|name| names.contains(name));
    let mut newer = next.sites.iter().filter(active);
    for a in old.sites.iter().filter(active) {
        let b = newer.next()?;
        if !a.same_input(b)
            || (a.origin != b.origin
                && (a.code.contains("__LINE__")
                    || a.name.as_ref().is_some_and(|name| locations.contains(name))))
        {
            return None;
        }
        // At byte zero declarations are visible to a nested expansion
        // at the same site. Moving away from zero can change the result.
        if (a.start == 0) != (b.start == 0) {
            return None;
        }
        order.push((a.start, b.start));
        if anchors
            .insert(a.start, (b.start, a.anchor, b.anchor))
            .is_some()
        {
            return None;
        }
    }
    if newer.next().is_some() {
        return None;
    }
    for &(i, j) in pairs {
        let (a, b) = (&old.declarations[i], &next.declarations[j]);
        if a.range.start_line() != b.range.start_line()
            && a.macro_scope
                .as_ref()
                .and_then(|s| s.template.as_deref())
                .is_some_and(|text| text.contains("__LINE__"))
        {
            return None;
        }
        order.push((a.start, b.start));
        if a.kind == DeclarationKind::Method
            && !a.generated
            && anchors
                .insert(a.start, (b.start, a.selection, b.selection))
                .is_some()
        {
            return None;
        }
    }
    order.sort_unstable();
    order
        .windows(2)
        .all(|w| w[0].0.cmp(&w[1].0) == w[0].1.cmp(&w[1].1))
        .then_some(anchors)
}

// A dynamic owner name can still be known after rendering e.g. a literal
// loop in each arm. Only try one decision, never a tree of choices.
fn possible_owners(
    ctx: &Context,
    doc: &Document,
    call: Node,
    parser: &mut tree_sitter::Parser,
    owners: &mut HashSet<String>,
) -> Option<()> {
    if !matches!(call.kind(), "macro_if" | "macro_unless") {
        return None;
    }
    // Exploring an unresolved arm cannot initiate reads or generators.
    let speculative = Context {
        inputs: None,
        ..*ctx
    };
    for choice in [false, true] {
        let mut eval = super::Eval::new(&speculative, doc, call);
        eval.unknown_guard = Some(choice);
        eval.emit(doc, call, super::DEPTH)?;
        let fragment = Index::fragment(parser, eval.output, ctx.owner)?;
        if !fragment.sites.is_empty()
            || !fragment.incomplete_sites.is_empty()
            || !fragment.requires.is_empty()
            || fragment.incomplete
        {
            return None;
        }
        for d in fragment.declarations {
            if d.is_type() {
                owners.insert(d.qualified());
            } else if d.kind == DeclarationKind::Method && d.macro_scope.is_none() {
                owners.insert(d.owner().to_owned());
            } else {
                return None;
            }
        }
    }
    Some(())
}

// An unevaluated arm can invoke a macro that reopens a different
// owner. Look for calls at statement boundaries, including inline arms.
// A matching name inside a declaration (e.g. fun) is not a call.
fn calls_macro(source: &str, macros: &Macros) -> bool {
    source
        .split("%}")
        .flat_map(|part| part.split(['\n', ';']))
        .any(|line| {
            let head = line
                .trim_start()
                .split([' ', '\t', '(', '{'])
                .next()
                .unwrap_or("");
            let name = head.rsplit(['.', ':']).next().unwrap_or("");
            macros.contains_key(name)
        })
}

// Unrenderable interpolations are open-ended unless they can only
// yield a quoted string or a numeric value.
fn opaque_splice(doc: &Document) -> bool {
    let mut cursor = doc.tree.walk();
    loop {
        let node = cursor.node();
        if node.kind() == "macro_expression" {
            let Some(expr) = node.named_child(0) else {
                return true;
            };
            if expr.kind() != "integer"
                && !expr.child_by_field_name("method").is_some_and(|name| {
                    doc.source(name) == "stringify"
                        || name.kind() == "operator"
                            && expr
                                .child_by_field_name("receiver")
                                .is_some_and(|r| r.kind() == "integer")
                })
            {
                return true;
            }
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return false;
            }
        }
    }
}

// Declarations and nested expansions stay in the file of the invocation.
// Keep diagnostic effects with that file so a replay can retire them too.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct FileEffects {
    filtered: bool,
    incomplete: bool,
    open_owners: HashSet<String>,
    // Types whose instance or class variables an expansion listed, even
    // one without output.
    field_owners: HashSet<String>,
    reflections: Vec<(HashSet<String>, Site)>,
    methods: HashSet<(usize, usize)>,
    method_names: HashSet<String>,
    emitted_methods: HashSet<String>,
    finished: bool,
}

// Keep just one unpublished graph across a burst of editor changes.
struct Replay {
    graph: Live,
    changed: HashSet<usize>,
}

// Body and location reads are tracked separately by the macro host. Macro
// templates can also observe their definition line without a host read.
fn same_definition_lines(old: &Index, next: &Index) -> bool {
    old.declarations
        .iter()
        .zip(&next.declarations)
        .all(|(a, b)| a.macro_scope.is_none() || a.range.start_line() == b.range.start_line())
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct Live {
    // Reflection and runtime lookup share the same require order and
    // generated declarations. File positions belong to this graph only.
    pub owners: super::Owners,
    position_sensitive: HashSet<String>,
    macro_names: HashSet<String>,
    // Enumerated method tables and owners with method_added hooks.
    method_tables: HashSet<String>,
    type_docs: HashSet<String>,
    location_macros: HashSet<String>,
    paths: Vec<String>,
    #[serde(skip)]
    target: crate::target::Target,
    #[serde(skip)]
    indexes: BTreeMap<String, Arc<Index>>,
    incomplete: bool,
    open_owners: HashSet<String>,
    source_gaps: HashMap<String, HashSet<String>>,
    effects: Vec<FileEffects>,
    order: Vec<usize>,
    #[serde(skip)]
    replay: Option<Box<Replay>>,
}

impl Live {
    /// Approximate heap bytes, counting each shared file only once across
    /// calls with the same set. Names and summaries are estimated per
    /// declaration, since walking them would cost more than it saves.
    pub fn weight(&self, seen: &mut HashSet<usize>) -> usize {
        const DECLARATION: usize = std::mem::size_of::<Declaration>() + 256;
        const ENTRY: usize = 128;
        if !seen.insert(std::ptr::from_ref(self).addr()) {
            return 0;
        }
        if let Some(replay) = &self.replay {
            return replay.graph.weight(seen);
        }
        let files: usize = self
            .indexes
            .values()
            .filter(|index| seen.insert(Arc::as_ptr(index).addr()))
            .map(|index| index.declarations.len() * DECLARATION)
            .sum();
        let effects: usize = self
            .effects
            .iter()
            .map(|e| {
                e.open_owners.len()
                    + e.field_owners.len()
                    + e.methods.len()
                    + e.method_names.len()
                    + e.emitted_methods.len()
            })
            .sum();
        files + (self.owners.len() + self.paths.len() + self.type_docs.len() + effects) * ENTRY
    }

    /// Programs without a startup snapshot still share common expansions.
    /// Compare the complete persisted representation, including generated
    /// signatures, source locations and summaries, independently of arena IDs.
    pub fn share_with(&mut self, base: &Self) {
        self.share_among(&[base]);
    }

    /// Reuse the first equal copy of each file. The bases already share
    /// their files with each other, so most have one candidate in total.
    pub fn share_among(&mut self, bases: &[&Self]) {
        for (path, index) in &mut self.indexes {
            Self::share_index(index, path, bases);
        }
    }

    pub fn share_file(&mut self, path: &str, base: &Self) {
        if let Some(index) = self.indexes.get_mut(path) {
            Self::share_index(index, path, &[base]);
        }
    }

    fn share_index(index: &mut Arc<Index>, path: &str, bases: &[&Self]) {
        let mut bytes = None;
        let mut tried: Vec<*const Index> = Vec::new();
        for other in bases.iter().filter_map(|base| base.indexes.get(path)) {
            if Arc::ptr_eq(index, other) {
                return;
            }
            if index.declarations.len() != other.declarations.len()
                || tried.contains(&Arc::as_ptr(other))
            {
                continue;
            }
            tried.push(Arc::as_ptr(other));
            let own = bytes.get_or_insert_with(|| index.cache_bytes());
            if own.is_some() && *own == other.cache_bytes() {
                *index = other.clone();
                return;
            }
        }
    }

    pub fn record(&mut self, cache: &mut crate::index::cache::IndexCache, key: u64) {
        let mut overlays = Vec::with_capacity(self.indexes.len());
        for (i, path) in self.paths.iter().enumerate() {
            if let Some(index) = self.indexes.get_mut(path) {
                let Some(id) = cache.record_overlay(path, index) else {
                    return;
                };
                overlays.push((i, id));
            }
        }
        cache.write(key & !1, &(key, &*self, overlays));
    }

    pub fn restore(
        cache: &mut crate::index::cache::IndexCache,
        key: u64,
        files: &[(&str, &Index)],
        target: &crate::target::Target,
        order: &[usize],
    ) -> Option<Self> {
        let (saved, mut live, overlays): (u64, Self, Vec<(usize, u64)>) =
            crate::types::Interner::default().with_cache_paths(|| cache.read(key & !1))?;
        if saved != key {
            return None;
        }
        live.target = target.clone();
        if !live.matches(files, target) || live.order != order || live.effects.len() != files.len()
        {
            return None;
        }
        for (i, id) in overlays {
            let path = live.paths.get(i)?;
            live.indexes
                .insert(path.clone(), cache.restore_overlay(id)?);
        }
        Some(live)
    }

    fn reflections(&self) -> impl Iterator<Item = &(HashSet<String>, Site)> {
        self.order
            .iter()
            .flat_map(|&i| &self.effects[i].reflections)
    }

    pub fn complete_for(&self, owner: &str) -> bool {
        !self.incomplete
            && effects::complete(&self.open_owners, owner)
            && self
                .source_gaps
                .values()
                .all(|gaps| effects::complete(gaps, owner))
    }

    // An incomplete call isn't expanded. Track its diagnostic effects by
    // source so repairing one file cannot close an owner opened elsewhere.
    fn update_gaps(&mut self, uri: &str, index: &Index) {
        if index.incomplete_sites.is_empty() {
            self.source_gaps.remove(uri);
        } else {
            self.source_gaps.insert(
                uri.to_owned(),
                index.incomplete_sites.iter().cloned().collect(),
            );
        }
    }

    // Source positions may move without changing what a macro observes.
    // Keep the file order and generated declarations only while every
    // invocation still sees the same declarations in the same order.
    pub fn refresh(&mut self, uri: &str, old: &Index, next: &Index) -> bool {
        self.displaced(uri, old, next).is_none()
    }

    // An incompatible edit displaces the graph. During a replay, return an
    // empty graph instead of retaining a second copy for undo.
    pub fn displaced(&mut self, uri: &str, old: &Index, next: &Index) -> Option<Self> {
        let graph = self.replay.as_ref().map_or(&*self, |old| &old.graph);
        let file = graph.paths.iter().position(|path| path == uri)?;
        // This overlay has a different physical declaration numbering.
        if graph.effects[file].filtered {
            self.replay = None;
            return Some(std::mem::take(self));
        }
        // A field matters only if some expansion read its owner's members.
        let hidden = |d: &Declaration| {
            if d.kind == DeclarationKind::Method {
                // Parser recovery can temporarily drop ordinary methods. A
                // local type keeps this file registered for its owner even
                // when its last method disappears.
                let owner = d.owner();
                let name = d.qualified();
                return old.constants.contains_key(owner)
                    && next.constants.contains_key(owner)
                    && !graph.method_tables.contains(owner)
                    && !graph.effects[file].emitted_methods.contains(&name)
                    && graph
                        .effects
                        .iter()
                        .all(|e| !e.method_names.contains(&name));
            }
            graph.effects.iter().all(|e| {
                !e.incomplete
                    && !e.open_owners.contains(d.owner())
                    && !e.field_owners.contains(d.owner())
            })
        };
        let pairs = old.macro_declaration_pairs_with_docs(
            next,
            |i, a, b| {
                // Physical declarations are visible even to earlier files.
                let emitted = &graph.effects[file].emitted_methods;
                let old = a.qualified();
                if emitted.contains(&old)
                    || graph.effects.iter().any(|e| e.methods.contains(&(file, i)))
                {
                    return false;
                }
                if a.name == b.name {
                    return true;
                }
                let new = b.qualified();
                !emitted.contains(&new)
                    && graph
                        .effects
                        .iter()
                        .all(|e| !e.method_names.contains(&old) && !e.method_names.contains(&new))
            },
            hidden,
            |d| graph.type_docs.contains(&d.qualified()),
        );
        let same = pairs.is_some();
        let pairs = pairs.unwrap_or_default();
        // Adding or removing members shifts later declarations.
        let exact = same
            && old.declarations.len() == next.declarations.len()
            && pairs.iter().all(|&(i, j)| i == j);
        if self.replay.is_none() && same
            && let Some(anchors) = anchors(old, next, &self.macro_names, &self.location_macros, &pairs)
            // Hygienic names depend on the byte offset. Generated macro
            // definitions can also read the line of the outer invocation.
            && (!self.position_sensitive.contains(uri)
                || anchors.iter().all(|(&old, &(new, a, b))| {
                    old == new && a.start_line() == b.start_line()
                }))
        {
            if self.indexes.get_mut(uri).is_none_or(|overlay| {
                Arc::make_mut(overlay)
                    .refresh_source(next, &anchors, old.declarations.len(), &pairs)
                    .is_some()
            }) {
                if !exact {
                    // Method reads recorded by any expansion follow their
                    // declarations to the new positions.
                    let moved: HashMap<usize, usize> = pairs.iter().copied().collect();
                    for effects in &mut self.effects {
                        effects.methods = effects
                            .methods
                            .drain()
                            .map(|(f, i)| {
                                (
                                    f,
                                    if f == file {
                                        moved.get(&i).copied().unwrap_or(i)
                                    } else {
                                        i
                                    },
                                )
                            })
                            .collect();
                    }
                }
                if old.incomplete_sites != next.incomplete_sites {
                    self.update_gaps(uri, next);
                }
                return None;
            }
            // Rebasing may have consumed part of the overlay.
            *self = Self::default();
            return Some(Self::default());
        }
        // All physical declarations are registered before the first call.
        // Earlier files can read them (including macro definition lines), but
        // cannot see later generated declarations during ordinary expansion.
        if exact
            && graph.order.contains(&file)
            && same_definition_lines(old, next)
            && !graph.effects.iter().any(|file| file.filtered)
        {
            if let Some(old) = &mut self.replay {
                old.changed.insert(file);
            } else {
                self.replay = Some(Box::new(Replay {
                    graph: std::mem::take(self),
                    changed: HashSet::from([file]),
                }));
            }
            return Some(Self::default());
        }
        self.replay = None;
        Some(std::mem::take(self))
    }

    /// A displaced graph can supply a replay, but cannot answer queries yet.
    pub fn pending_replay(&self) -> bool {
        self.replay.is_some()
    }

    /// Files in the require order used by the owner table, including files
    /// that have no generated declarations of their own.
    pub fn paths(&self) -> impl ExactSizeIterator<Item = &str> {
        self.paths.iter().map(String::as_str)
    }

    pub fn file_count(&self) -> usize {
        self.paths.len()
    }

    pub fn contains_file(&self, uri: &str) -> bool {
        self.paths().any(|path| path == uri)
    }

    pub fn matches(&self, files: &[(&str, &Index)], target: &crate::target::Target) -> bool {
        self.target == *target && self.paths().eq(files.iter().map(|f| f.0))
    }

    pub fn get(&self, uri: &str) -> Option<(&str, &Index)> {
        self.indexes
            .get_key_value(uri)
            .map(|(path, index)| (path.as_str(), index.as_ref()))
    }

    #[cfg(test)]
    pub(crate) fn collect(files: &[(&str, &Index)], target: &crate::target::Target) -> Self {
        Self::collect_with(files, target, None, (0..files.len()).rev().collect())
    }

    pub fn collect_with(
        files: &[(&str, &Index)],
        target: &crate::target::Target,
        inputs: Option<super::Inputs<'_>>,
        order: Vec<usize>,
    ) -> Self {
        Self::default().recollect_with(files, target, inputs, order)
    }

    pub fn recollect_with(
        mut self,
        files: &[(&str, &Index)],
        target: &crate::target::Target,
        inputs: Option<super::Inputs<'_>>,
        order: Vec<usize>,
    ) -> Self {
        self.try_recollect_with(files, target, inputs, order, &|| false)
            .expect("uninterruptible collection")
    }

    // A partially populated owner table must never escape to later queries.
    pub fn try_recollect_with(
        &mut self,
        files: &[(&str, &Index)],
        target: &crate::target::Target,
        inputs: Option<super::Inputs<'_>>,
        order: Vec<usize>,
        cancelled: &dyn Fn() -> bool,
    ) -> Option<Self> {
        self.try_recollect_cached(files, target, inputs, order, cancelled, None)
    }

    pub fn try_recollect_cached(
        &mut self,
        files: &[(&str, &Index)],
        target: &crate::target::Target,
        inputs: Option<super::Inputs<'_>>,
        order: Vec<usize>,
        cancelled: &dyn Fn() -> bool,
        mut fragments: Option<&mut Fragments>,
    ) -> Option<Self> {
        let mut conflicts = BTreeMap::new();
        let mut live = self.collect_pass(
            files,
            target,
            inputs,
            order,
            cancelled,
            (&mut conflicts, fragments.as_deref_mut()),
        )?;
        if conflicts.is_empty() {
            return Some(live);
        }
        // An earlier reflection or method_added hook may have observed a
        // provisional member. Rebuild once from corrected physical indexes
        // so those reads, handles and generated declarations agree.
        // Only the traversal order survives the correction. Release provisional
        // indexes and reflection tables before building their replacements.
        let order = std::mem::take(&mut live.order);
        drop(live);
        let corrected: BTreeMap<_, _> = conflicts
            .into_iter()
            .map(|(i, rejected)| (i, files[i].1.without_fallbacks(&rejected)))
            .collect();
        let mut sources = files.to_vec();
        for (&i, index) in &corrected {
            sources[i].1 = index;
        }
        let mut rebuilt = Self::default().collect_pass(
            &sources,
            target,
            inputs,
            order,
            cancelled,
            (&mut BTreeMap::new(), fragments),
        )?;
        for (i, index) in corrected {
            rebuilt.effects[i].filtered = true;
            rebuilt
                .indexes
                .entry(files[i].0.into())
                .or_insert_with(|| Arc::new(index));
        }
        Some(rebuilt)
    }

    fn collect_pass(
        &mut self,
        files: &[(&str, &Index)],
        target: &crate::target::Target,
        inputs: Option<super::Inputs<'_>>,
        order: Vec<usize>,
        cancelled: &dyn Fn() -> bool,
        (conflicts, mut fragments): (&mut BTreeMap<usize, HashSet<usize>>, Option<&mut Fragments>),
    ) -> Option<Self> {
        let mut replay = self
            .replay
            .as_deref()
            .filter(|old| old.graph.matches(files, target) && old.graph.order == order);
        let mut live = Self {
            effects: (0..files.len()).map(|_| FileEffects::default()).collect(),
            target: target.clone(),
            paths: files.iter().map(|f| f.0.to_owned()).collect(),
            ..Self::default()
        };
        for &i in &order {
            live.update_gaps(files[i].0, files[i].1);
        }
        let mut macros = Macros::default();
        let mut hooks = Macros::default();
        let owners = &mut live.owners;
        let mut overlays: Vec<Option<Index>> = (0..files.len()).map(|_| None).collect();
        let mut pending = Vec::new();
        let mut finished = Vec::new();
        let mut added = Vec::with_capacity(files.len());
        for (i, &(_, index)) in files.iter().enumerate() {
            if cancelled() {
                return None;
            }
            added.push(register(&mut macros, i, index, 0));
            owners.register(i, index, 0);
        }
        let mut sources = Vec::with_capacity(order.len());
        for &i in order.iter().rev() {
            sources.push((i, std::mem::take(&mut added[i])));
            let index = files[i].1;
            for site in index.sites.iter().rev().filter(|s| s.finished()) {
                live.effects[i].finished = true;
                finished.push(Work::source(i, site));
            }
        }
        // Remaining hooks come from the already expanded SDK.
        for cached in added {
            install(&mut hooks, cached);
        }
        // Reused files are read-only until the last cancellation point.
        // Leave their indexes and effects in the replay graph for a retry.
        let mut visible = std::borrow::Cow::Borrowed(files);
        let mut reused_files = Vec::new();
        let mut edited: Option<usize> = None;
        live.order = order;
        let mut parser = crate::parser();
        loop {
            // Schedule a file only after its dependencies had a chance to
            // install hooks. Keep finished hooks in their own final pass.
            while pending.is_empty()
                && let Some((i, added)) = sources.pop()
            {
                if cancelled() {
                    return None;
                }
                install(&mut hooks, added);
                let (uri, index) = files[i];
                // The previous file and all its nested invocations are done.
                // Resume reuse only when the next file sees the same declarations.
                if let Some(last) = edited.take()
                    && let Some(old) = &replay
                {
                    let (path, source) = files[last];
                    let before = old
                        .graph
                        .indexes
                        .get(path)
                        .map(Arc::as_ref)
                        .unwrap_or(source);
                    let after = overlays[last].as_ref().unwrap_or(source);
                    if old.graph.effects[last].finished
                        || live.effects[last].finished
                        || before
                            .macro_declaration_pairs_with_docs(
                                after,
                                |_, _, _| false,
                                |_| false,
                                |d| old.graph.type_docs.contains(&d.qualified()),
                            )
                            .is_none()
                        || !same_definition_lines(before, after)
                    {
                        replay = None;
                    }
                }
                // Finished hooks can observe every file. Replay them and the
                // files that generate them, even if their source did not change.
                if let Some(old) = replay
                    && old.changed.contains(&i)
                {
                    edited = Some(i);
                } else if let Some(old) = replay
                    && !old.graph.effects[i].finished
                {
                    let old = &old.graph;
                    reused_files.push(i);
                    if old.position_sensitive.contains(uri) {
                        live.position_sensitive.insert(uri.to_owned());
                    }
                    if let Some(saved) = old.indexes.get(uri) {
                        visible.to_mut()[i].1 = saved;
                        let from = index.declarations.len();
                        install(&mut hooks, register(&mut macros, i, saved, from));
                        owners.register(i, saved, from);
                    }
                    continue;
                }
                for site in index.sites.iter().rev().filter(|s| !s.finished()) {
                    pending.push(Work::source(i, site));
                }
                schedule(
                    &mut pending,
                    &hooks,
                    i,
                    index,
                    0,
                    &mut live.effects[i].incomplete,
                );
            }
            let Some(Work {
                file: i,
                job,
                mut trail,
                in_hook,
            }) = pending.pop().or_else(|| finished.pop())
            else {
                break;
            };
            if let Job::Site(site) = &job
                && site
                    .name
                    .as_ref()
                    .is_some_and(|name| !macros.contains_key(name))
            {
                continue;
            }
            if cancelled() {
                return None;
            }
            let file = &mut live.effects[i];
            let depth = trail.ancestors.len();
            if let Job::Site(site) = &job
                && !trail.enter(site)
            {
                file.incomplete = true;
                continue;
            }
            let (uri, original) = files[i];
            let view: Vec<_> = visible
                .iter()
                .zip(&overlays)
                .map(|(&(uri, index), overlay)| (uri, overlay.as_ref().unwrap_or(index)))
                .collect();
            let (owner, start, anchor, before) = match &job {
                Job::Site(site) => {
                    let before = if site.finished() {
                        usize::MAX
                    } else if site.name.as_deref() == Some("inherited") {
                        site.start + 1
                    } else {
                        site.start
                    };
                    (site.owner.as_str(), site.start, site.anchor, before)
                }
                Job::Added { method, .. } => {
                    let d = &view[i].1.declarations[*method];
                    (d.owner(), d.start, d.selection, d.start + 1)
                }
            };
            let ctx = Context {
                inputs: inputs.map(|view| view.at(uri)),
                owners: Some(owners),
                files: &view,
                uri,
                owner,
                target,
                before,
            };
            let tables = Tables {
                macros: &macros,
                hooks: &hooks,
            };
            let SiteExpansion {
                output,
                effects,
                reads,
            } = job.expand(i, &ctx, &mut parser, tables, depth);
            file.incomplete |= effects.unbounded;
            file.open_owners.extend(effects.open_owners);
            file.field_owners.extend(reads.fields.iter().cloned());
            // An edit can turn a failed or empty expansion into a successful one.
            file.methods.extend(reads.methods);
            file.method_names.extend(reads.method_names);
            live.method_tables.extend(reads.method_tables);
            live.type_docs.extend(reads.type_docs);
            let Some((source, origin)) = output else {
                continue;
            };
            if !reads.owners.is_empty() {
                let site = match &job {
                    Job::Site(site) => site.clone(),
                    Job::Added { hook, .. } => {
                        let candidate = &hooks[owner][*hook];
                        let Some(parsed) = candidate.parsed(&ctx, &mut parser) else {
                            file.incomplete = true;
                            continue;
                        };
                        Site {
                            fallback: 0..0,
                            owner: owner.to_owned(),
                            name: None,
                            hook: None,
                            start,
                            anchor,
                            origin: (0, 0),
                            code: parsed.text.as_str().into(),
                            nodoc: false,
                        }
                    }
                };
                file.reflections.push((reads.owners, site));
            }
            let fallback = match &job {
                Job::Site(site) if effects.rendered && depth == 0 && !site.fallback.is_empty() => {
                    Some(site.fallback.clone())
                }
                _ => None,
            };
            if source.trim().is_empty() {
                if let Some(ids) = fallback {
                    conflicts.entry(i).or_default().extend(ids);
                }
                continue;
            }
            if !trail.charge(source.len()) {
                file.incomplete = true;
                continue;
            }
            // A nested expansion can emit a line-sensitive macro or hook
            // even when the original site's code has no location reads.
            if source.contains("__microlite_macro_") || source.contains("__LINE__") {
                live.position_sensitive.insert(uri.into());
            }
            let local = !owner.is_empty() && !escapes_owner(&source);
            // Reusing a single file must not pin every discarded expansion
            // from that generation in a shared interner.
            let generated = overlays[i]
                .as_ref()
                .map(|index| index.paths.clone())
                .unwrap_or_default();
            let owner = owner.to_owned();
            // A provisional field may need the method body to confirm implicit
            // storage. All other fallback checks only consult declarations.
            let cache = fragments.as_deref_mut().filter(|_| {
                source.len() >= 4096
                    && fallback.as_ref().is_none_or(|ids| {
                        original.declarations[ids.clone()]
                            .iter()
                            .all(|d| d.kind != DeclarationKind::Field)
                    })
            });
            let (mut fragment, document) = if let Some(index) = cache
                .as_ref()
                .and_then(|c| c.get(&generated, &source, &owner))
            {
                (index, None)
            } else {
                let Some(rendered) =
                    Index::rendered_fragment(&generated, &mut parser, source, &owner)
                else {
                    if local {
                        file.open_owners.insert(owner);
                    } else {
                        file.incomplete = true;
                    }
                    continue;
                };
                let (index, doc) = rendered.into_parts();
                (index, Some(doc))
            };
            if let Some(ids) = fallback {
                for id in ids {
                    let d = &original.declarations[id];
                    if !fragment.confirms_fallback(d, document.as_ref()) {
                        conflicts.entry(i).or_default().insert(id);
                    } else if d.macro_origin == Some(crate::index::MacroOrigin::Provisional) {
                        let index = overlays[i].get_or_insert_with(|| original.overlay(&generated));
                        index.declarations[id].macro_origin = Some(crate::index::MacroOrigin::Live);
                    }
                }
            }
            if let (Some(cache), Some(doc)) = (cache, document) {
                cache.save(doc.text, &owner, &fragment);
            }
            if matches!(&job, Job::Site(site) if site.nodoc) {
                fragment.hide_in_completion();
            }
            file.open_owners
                .extend(fragment.incomplete_sites.iter().cloned());
            file.incomplete |= fragment.requires.iter().any(|path| {
                !original.requires.contains(path)
                    && !original
                        .project_requires
                        .values()
                        .any(|paths| paths.contains(path))
            });
            // A bare include/extend in an expansion belongs to the
            // enclosing declaration, which is outside the fragment.
            for site in &fragment.sites {
                if site.owner != owner || owner.is_empty() {
                    continue;
                }
                let (Some(module), Some(kind @ ("included" | "extended"))) =
                    (&site.hook, site.name.as_deref())
                else {
                    continue;
                };
                let index = overlays[i].get_or_insert_with(|| original.overlay(&generated));
                let Some(&id) = index.constants.get(&owner).and_then(|ids| ids.last()) else {
                    file.open_owners.insert(owner.to_owned());
                    continue;
                };
                let d = &mut index.declarations[id];
                d.add_mixin(module, kind == "extended");
            }
            let cost = size_of::<Work>() + trail.ancestors.len() * size_of::<u64>();
            if fragment.sites.is_empty() || trail.charge(cost.saturating_mul(fragment.sites.len()))
            {
                for mut nested in std::mem::take(&mut fragment.sites).into_iter().rev() {
                    nested.start = start;
                    nested.anchor = anchor;
                    let queue = if nested.finished() {
                        file.finished = true;
                        &mut finished
                    } else {
                        &mut pending
                    };
                    queue.push(Work {
                        file: i,
                        job: Job::Site(nested),
                        trail: trail.clone(),
                        in_hook,
                    });
                }
            } else if !fragment.sites.is_empty() {
                file.incomplete = true;
            }
            if fragment.declarations.is_empty() {
                continue;
            }
            let index = overlays[i].get_or_insert_with(|| original.overlay(&generated));
            // Merging can suppress a generated overload that matches a
            // physical one. Remember even the methods that disappear.
            file.emitted_methods.extend(
                fragment
                    .declarations
                    .iter()
                    .filter(|d| d.kind == DeclarationKind::Method)
                    .map(|d| d.qualified()),
            );
            let from = index.declarations.len();
            let end = match &job {
                Job::Site(site) if depth == 0 => start + site.code.len(),
                _ => start,
            };
            use crate::index::expansions::SourceMap;
            let map = origin.map_or(SourceMap::Invocation(anchor), SourceMap::Verbatim);
            if index.merge_fragment(fragment, start..end, &Default::default(), map) {
                install(&mut hooks, register(&mut macros, i, index, from));
                owners.register(i, index, from);
                if !in_hook {
                    schedule(&mut pending, &hooks, i, index, from, &mut file.incomplete);
                }
            }
        }
        if let Some(mut old) = self.replay.take()
            && old.graph.matches(files, target)
            && old.graph.order == live.order
        {
            live.location_macros = old.graph.location_macros;
            live.method_tables.extend(old.graph.method_tables);
            live.type_docs.extend(old.graph.type_docs);
            for i in reused_files {
                live.effects[i] = std::mem::take(&mut old.graph.effects[i]);
                if let Some(saved) = old.graph.indexes.remove(files[i].0) {
                    live.indexes.insert(files[i].0.to_owned(), saved);
                }
            }
        }
        for ((uri, _), overlay) in files.iter().zip(overlays) {
            if let Some(index) = overlay {
                live.indexes.insert((*uri).into(), Arc::new(index));
            }
        }
        live.method_tables.extend(hooks.into_keys());
        for effects in &live.effects {
            live.incomplete |= effects.incomplete;
            live.open_owners.extend(effects.open_owners.iter().cloned());
        }
        live.location_macros
            .retain(|name| macros.contains_key(name));
        for (name, candidates) in macros {
            if candidates.iter().any(|c| {
                c.template.get().is_some_and(|d| {
                    super::value::observes_location(&d.text)
                        || d.text.contains("__LINE__")
                        || d.text.contains("__END_LINE__")
                })
            }) {
                live.location_macros.insert(name.clone());
            }
            live.macro_names.insert(name);
        }
        Some(live)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::target::DEFAULT_TARGET;

    fn index(text: &str) -> Index {
        Index::collect(&Document::new(&mut crate::parser(), text.into(), 0))
    }

    fn collect(index: &Index) -> Live {
        Live::collect(&[("source", index)], &DEFAULT_TARGET)
    }

    #[test]
    fn no_expansion_and_an_unknown_expansion_have_different_coverage() {
        let normal = index(
            r#"module Hook
  macro included
    def installed; end
  end
end
module Other
end
class Item
  include Other
  {% if false %}{{read_file("never")}}{% end %}
  def existing; end
end"#,
        );
        assert!(collect(&normal).complete_for("Item"));
        let before = index(
            r#"class Item
  macro add
    def {{read_file("word").strip.id}}; end
  end
  add
end"#,
        );
        let mut live = collect(&before);
        assert!(!live.complete_for("Item"));
        assert!(!live.refresh("source", &before, &normal));

        let after = index(
            r#"class Item
  macro add
    def {{:valid.id}}; end
  end
  add
end"#,
        );
        assert!(collect(&after).complete_for("Item"));
    }

    #[test]
    fn an_unbounded_hook_keeps_its_siblings_output_and_discards_its_own() {
        let live = collect(&index(
            r#"class Parent
  macro inherited
    def self.retained; end
  end
  macro inherited
    def self.discarded; end
    {{ read_file("unknown").id }}
  end
end
class Child < Parent; end"#,
        ));
        let (_, overlay) = live.get("source").unwrap();
        let generated = |name: &str| {
            overlay
                .declarations
                .iter()
                .any(|d| d.generated && d.owner() == "Child" && d.name == name)
        };
        assert!(generated("retained"));
        assert!(!generated("discarded"));
        assert!(!live.complete_for("Unrelated"));
    }

    #[test]
    fn empty_hook_output_still_remembers_the_declarations_it_consulted() {
        let main = index(
            r#"module Registry; end
class Item
  macro method_added(method)
    {% if Registry.has_constant?(:ACTIVE) %}
      def self.activated; end
    {% end %}
  end
  def trigger; end
end"#,
        );
        let live = collect(&main);
        assert!(live.get("source").is_none());
        assert!(live.complete_for("Item"));
        let optional = index("module Registry; ACTIVE = true; end");
        let possible = live
            .possible(
                &Live::default(),
                &[("source", &main)],
                &[("optional", &optional)],
            )
            .unwrap();
        assert!(!possible.complete_for("Item"));
        assert!(possible.complete_for("Unrelated"));
    }

    #[test]
    fn incomplete_declarations_propagate_only_as_far_as_their_effects() {
        let confined = index(
            r#"class Item
  {% if env("OPTION") %}def optional; end{% end %}
end"#,
        );
        let live = collect(&confined);
        assert!(!live.complete_for("Item"));
        assert!(!live.complete_for("Item::Nested"));
        assert!(live.complete_for("Other"));
        for body in [
            r#"{% if env("OPTION") %}class ::Other; def optional; end; end{% end %}"#,
            r#"{{ read_file("methods").id }}"#,
            r#"macro run_it; class ::Other; def {{read_file("word").id}}; end; end; end
            run_it"#,
        ] {
            let live = collect(&index(&format!("class Item\n{body}\nend")));
            assert!(!live.complete_for("Other"), "{body}");
        }
    }

    #[test]
    fn nested_unresolved_guards_can_have_a_closed_set_of_owners() {
        let program = index(
            r#"{% if true %}
  struct Always; end
  {% if env("VERSION") %}
    {% for t in [Int32, Int64] %}
      struct {{t.id}}; def added; end; end
    {% end %}
  {% else %}
    class Old; end
  {% end %}
{% end %}"#,
        );
        let live = collect(&program);
        for name in ["Int32", "Int64", "Old"] {
            assert!(!live.complete_for(name), "{name}");
        }
        assert!(live.complete_for("String"));
        assert!(live.complete_for("Always"));
        assert!(
            live.get("source")
                .unwrap()
                .1
                .constants
                .contains_key("Always")
        );
        let nested = index(
            r#"{% if env("ONE") %}
  {% if env("TWO") %}class Other; end{% end %}
{% end %}"#,
        );
        assert!(collect(&nested).complete_for("String"));
        assert!(!collect(&nested).complete_for("Other"));
    }

    #[test]
    fn a_macro_in_an_unresolved_guard_can_reopen_another_owner() {
        let program = index(
            r#"macro install
  class ::Other
    def optional; end
  end
end
class Item
  {% if read_file?("word.txt") %} install {% end %}
end"#,
        );
        assert!(!collect(&program).complete_for("Other"));
    }

    #[test]
    fn generated_imports_must_already_be_in_the_program() {
        let code = r#"macro extra
  require "./helper"
end
extra"#;
        let mut source = index(code);
        assert!(!collect(&source).complete_for("String"));
        source.requires.push("./helper".into());
        assert!(collect(&source).complete_for("String"));
    }

    #[test]
    fn recursion_fails_closed_but_finite_chains_do_not_have_a_depth_cutoff() {
        let recursive = index("macro first; second; end\nmacro second; first; end\nfirst");
        assert!(!collect(&recursive).complete_for("Item"));
        let mut source = String::from("macro step0; def arrived; end; end\n");
        for i in 1..=40 {
            source.push_str(&format!("macro step{i}; step{}; end\n", i - 1));
        }
        source.push_str("step40\n");
        let live = collect(&index(&source));
        assert!(live.complete_for("Item"));
        assert!(
            live.get("source")
                .unwrap()
                .1
                .declarations
                .iter()
                .any(|d| d.name == "arrived")
        );
    }

    #[test]
    fn a_busy_dependency_cannot_starve_later_source_macros() {
        let before = index(&"{% if true %}  {% end %}\n".repeat(5000));
        assert!(before.sites.len() == 5000);
        let after = index(
            r#"class Report
  FIELDS = [:title]
  {% for key in FIELDS %}
    def {{ key.id }} : String; ""; end
  {% end %}
end"#,
        );
        let files = [("app", &after), ("dependency", &before)];
        let live = Live::collect(&files, &DEFAULT_TARGET);
        assert!(live.complete_for("Report"));
        assert!(live.get("app").is_some_and(|(_, i)| {
            i.declarations
                .iter()
                .any(|d| d.name == "title" && d.generated)
        }));
    }

    #[test]
    fn generated_restrictions_live_only_as_long_as_the_overlay() {
        let original = index("macro emit\n  def id(x : Array(Transient)); x; end\nend\nemit");
        let mut live = collect(&original);
        let generated = |live: &Live| {
            let (_, overlay) = live.get("source").unwrap();
            assert!(overlay.paths.lookup("Transient").is_some());
            assert_eq!(original.paths.lookup("Transient"), None);
            overlay.paths.release_probe()
        };
        let released = generated(&live);
        assert!(live.refresh("source", &original, &original));
        assert!(released());
        let released = generated(&live);
        drop(live);
        assert!(released());
    }

    #[test]
    fn relocated_macro_and_hook_ranges_match_a_fresh_expansion() {
        let source = r#"macro emit(n)
  def self.{{n.id}}; end
end
class Example
  {% unless flag?(:disabled) %}def self.verbatim; end{% end %}
  {% unless flag?(:disabled) %}
    def self.multiline; end
  {% end %}
  emit :normal
  macro method_added(m)
    def self.from_{{m.name}}; end
  end
  def hello; 1; end
end"#;
        let indented = source
            .replace("  {% unless", "    \"🔍\"; {% unless")
            .replace("  emit :normal", "\n  \"🪴\"; emit :normal")
            .replace("  def hello; 1", "\n    def hello; \"hi\"");
        let old = index(source);
        let next = index(&indented);
        let snapshot = |live: &Live| {
            let (_, index) = live.get("source").unwrap();
            index
                .declarations
                .iter()
                .map(|d| (d.name.clone(), d.start, d.selection, d.range, d.ty.clone()))
                .collect::<Vec<_>>()
        };
        let mut live = collect(&old);
        let original = snapshot(&live);
        for name in ["verbatim", "multiline", "normal", "from_hello"] {
            assert!(original.iter().any(|d| d.0 == name), "{name}");
        }
        assert!(live.refresh("source", &old, &next));
        assert_eq!(snapshot(&live), snapshot(&collect(&next)));
        assert!(live.refresh("source", &next, &old));
        assert_eq!(snapshot(&live), original);
    }

    #[test]
    fn incomplete_calls_keep_adjacent_macro_scopes_and_ranges() {
        for (body, deleted) in [
            ("self.visit do\n      item = 1\n    end", "visit do"),
            ("yield build(self.name)", "name)"),
            ("items[self.offset]", "offset]"),
        ] {
            let source = format!(
                "class A\n  def test(&block)\n    {body}\n  end\n  def after; end\n  {{% if true %}}def mine; end{{% end %}}\nend\n"
            );
            let mut parser = crate::parser();
            let mut doc = Document::new(&mut parser, source.clone(), 1);
            let old = Index::collect(&doc);
            let mut live = collect(&old);
            let editing = source.replace(deleted, "");
            doc.change(&mut parser, editing.clone(), 2);
            let next = Index::collect(&doc);
            assert_eq!(
                doc.recovered_dots,
                [editing.find("self.").unwrap() + 4],
                "{body}"
            );
            assert_eq!(
                doc.tree.root_node().to_sexp(),
                Document::new(&mut parser, editing.clone(), 2)
                    .tree
                    .root_node()
                    .to_sexp()
            );
            assert!(live.refresh("source", &old, &next), "{body}");
            let generated = |live: &Live| {
                live.get("source")
                    .unwrap()
                    .1
                    .declarations
                    .iter()
                    .find(|d| d.owner() == "A" && d.name == "mine")
                    .unwrap()
                    .selection
            };
            assert_eq!(generated(&live), generated(&collect(&index(&editing))));
            doc.change(&mut parser, source.clone(), 3);
            assert!(doc.recovered_dots.is_empty());
            assert!(live.refresh("source", &next, &Index::collect(&doc)));
            assert!(!live.refresh("source", &old, &index(&editing.replace("mine", "other"))));
        }
    }

    fn generated(live: &Live, path: &str) -> Vec<String> {
        live.get(path)
            .into_iter()
            .flat_map(|(_, index)| &index.declarations)
            .filter(|d| d.generated)
            .map(|d| d.name.clone())
            .collect()
    }

    #[test]
    fn programs_share_identical_overlays_but_rebase_edits_independently() {
        use crate::index::cache::IndexCache;
        let source = " {% if true %}def installed; end{% end %}";
        let original = index(source);
        let shifted = index(&format!("\n{source}"));
        let different = index(" {% if true %}def different; end{% end %}");
        let mut a = collect(&original);
        let mut b = collect(&original);
        let mut c = collect(&different);
        let same = |a: &Live, b: &Live| Arc::ptr_eq(&a.indexes["source"], &b.indexes["source"]);
        b.share_with(&a);
        c.share_with(&a);
        assert!(same(&a, &b));
        assert!(!same(&a, &c));

        let mut cache = IndexCache::default();
        b = collect(&original);
        a.record(&mut cache, 2);
        b.record(&mut cache, 4);
        c.record(&mut cache, 6);
        assert!(same(&a, &b));
        assert!(!same(&a, &c));
        let mut cache = IndexCache::load(&cache.finish().unwrap());
        assert!(
            Live::restore(
                &mut cache,
                3,
                &[("source", &original)],
                &DEFAULT_TARGET,
                &[0]
            )
            .is_none()
        );
        let mut restore = |key, src: &Index| {
            Live::restore(&mut cache, key, &[("source", src)], &DEFAULT_TARGET, &[0]).unwrap()
        };
        let mut a = restore(2, &original);
        let b = restore(4, &original);
        let c = restore(6, &different);
        assert!(same(&a, &b));
        assert!(!same(&a, &c));
        assert_eq!(generated(&c, "source"), ["different"]);
        assert!(cache.finish().is_none());
        assert!(a.refresh("source", &original, &shifted));
        assert!(!same(&a, &b));
        let line = |live: &Live| {
            live.indexes["source"]
                .declarations
                .last()
                .unwrap()
                .range
                .start_line()
        };
        assert_eq!((line(&a), line(&b)), (1, 0));
    }

    #[test]
    fn unobserved_signature_edits_retain_expansions_and_rebase_the_edited_overlay() {
        let dep = index("{% if true %}def retained; end{% end %}");
        let source = |signature: &str| {
            index(&format!(
                "class Item\n  def read{signature}; end\n  {{% if true %}}def generated; end{{% end %}}\nend"
            ))
        };
        let snapshot = |live: &Live| {
            live.get("main")
                .unwrap()
                .1
                .declarations
                .iter()
                .map(|d| (d.signature.clone(), d.start, d.selection, d.range))
                .collect::<Vec<_>>()
        };
        let mut old = source("(item : String)");
        let mut live = Live::collect(&[("main", &old), ("dep", &dep)], &DEFAULT_TARGET);
        let retained = live.get("dep").unwrap().1.paths.clone();
        assert_eq!(generated(&live, "main"), ["generated"]);
        for signature in [
            "(item)",
            "(item : )",
            "(item : API:)",
            "(item : API::)",
            "(item : API::Record)",
            "(item : Array(Int32))",
            "(item, &block : Int32 ->)",
            "(other = nil)",
            "(other, *, count = 2) : Bool",
            "(\n    item : String,\n  ) : String?",
            "(item : String)",
        ] {
            let next = source(signature);
            assert!(live.refresh("main", &old, &next), "{signature}");
            let files = [("main", &next), ("dep", &dep)];
            assert!(live.matches(&files, &DEFAULT_TARGET));
            assert!(retained.shared_with(&live.get("dep").unwrap().1.paths));
            assert_eq!(
                snapshot(&live),
                snapshot(&Live::collect(&files, &DEFAULT_TARGET))
            );
            old = next;
        }
    }

    #[test]
    fn unobserved_method_changes_rebase_generated_members_and_keep_other_files() {
        let dep = index("{% if true %}def retained; end{% end %}");
        let source = |method: &str| {
            index(&format!(
                "class Item\n{method}\n  {{% if true %}}def generated; end{{% end %}}\nend"
            ))
        };
        let mut old = source("");
        let mut live = Live::collect(&[("main", &old), ("dep", &dep)], &DEFAULT_TARGET);
        let retained = live.get("dep").unwrap().1.paths.clone();
        let members = |graph: &Live| {
            graph
                .get("main")
                .unwrap()
                .1
                .declarations
                .iter()
                .map(|d| (d.qualified(), d.start, d.selection))
                .collect::<Vec<_>>()
        };
        for method in ["  def one; end", "  def one; end\n  def two; end", ""] {
            let next = source(method);
            assert!(live.refresh("main", &old, &next));
            assert!(retained.shared_with(&live.get("dep").unwrap().1.paths));
            let fresh = Live::collect(&[("main", &next), ("dep", &dep)], &DEFAULT_TARGET);
            assert_eq!(members(&live), members(&fresh));
            old = next;
        }
    }

    #[test]
    fn additions_and_removals_respect_method_lists_misses_hooks_and_collisions() {
        for observer in [
            "{% if @type.methods.empty? %}def empty; end{% end %}",
            "{% if @type.has_method?(:added) %}def seen; end{% end %}",
            "macro method_added(m)\n def installed; end\n end",
            "{% if true %}def added; end{% end %}",
        ] {
            let source = |method: &str| index(&format!("class Item\n{method}\n{observer}\nend"));
            let old = source("");
            let next = source("def added; end");
            assert!(!collect(&old).refresh("source", &old, &next), "{observer}");
            assert!(!collect(&next).refresh("source", &next, &old), "{observer}");
        }
    }

    #[test]
    fn unread_fields_keep_the_graph_and_move_recorded_method_reads() {
        // The consumer reads Item's last method and Other's fields.
        let consumer = index(
            "{% if Item.methods.last.args.size == 1 %}def single; end{% end %}\n\
             {% if Other.instance_vars.size == 1 %}def one_field; end{% end %}",
        );
        let source = |item: &str, write: &str, other: &str| {
            index(&format!(
                "class Item\n  def initialize; {item}; end\n  def write({write}); end\nend\n\
                 class Other\n  def initialize; {other}; end\nend"
            ))
        };
        let old = source("nil", "b", "nil");
        let mut live = Live::collect(&[("lib", &old), ("consumer", &consumer)], &DEFAULT_TARGET);
        assert_eq!(generated(&live, "consumer"), ["single"]);
        // No macro lists Item's fields. A new one, declared before `write`,
        // keeps the graph and matches a fresh expansion.
        let field = source("@cache = 1", "b", "nil");
        assert!(live.refresh("lib", &old, &field));
        let files = [("lib", &field), ("consumer", &consumer)];
        assert!(live.matches(&files, &DEFAULT_TARGET));
        assert_eq!(generated(&live, "consumer"), ["single"]);
        // The read of `write` moved with it, so its arity still matters.
        let arity = source("@cache = 1", "b, c", "nil");
        assert!(!live.refresh("lib", &field, &arity));
        // A macro lists Other's fields, so a new one rebuilds the graph.
        let mut live = Live::collect(&files, &DEFAULT_TARGET);
        assert!(!live.refresh("lib", &field, &source("@cache = 1", "b", "@count = 1")));
        let counted = source("@cache = 1", "b", "@count = 1");
        let live = Live::collect(
            &[("lib", &counted), ("consumer", &consumer)],
            &DEFAULT_TARGET,
        );
        assert_eq!(generated(&live, "consumer"), ["single", "one_field"]);
    }

    #[test]
    fn reflection_tracks_only_the_method_actually_inspected_in_either_file_order() {
        let consumer = index("{% if Item.methods.first.args.size == 1 %}def single; end{% end %}");
        let source = |a: &str, b: &str| {
            index(&format!(
                "class Item\n  def read({a}); end\n  def read({b}); end\nend"
            ))
        };
        let old = source("a", "b : String");
        let unrelated = source("a", "b : Int32");
        let edited = source("a, c", "b : Int32");
        for order in [vec![0, 1], vec![1, 0]] {
            let files = [("lib", &old), ("consumer", &consumer)];
            let mut live =
                Live::default().recollect_with(&files, &DEFAULT_TARGET, None, order.clone());
            assert_eq!(generated(&live, "consumer"), ["single"]);
            assert!(live.refresh("lib", &old, &unrelated));
            assert!(!live.refresh("lib", &unrelated, &edited));
            let files = [("lib", &edited), ("consumer", &consumer)];
            let mut live = live.recollect_with(&files, &DEFAULT_TARGET, None, order);
            assert!(generated(&live, "consumer").is_empty());
            assert!(!live.refresh("lib", &edited, &unrelated));
        }
    }

    #[test]
    fn replay_keeps_signature_reads_only_while_the_consumer_is_reused() {
        let original = index("class Item; def read : Int32; 1; end; end");
        let edited = index("class Item; def read : String; \"s\"; end; end");
        let consumer = index(
            "{% if Item.methods.first.return_type.stringify == \"Int32\" %}def numeric; end{% end %}",
        );
        let unrelated = index("{% if true %}def ready; end{% end %}");
        let changed = index("{% if false %}def ready; end{% end %}");
        let files = [("main", &unrelated), ("dep", &consumer), ("lib", &original)];
        let mut live = Live::collect(&files, &DEFAULT_TARGET);
        assert_eq!(generated(&live, "dep"), ["numeric"]);
        assert!(!live.refresh("main", &unrelated, &changed));
        let files = [("main", &changed), ("dep", &consumer), ("lib", &original)];
        let mut live = live.recollect_with(&files, &DEFAULT_TARGET, None, vec![2, 1, 0]);
        assert!(!live.refresh("lib", &original, &edited));
        let files = [("main", &changed), ("dep", &consumer), ("lib", &edited)];
        let mut live = live.recollect_with(&files, &DEFAULT_TARGET, None, vec![2, 1, 0]);
        assert!(generated(&live, "dep").is_empty());
        assert!(!live.refresh("dep", &consumer, &unrelated));
        let files = [("main", &changed), ("dep", &unrelated), ("lib", &edited)];
        let mut live = live.recollect_with(&files, &DEFAULT_TARGET, None, vec![2, 1, 0]);
        assert!(live.refresh("lib", &edited, &original));
    }

    #[test]
    fn method_hooks_and_failed_reflection_can_change_after_a_signature_edit() {
        for macro_code in [
            "macro method_added(m)\n    def arity_{{m.args.size}}; end\n  end",
            "macro finished\n    def arity_{{@type.methods.first.args.size}}; end\n  end",
            "macro finished\n    def first_{{@type.methods.first.args.first.name}}; end\n  end",
        ] {
            let source = |args: &str| {
                index(&format!(
                    "class Item\n  {macro_code}\n  def read({args}); end\nend"
                ))
            };
            let old = source("");
            let edited = source("value : Int32");
            let mut live = collect(&old);
            assert_ne!(
                generated(&live, "source"),
                generated(&collect(&edited), "source"),
                "{macro_code}"
            );
            assert!(!live.refresh("source", &old, &edited), "{macro_code}");
        }
    }

    #[test]
    fn a_generated_overload_can_appear_or_disappear_when_a_restriction_changes() {
        let source = |ty: &str| {
            index(&format!(
                "class Item\n  def read(x : {ty}); end\n  {{% if true %}}def read(x : Int32); end{{% end %}}\nend"
            ))
        };
        let duplicate = source("Int32");
        let distinct = source("String");
        let mut live = collect(&duplicate);
        assert!(generated(&live, "source").is_empty());
        assert!(!live.refresh("source", &duplicate, &distinct));
        let mut live = collect(&distinct);
        assert_eq!(generated(&live, "source"), ["read"]);
        assert!(!live.refresh("source", &distinct, &duplicate));
    }

    #[test]
    fn name_lookups_depend_on_hits_and_misses_but_ignore_argument_types() {
        for template in [
            "class Item\n  def NAME(x : Int32); end\n  {% if @type.has_method?(:emit) %}def visible; end{% end %}\nend",
            "macro emit\n  def visible; end\nend\nclass Item\n  def self.NAME(x : Int32); end\n  emit\nend",
        ] {
            let source = |name: &str| index(&template.replace("NAME", name));
            let unrelated = source("another");
            let hit = source("emit");
            let miss = source("other");
            let mut live = collect(&miss);
            assert!(live.refresh("source", &miss, &unrelated));
            let mut live = collect(&hit);
            let retyped = index(&template.replace("NAME", "emit").replace("Int32", "String"));
            assert!(live.refresh("source", &hit, &retyped));
            assert_ne!(
                generated(&live, "source"),
                generated(&collect(&miss), "source")
            );
            assert!(!live.refresh("source", &retyped, &miss));
            assert!(!collect(&miss).refresh("source", &miss, &hit));
        }
    }

    #[test]
    fn renames_can_create_and_remove_generated_overload_collisions() {
        let old = index("def old; end\n{% if true %}def installed; end{% end %}");
        let new = index("def installed; end\n{% if true %}def installed; end{% end %}");
        assert_eq!(generated(&collect(&old), "source"), ["installed"]);
        assert!(generated(&collect(&new), "source").is_empty());
        assert!(!collect(&old).refresh("source", &old, &new));
        assert!(!collect(&new).refresh("source", &new, &old));
    }

    #[test]
    fn block_acceptance_is_a_signature_read_even_when_the_block_is_implicit() {
        let check = "class Item\n  def process; nil; end\n  {% if @type.methods.first.accepts_block? %}def with_block; end{% end %}\nend";
        let old = index(check);
        for code in ["process; yield 1", "process(&block : Int32 ->); nil"] {
            let new = index(&check.replace("process; nil", code));
            assert_eq!(generated(&collect(&new), "source"), ["with_block"]);
            assert!(!collect(&old).refresh("source", &old, &new));
            assert!(!collect(&new).refresh("source", &new, &old));
        }
    }

    #[test]
    fn replacing_static_members_also_updates_reflection_and_later_edits() {
        let lib = index("class Device\n macro getter(name)\n def actual; true; end\n end\nend");
        let source = "class Device\n getter fake : String\n {% if @type.has_method?(:fake) %}def stale; end{% end %}\n def last; end\nend";
        let old = index(source);
        let next = index(&format!("\n{source}"));
        let mut live = Live::collect(&[("main", &old), ("lib", &lib)], &DEFAULT_TARGET);
        let check = |live: &Live, current: &Index| {
            let (_, overlay) = live.get("main").unwrap();
            assert_eq!(generated(live, "main"), ["actual"]);
            assert!(!overlay.fields.contains_key("Device"));
            assert!(overlay.declarations.iter().any(|d| d.name == "last"));
            assert!(current.declarations.iter().any(|d| d.name == "fake"));
        };
        check(&live, &old);
        assert!(!live.refresh("main", &old, &next));
        live = live.recollect_with(
            &[("main", &next), ("lib", &lib)],
            &DEFAULT_TARGET,
            None,
            vec![1, 0],
        );
        check(&live, &next);
    }

    #[test]
    fn edits_in_a_macro_block_reuse_dependencies_and_replay_later_reflection() {
        // The compiler's record CompilerConfig probe. The record and its
        // methods remain indexed while recovery drops the whole invocation.
        let lib = index(
            r#"macro record(name, property)
  struct {{name.id}}
    getter {{property.var.id}} : {{property.type}}
    def initialize(@{{property.var.id}} : {{property.type}}); end
    {{yield}}
    def copy_with; end
  end
end
{% if true %}def retained; end{% end %}"#,
        );
        let source = r#"record CompilerConfig, compiler : Compiler do
  def compile
    compiler.compile sources, output_filename
  end
end"#;
        let consumer =
            index("{% if CompilerConfig.has_method?(:copy_with) %}def copied; end{% end %}");
        let mut old = index(source);
        let mut live = Live::collect(
            &[("main", &consumer), ("record", &old), ("lib", &lib)],
            &DEFAULT_TARGET,
        );
        assert_eq!(generated(&live, "main"), ["copied"]);
        let retained = live.get("lib").unwrap().1.paths.clone();
        for edit in [
            "compiler.",
            "compiler.compil",
            "compiler.compile",
            "compiler.",
            "compiler.finish",
        ] {
            let next = index(&source.replace("compiler.compile sources, output_filename", edit));
            let files = [("main", &consumer), ("record", &next), ("lib", &lib)];
            let retired = live.get("record").map(|(_, i)| i.paths.release_probe());
            assert!(!live.refresh("record", &old, &next));
            assert!(live.get("lib").is_none());
            let checks = std::cell::Cell::new(0);
            assert!(
                live.try_recollect_with(&files, &DEFAULT_TARGET, None, vec![2, 1, 0], &|| {
                    checks.set(checks.get() + 1);
                    checks.get() == 5
                })
                .is_none()
            );
            assert!(live.get("lib").is_none());
            live = live.recollect_with(&files, &DEFAULT_TARGET, None, vec![2, 1, 0]);
            assert!(
                retained.shared_with(&live.get("lib").unwrap().1.paths),
                "{edit}"
            );
            assert!(retired.is_none_or(|released| released()));
            let fresh = Live::collect(&files, &DEFAULT_TARGET);
            for path in ["lib", "record", "main"] {
                assert_eq!(
                    generated(&live, path),
                    generated(&fresh, path),
                    "{edit} {path}"
                );
            }
            assert_eq!(
                generated(&live, "main").contains(&"copied".into()),
                !edit.ends_with('.')
            );
            assert_eq!(live.complete_for("CompilerConfig"), !edit.ends_with('.'));
            old = next;
        }
    }

    #[test]
    fn replays_reinstall_generated_macros_and_hooks_and_retire_old_errors() {
        let lib = index(
            r#"macro install
  macro expose(name)
    def \{{name.id}}; end
  end
end
install
class A
  macro method_added(m)
    def self.saw_{{m.name}}; end
  end
end
class Other
  {% if env("UNKNOWN") %}def uncertain; end{% end %}
end"#,
        );
        let old = index("class A\n  {% if env(\"FLAG\") %}def fallback; end{% end %}\nend");
        let next = index("class A\n  expose :replacement\nend");
        let mut live = Live::collect(&[("main", &old), ("lib", &lib)], &DEFAULT_TARGET);
        assert!(!live.complete_for("A"));
        assert!(!live.refresh("main", &old, &next));
        let files = [("main", &next), ("lib", &lib)];
        let live = live.recollect_with(&files, &DEFAULT_TARGET, None, vec![1, 0]);
        assert_eq!(generated(&live, "main"), ["replacement", "saw_replacement"]);
        assert_eq!(
            generated(&live, "main"),
            generated(&Live::collect(&files, &DEFAULT_TARGET), "main")
        );
        assert!(live.complete_for("A"));
        assert!(!live.complete_for("Other"));
    }

    #[test]
    fn finished_hooks_even_in_earlier_files_see_the_replayed_suffix() {
        let lib = index("{% if true %}def retained; end{% end %}");
        let hook = index(
            r#"class Item
  macro finished
    {% if @type.has_method?(:added) %}def seen; end{% end %}
  end
end"#,
        );
        let old = index("class Item\n  {% if true %}def added; end{% end %}\nend");
        let next = index("class Item\n  {% if false %}def added; end{% end %}\nend");
        let mut live = Live::collect(
            &[("main", &old), ("lib", &lib), ("hook", &hook)],
            &DEFAULT_TARGET,
        );
        assert_eq!(generated(&live, "hook"), ["seen"]);
        let retained = live.get("lib").unwrap().1.paths.clone();
        assert!(!live.refresh("main", &old, &next));
        let files = [("main", &next), ("lib", &lib), ("hook", &hook)];
        let live = live.recollect_with(&files, &DEFAULT_TARGET, None, vec![2, 1, 0]);
        assert!(retained.shared_with(&live.get("lib").unwrap().1.paths));
        assert!(generated(&live, "hook").is_empty());
    }

    #[test]
    fn generated_finished_hooks_see_the_new_suffix_without_rerunning_the_files_between() {
        let hook = index(
            r#"class Item
  macro install
    macro finished
      def seen_\{{ @type.methods.size }}; end
    end
  end
  install
end"#,
        );
        let middle = index(
            "{% if Item.has_method?(:seen_1) %}def premature; end{% else %}def retained; end{% end %}",
        );
        let old = index("class Item\n  {% if true %}def added; end{% end %}\nend");
        let next = index("class Item\n  {% if false %}def added; end{% end %}\nend");
        let mut live = Live::collect(
            &[("main", &old), ("middle", &middle), ("hook", &hook)],
            &DEFAULT_TARGET,
        );
        assert_eq!(generated(&live, "hook"), ["finished", "seen_1"]);
        assert_eq!(generated(&live, "middle"), ["retained"]);
        let retained = live.get("middle").unwrap().1.paths.clone();
        assert!(!live.refresh("main", &old, &next));
        let files = [("main", &next), ("middle", &middle), ("hook", &hook)];
        let live = live.recollect_with(&files, &DEFAULT_TARGET, None, vec![2, 1, 0]);
        let fresh = Live::collect(&files, &DEFAULT_TARGET);
        assert!(retained.shared_with(&live.get("middle").unwrap().1.paths));
        assert_eq!(generated(&live, "hook"), ["finished", "seen_0"]);
        for path in ["main", "middle", "hook"] {
            assert_eq!(generated(&live, path), generated(&fresh, path));
        }
    }

    #[test]
    fn unchanged_generated_signatures_keep_later_invocations_but_use_the_new_body() {
        let old = index("{% if true %}def result; return 1; end{% end %}");
        let next = index(r#"{% if true %}def result; return "ok"; end{% end %}"#);
        let consumer = index("{% if true %}def stable; end{% end %}");
        let mut live = Live::collect(&[("main", &consumer), ("dep", &old)], &DEFAULT_TARGET);
        let retained = live.get("main").unwrap().1.paths.clone();
        assert!(!live.refresh("dep", &old, &next));
        let files = [("main", &consumer), ("dep", &next)];
        let live = live.recollect_with(&files, &DEFAULT_TARGET, None, vec![1, 0]);
        assert!(retained.shared_with(&live.get("main").unwrap().1.paths));
        let fresh = Live::collect(&files, &DEFAULT_TARGET);
        let result = |live: &Live| live.get("dep").unwrap().1.declarations[0].ty.clone();
        assert!(result(&fresh).is_some());
        assert_eq!(result(&live), result(&fresh));
    }

    #[test]
    fn a_generated_macro_with_the_same_name_can_change_its_output() {
        let old = index("{% if true %}macro expose; def original; end; end{% end %}");
        let next = index("{% if true %}macro expose; def updated; end; end{% end %}");
        let consumer = index("expose");
        let mut live = Live::collect(&[("main", &consumer), ("dep", &old)], &DEFAULT_TARGET);
        assert_eq!(generated(&live, "main"), ["original"]);
        assert!(!live.refresh("dep", &old, &next));
        let files = [("main", &consumer), ("dep", &next)];
        let live = live.recollect_with(&files, &DEFAULT_TARGET, None, vec![1, 0]);
        assert_eq!(generated(&live, "main"), ["updated"]);
    }

    #[test]
    fn queued_edits_replay_from_the_earliest_change_and_recheck_order() {
        let lib = index("{% if true %}def retained; end{% end %}");
        let old = index("{% if true %}def added; end{% end %}");
        let next = index("{% if false %}def added; end{% end %}");
        for order in [vec![2, 1, 0], vec![1, 2, 0]] {
            let mut live = Live::collect(
                &[("main", &old), ("dep", &old), ("lib", &lib)],
                &DEFAULT_TARGET,
            );
            let retained = live.get("lib").unwrap().1.paths.clone();
            assert!(!live.refresh("main", &old, &next));
            assert!(!live.refresh("dep", &old, &next));
            let files = [("main", &next), ("dep", &next), ("lib", &lib)];
            let same_order = order[0] == 2;
            let live = live.recollect_with(&files, &DEFAULT_TARGET, None, order);
            assert_eq!(
                retained.shared_with(&live.get("lib").unwrap().1.paths),
                same_order
            );
            assert!(generated(&live, "dep").is_empty());
            assert!(generated(&live, "main").is_empty());
        }
    }

    #[test]
    fn source_dependencies_and_intervening_edits_discard_the_prefix() {
        let lib = index("{% if Registry.has_constant?(:ACTIVE) %}def active; end{% end %}");
        let old = index("module Registry; ACTIVE = true; end\n{% if true %}def yes; end{% end %}");
        let edited =
            index("module Registry; ACTIVE = true; end\n{% if false %}def yes; end{% end %}");
        let changed = index("module Registry; end\n{% if false %}def yes; end{% end %}");
        for intermediate in [false, true] {
            let mut live = Live::collect(&[("main", &old), ("lib", &lib)], &DEFAULT_TARGET);
            assert_eq!(generated(&live, "lib"), ["active"]);
            if intermediate {
                assert!(!live.refresh("main", &old, &edited));
                live.refresh("main", &edited, &changed);
            } else {
                assert!(!live.refresh("main", &old, &changed));
            }
            let files = [("main", &changed), ("lib", &lib)];
            let live = live.recollect_with(&files, &DEFAULT_TARGET, None, vec![1, 0]);
            assert!(generated(&live, "lib").is_empty());
        }
    }

    #[test]
    fn inherited_hooks_survive_recovery_inside_method_bodies() {
        for kind in ["class", "struct"] {
            let source = format!(
                "abstract {kind} Base\n  macro inherited\n    def self.installed; end\n  end\nend\n\
                 {kind} Child < Base\n  def run\n    value\n  end\nend"
            );
            let mut parser = crate::parser();
            let mut doc = Document::new(&mut parser, source.clone(), 1);
            let mut old = Index::collect(&doc);
            let mut live = collect(&old);
            let generated = |graph: &Live| {
                graph
                    .get("source")
                    .unwrap()
                    .1
                    .declarations
                    .iter()
                    .find(|d| d.generated && d.owner() == "Child" && d.name == "installed")
                    .unwrap()
                    .selection
            };
            let anchor = generated(&live);
            for (version, edit) in ["value.", "value.f", "value.", "value"].iter().enumerate() {
                let text = source.replace("value", edit);
                doc.change(&mut parser, text.clone(), version as i64 + 2);
                let next = Index::collect(&doc);
                assert_eq!(next.incomplete, edit.ends_with('.'));
                assert!(live.refresh("source", &old, &next), "{kind} {edit}");
                assert!(live.complete_for("Child"));
                assert_eq!(generated(&live), anchor);
                assert_eq!(generated(&collect(&index(&text))), anchor);
                old = next;
            }
        }
    }

    #[test]
    fn editing_the_superclass_still_invalidates_inherited_hooks() {
        let source = "class Base\n  macro inherited\n    def self.installed; end\n  end\nend\n\
                      class Child < Base\n  def run; end\nend";
        let old = index(source);
        for parent in ["Other", "Base."] {
            let next = index(&source.replace("< Base", &format!("< {parent}")));
            let mut live = collect(&old);
            assert!(live.get("source").is_some());
            assert!(!live.refresh("source", &old, &next));
            assert!(collect(&next).get("source").is_none(), "{parent}");
        }
    }

    #[test]
    fn incomplete_runtime_calls_refresh_coverage_without_replaying_macros() {
        let before = index("App::Command.run\n");
        let after = index("App::Command.\n");
        let mut live = Live::collect(&[("a", &before), ("b", &before)], &DEFAULT_TARGET);
        assert!(live.complete_for("Other"));
        for file in ["a", "b"] {
            assert!(live.refresh(file, &before, &after));
            assert!(!live.complete_for("Other"));
        }
        assert!(live.refresh("a", &after, &before));
        assert!(!live.complete_for("Other"));
        assert!(live.refresh("b", &after, &before));
        assert!(live.complete_for("Other"));
    }

    #[test]
    fn losing_an_active_macro_still_invalidates_expansion() {
        let before = index("macro emit(x)\n  def generated; end\nend\nemit(App.run)\n");
        let after = index("macro emit(x)\n  def generated; end\nend\nemit(App.)\n");
        let mut live = collect(&before);
        assert!(live.get("source").is_some());
        assert!(!live.refresh("source", &before, &after));
    }

    #[test]
    fn runtime_calls_and_unobserved_block_edits_do_not_force_expansion() {
        let before = index("def visit(&block : Int32 ->); yield 1; end\nApp.run");
        let after = index("def visit(&block : Int32 ->); nil; end");
        assert_ne!(before.sites.len(), after.sites.len());
        assert!(collect(&before).refresh("source", &before, &after));

        let before = index("def visit; yield 1; end");
        let after = index("def visit; nil; end");
        assert!(collect(&before).refresh("source", &before, &after));
    }

    #[test]
    fn generated_macro_names_still_invalidate_when_their_calls_change() {
        let source = r#"macro install
  macro tag
    def self.tagged; end
  end
end
class Example
  install
  tag
end"#;
        let before = index(source);
        let after = index(&source.replace("  tag\n", "  run\n"));
        let mut live = collect(&before);
        assert!(
            live.get("source")
                .unwrap()
                .1
                .declarations
                .iter()
                .any(|d| d.name == "tagged")
        );
        assert!(!live.refresh("source", &before, &after));
        assert!(!collect(&after).refresh("source", &after, &before));
    }

    #[test]
    fn body_edits_beyond_hygienic_invocations_can_reuse_the_overlay() {
        let source = "macro emit\n def self.show(%name); end\nend\nemit\ndef test; take(1); end";
        let old = index(source);
        let mut live = collect(&old);
        assert!(live.position_sensitive.contains("source"));
        let next = index(&source.replace("take(1)", "take(\"bad\")"));
        assert!(live.refresh("source", &old, &next));
        let moved = index(&format!("\n{source}"));
        assert!(!live.refresh("source", &next, &moved));
    }

    #[test]
    fn moved_hygienic_names_and_zero_offset_invocations_are_reexpanded() {
        for source in [
            "macro emit\n def self.show(%name); end\nend\nemit",
            "{% if true %}def self.inline; end{% end %}",
        ] {
            let old = index(source);
            let mut live = collect(&old);
            let next = index(&format!("\n{source}"));
            assert!(!live.refresh("source", &old, &next), "{source}");
        }
    }

    #[test]
    fn unobserved_type_docs_refresh_the_source_and_rebase_generated_declarations() {
        let source = "module Example\n  {% if true %}def made; end{% end %}\nend";
        let old = index(source);
        let next = index(&format!("# New docs\n{source}"));
        let mut live = collect(&old);
        assert!(live.refresh("source", &old, &next));
        let updated = live.get("source").unwrap().1;
        assert_eq!(
            updated.declarations[0].documentation.as_deref(),
            Some("New docs")
        );
        assert_eq!(updated.declarations.last().unwrap().range.start_line(), 2);
        assert!(live.refresh("source", &next, &old));
        assert!(!live.refresh("source", &old, &index(&format!("# :nodoc:\n{source}"))));
    }

    #[test]
    fn reading_even_an_empty_type_doc_invalidates_other_files_on_change() {
        let old = index("class Example; end");
        let next = index("# Updated\nclass Example; end");
        for accessor in ["doc", "doc_comment"] {
            let consumer = index(&format!(
                "{{% if Example.{accessor} != \"\" %}}def made; end{{% end %}}"
            ));
            for (before, after) in [(&old, &next), (&next, &old)] {
                let mut live =
                    Live::collect(&[("main", &consumer), ("dep", before)], &DEFAULT_TARGET);
                assert!(!live.refresh("dep", before, after), "{accessor}");
                assert!(!live.pending_replay());
            }
        }
    }

    #[test]
    fn replay_preserves_type_doc_reads_in_untouched_files() {
        let dep = index("class Example; end");
        let reader = index("{% if Example.doc == \"\" %}def empty; end{% end %}");
        let first = index("{% if true %}def old; end{% end %}");
        let next = index("{% if true %}def new; end{% end %}");
        let mut live = Live::collect(
            &[("main", &first), ("reader", &reader), ("dep", &dep)],
            &DEFAULT_TARGET,
        );
        assert!(!live.refresh("main", &first, &next));
        assert!(live.pending_replay());
        let files = [("main", &next), ("reader", &reader), ("dep", &dep)];
        let mut live = live.recollect_with(&files, &DEFAULT_TARGET, None, vec![2, 1, 0]);
        assert!(!live.refresh("dep", &dep, &index("# Added\nclass Example; end")));
    }

    #[test]
    fn changes_to_reflected_docs_or_order_invalidate_the_overlay() {
        let source = r#"class Example
  # Visible
  def item; end
  {% if @type.has_method?(:item) %}
    def generated; end
  {% end %}
end"#;
        let before = index(source);
        for updated in [
            source.replace("Visible", "Edited"),
            source
                .replace("  # Visible\n  def item; end\n", "")
                .replace("{% end %}", "{% end %}\n  # Visible\n  def item; end"),
        ] {
            let mut live = collect(&before);
            assert!(live.get("source").is_some());
            assert!(!live.refresh("source", &before, &index(&updated)));
            assert!(!live.matches(&[("source", &before)], &DEFAULT_TARGET));
        }
    }
}
