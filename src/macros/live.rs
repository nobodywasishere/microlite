//! Expand declaration-level macros against one reachable program. Only
//! files receiving new declarations need a second index. A fragment never
//! replaces source text or changes imports. Only verbatim guard arms
//! preserve their own declaration positions.
use super::{Context, Document, Index, MAX_SOURCE, Node, Value};
use crate::document::Span;
use std::collections::{BTreeMap, HashMap};

#[derive(Clone)]
pub(crate) struct Site {
    owner: String,
    name: Option<String>,
    hook: Option<String>,
    start: usize,
    anchor: Span,
    code: Box<str>,
}

impl Site {
    pub(crate) fn same_input(&self, other: &Self) -> bool {
        self.start == other.start
            && self.anchor == other.anchor
            && self.code == other.code
            && self.owner == other.owner
            && self.name == other.name
            && self.hook == other.hook
    }

    pub(crate) fn len(&self) -> usize {
        self.code.len()
    }

    pub(crate) fn collect(doc: &Document, node: Node, owner: &str) -> Option<Self> {
        let mut hook = None;
        let child;
        let mut owner = owner;
        let (anchor, name) = match node.kind() {
            "identifier" => (node, Some(doc.source(node))),
            "call" => {
                if node.child_by_field_name("receiver").is_some_and(|r| {
                    !matches!(r.kind(), "constant" | "self" | "generic_instance_type")
                }) {
                    return None;
                }
                let name = node.child_by_field_name("method")?;
                (name, Some(doc.source(name)))
            }
            "macro_if" | "macro_unless" | "macro_for" | "macro_begin" | "macro_expression" => {
                (node.child(0)?, None)
            }
            "class_def" | "struct_def" => {
                let parent = node.child_by_field_name("superclass")?;
                let name = node.child_by_field_name("name")?;
                let id = if name.kind() == "generic_type" {
                    name.named_child(0)?
                } else {
                    name
                };
                child = crate::index::qualify(owner, doc.source(id));
                owner = &child;
                hook = Some(doc.source(parent).into());
                (id, Some("inherited"))
            }
            "include" | "extend" => {
                let target = node.named_child(0)?;
                hook = Some(doc.source(target).into());
                (
                    target,
                    Some(if node.kind() == "include" {
                        "included"
                    } else {
                        "extended"
                    }),
                )
            }
            "macro_def" => {
                let id = node.child_by_field_name("name")?;
                if doc.source(id) != "finished" {
                    return None;
                }
                hook = Some(owner.to_owned());
                (id, Some("finished"))
            }
            _ => return None,
        };
        let checked = if hook.is_some() { anchor } else { node };
        if checked.has_error()
            || checked.is_missing()
            || checked.byte_range().len() > MAX_SOURCE
            || doc.code_end(checked.start_byte())? < checked.end_byte()
            || node
                .next_named_sibling()
                .is_some_and(|s| s.is_error() && s.start_position().row == node.end_position().row)
            || doc
                .recovered_dots
                .iter()
                .any(|&pos| (node.start_byte()..=node.end_byte()).contains(&pos))
        {
            return None;
        }
        let code = if hook.is_some() {
            name?
        } else {
            doc.source(node)
        };
        Some(Self {
            owner: owner.into(),
            name: name.map(Into::into),
            hook,
            start: node.start_byte(),
            anchor: doc.span(anchor),
            code: code.into(),
        })
    }

    fn finished(&self) -> bool {
        self.hook.is_some() && self.name.as_deref() == Some("finished")
    }

    fn expand(
        &self,
        ctx: &Context,
        parser: &mut tree_sitter::Parser,
        macros: &Macros,
        depth: u8,
    ) -> Option<(String, Option<Span>)> {
        let doc = Document::new(parser, self.code.to_string(), 0);
        let root = doc.tree.root_node();
        if root.has_error() || root.named_child_count() != 1 || !doc.recovered_dots.is_empty() {
            return None;
        }
        let call = root.named_child(0)?;
        let Some(name) = self.name.as_deref() else {
            let source = super::inline(ctx, &doc, call)?;
            // Nested expansions have already lost their original offsets.
            // Never project rewritten or interpolated text onto the source.
            let origin = if depth == 0 {
                ctx.target
                    .selected_arm(&doc, call)
                    .flatten()
                    .filter(|&arm| doc.source(arm) == source)
                    .map(|arm| doc.span(arm).shifted(self.anchor))
            } else {
                None
            };
            return Some((source, origin));
        };
        let candidates = macros.get(name)?;
        let mut owner = ctx.owner.to_owned();
        let mut explicit = false;
        let scopes = if let Some(target) = &self.hook {
            if name == "inherited" {
                // The hook runs on a new subclass and is inherited along
                // the superclass chain. Includes have their own hooks.
                let mut scopes = vec![ctx.type_name(target)?];
                while let Some(next) = ctx.superclass(scopes.last()?) {
                    if scopes.len() == 64 || scopes.contains(&next) {
                        return None;
                    }
                    scopes.push(next);
                }
                scopes
            } else if self.finished() {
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
                && ctx.reflect(&Value::Type(owner.clone()), "module?", &[])
                    == Some(Value::Bool(true))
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
                if d.owner != scope || explicit && d.private {
                    continue;
                }
                let same = ctx.files[candidate.file].0 == ctx.uri;
                if self.finished() {
                    if !same || d.start != self.start {
                        continue;
                    }
                } else if same && d.start >= self.start && !(d.generated && d.start == self.start) {
                    continue;
                }
                let template = d.macro_scope.as_ref()?.template.as_deref()?;
                let local = Context {
                    owner: &owner,
                    ..*ctx
                };
                let parsed = candidate
                    .template
                    .get_or_init(|| Document::new(parser, template.to_string(), 0));
                if let Some(text) = super::expand_parsed(&local, parsed, &doc, call) {
                    if self.hook.is_none() || self.finished() {
                        return Some((text, None));
                    }
                    if hooks.len() + text.len() >= MAX_SOURCE {
                        return None;
                    }
                    hooks.push_str(&text);
                    hooks.push('\n');
                } else if self.hook.is_none() && crate::parameters::accepts_call(&doc, call, d) {
                    // This macro matched but could not be evaluated. Trying
                    // another scope would invent a different expansion.
                    return None;
                }
            }
            if self.hook.is_none() && ctx.defines_class_method(&scope, name) {
                return None;
            }
        }
        (!hooks.is_empty()).then_some((hooks, None))
    }
}

impl Context<'_> {
    fn type_name(&self, name: &str) -> Option<String> {
        let Value::Type(name) = self.resolve(name)? else {
            return None;
        };
        Some(name.split('(').next()?.to_owned())
    }
}

struct Candidate {
    file: usize,
    index: usize,
    owner: String,
    template: std::cell::OnceCell<Document>,
}

type Macros = HashMap<String, Vec<Candidate>>;

fn register(macros: &mut Macros, file: usize, index: &Index, from: usize) {
    for (id, d) in index.declarations.iter().enumerate().skip(from) {
        if d.macro_scope.as_ref().is_some_and(|s| s.template.is_some()) {
            macros.entry(d.name.clone()).or_default().push(Candidate {
                file,
                index: id,
                owner: d.owner.clone(),
                template: Default::default(),
            });
        }
    }
}

#[derive(Default)]
pub(crate) struct Live {
    paths: Vec<String>,
    target: crate::project::Target,
    indexes: BTreeMap<String, Index>,
}

impl Live {
    // A method-body edit changes inference summaries and source positions,
    // but does not ordinarily change anything a declaration macro can read.
    pub(crate) fn refresh(&mut self, uri: &str, old: &Index, next: &Index) {
        if !self.paths.iter().any(|path| path == uri) {
            return;
        }
        if !old.same_macro_inputs(next) {
            *self = Self::default();
            return;
        }
        if let Some(overlay) = self.indexes.get_mut(uri) {
            overlay.refresh_source(next);
        }
    }

    pub(crate) fn matches(
        &self,
        files: &[(&str, &Index)],
        target: &crate::project::Target,
    ) -> bool {
        self.target == *target
            && self
                .paths
                .iter()
                .map(String::as_str)
                .eq(files.iter().map(|f| f.0))
    }

    pub(crate) fn get(&self, uri: &str) -> Option<(&str, &Index)> {
        self.indexes
            .get_key_value(uri)
            .map(|(path, index)| (path.as_str(), index))
    }

    pub(crate) fn collect(
        files: &[(&str, &Index)],
        target: &crate::project::Target,
        cached: Option<&str>,
    ) -> Self {
        let mut live = Self {
            target: target.clone(),
            paths: files.iter().map(|f| f.0.to_owned()).collect(),
            ..Self::default()
        };
        let mut macros = Macros::default();
        let mut owners = super::reflect::Owners::default();
        let mut overlays: Vec<Option<Index>> = (0..files.len()).map(|_| None).collect();
        let mut pending = Vec::new();
        let mut finished = Vec::new();
        for (i, &(uri, index)) in files.iter().enumerate() {
            register(&mut macros, i, index, 0);
            owners.register(i, index, 0);
            if cached.is_some_and(|root| uri.starts_with(root)) {
                continue;
            }
            for site in index.sites.iter().rev() {
                let queue = if site.finished() {
                    &mut finished
                } else {
                    &mut pending
                };
                queue.push((i, site.clone(), 0));
            }
        }
        let mut parser = crate::parser();
        let mut fuel = 4096;
        let mut bytes = 4 * 1024 * 1024;

        while let Some((i, site, depth)) = pending.pop().or_else(|| finished.pop()) {
            if site
                .name
                .as_ref()
                .is_some_and(|name| !macros.contains_key(name))
            {
                continue;
            }
            if fuel == 0 {
                break;
            }
            fuel -= 1;
            let (uri, original) = files[i];
            let view: Vec<_> = files
                .iter()
                .zip(&overlays)
                .map(|(&(uri, index), overlay)| (uri, overlay.as_ref().unwrap_or(index)))
                .collect();
            let ctx = Context {
                owners: Some(&owners),
                files: &view,
                uri,
                owner: &site.owner,
                target,
                before: if site.finished() {
                    usize::MAX
                } else if site.name.as_deref() == Some("inherited") {
                    site.start + 1
                } else {
                    site.start
                },
            };
            let Some((source, origin)) = site.expand(&ctx, &mut parser, &macros, depth) else {
                continue;
            };
            if source.trim().is_empty() || source.trim() == site.code.trim() || source.len() > bytes
            {
                continue;
            }
            bytes -= source.len();
            let Some(mut fragment) = Index::fragment(&mut parser, source, &site.owner) else {
                continue;
            };
            if depth < 8 {
                for mut nested in std::mem::take(&mut fragment.sites).into_iter().rev() {
                    nested.start = site.start;
                    nested.anchor = site.anchor;
                    let queue = if nested.finished() {
                        &mut finished
                    } else {
                        &mut pending
                    };
                    queue.push((i, nested, depth + 1));
                }
            }
            if fragment.declarations.is_empty() {
                continue;
            }
            let index = overlays[i].get_or_insert_with(|| original.clone());
            let from = index.declarations.len();
            if index.merge_fragment(fragment, site.start, &Default::default(), |span| {
                origin.map_or(site.anchor, |arm| span.shifted(arm))
            }) {
                register(&mut macros, i, index, from);
                owners.register(i, index, from);
            }
        }
        for ((uri, _), overlay) in files.iter().zip(overlays) {
            if let Some(index) = overlay {
                live.indexes.insert((*uri).into(), index);
            }
        }
        live
    }
}
