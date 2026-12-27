//! Import declarations from live or host-compiled macro expansions. The generated text is
//! transient. All editor locations point into the original document.
use super::{Declaration, Document, Index, ParameterKind};
use crate::DeclarationKind;
use crate::types::parse::{Kind, Syntax};
use tree_sitter::{Node, Parser};

/// The tree is only needed while validating provisional declarations.
/// Consume the fragment before publishing an index to the workspace.
pub struct RenderedFragment {
    index: Index,
    document: Document,
}

impl RenderedFragment {
    pub fn confirms(&self, declaration: &Declaration) -> bool {
        self.index
            .confirms_fallback(declaration, Some(&self.document))
    }
    pub fn into_parts(self) -> (Index, Document) {
        (self.index, self.document)
    }
    pub fn into_index(self) -> Index {
        self.index
    }
}

/// Generated tokens either refer to an invocation or retain their exact
/// positions inside a verbatim arm. All positions are UTF-16.
#[derive(Clone, Copy)]
pub enum SourceMap {
    Invocation(super::Span),
    Verbatim(super::Span),
}

impl SourceMap {
    pub fn project(self, span: super::Span) -> super::Span {
        match self {
            Self::Invocation(anchor) => anchor,
            Self::Verbatim(origin) => span.shifted(origin),
        }
    }
}

fn invocation(doc: &Document, line: usize, column: usize) -> Option<Node<'_>> {
    // Crystal counts code points, tree-sitter bytes, and LSP UTF-16 units.
    let start = *doc.line_starts().get(line.checked_sub(1)?)?;
    let text = doc.text[start..].split(['\r', '\n']).next()?;
    let (offset, ch) = text.char_indices().nth(column.checked_sub(1)?)?;
    let at = start + offset;
    if ch.is_whitespace() || !doc.in_code(at) {
        return None;
    }
    let token = doc
        .tree
        .root_node()
        .descendant_for_byte_range(at, at + ch.len_utf8())?;
    (!token.is_error() && !crate::syntax::in_text(token)).then_some(token)
}

// Only reuse a saved expansion when the text through its whole invocation
// still matches. A multiline argument may change without moving the name.
pub fn invocation_end(doc: &Document, line: usize, column: usize) -> Option<usize> {
    let token = invocation(doc, line, column)?;
    let end = crate::syntax::ancestors(token)
        .take_while(|n| {
            !matches!(
                n.kind(),
                "expressions" | "class_def" | "struct_def" | "module_def" | "enum_def"
            )
        })
        .last()?
        .end_position()
        .row;
    Some(
        doc.line_starts()
            .get(end + 1)
            .copied()
            .unwrap_or(doc.text.len()),
    )
}

// Crystal's macro printer expands pointer suffixes even on the input
// and result of a proc restriction. Compare those spellings structurally,
// without erasing the pointee or conflating differently typed overloads.
fn same_restriction(a: Option<&str>, b: Option<&str>) -> bool {
    if a == b {
        return true;
    }
    let (Some(a), Some(b)) = (a, b) else {
        return false;
    };
    fn pointee<'s, 'a>(ty: &'s Syntax<'a>) -> Option<&'s Syntax<'a>> {
        match &ty.kind {
            Kind::Pointer(inner) => Some(inner),
            Kind::Path {
                name: "::Pointer",
                args: Some(args),
            } => {
                let [inner] = &*args.items else { return None };
                Some(inner)
            }
            _ => None,
        }
    }
    // A bang getter appends ? even when its declared type is already
    // nilable. Collapse only adjacent wrappers in the same type position.
    fn non_nilable<'s, 'a>(mut ty: &'s Syntax<'a>) -> &'s Syntax<'a> {
        while let Kind::Nilable(next) = &ty.kind {
            ty = next;
        }
        ty
    }
    fn equivalent(a: &Syntax, b: &Syntax) -> bool {
        if a.text() == b.text() {
            return true;
        }
        if let (Some(a), Some(b)) = (pointee(a), pointee(b)) {
            return equivalent(a, b);
        }
        match (&a.kind, &b.kind) {
            (Kind::Nilable(x), Kind::Nilable(y)) => equivalent(non_nilable(x), non_nilable(y)),
            (
                Kind::Proc {
                    params: left,
                    result: x,
                    ..
                },
                Kind::Proc {
                    params: right,
                    result: y,
                    ..
                },
            ) => {
                left.items.len() == right.items.len()
                    && left
                        .items
                        .iter()
                        .zip(&right.items)
                        .all(|(a, b)| equivalent(a, b))
                    && match (x, y) {
                        (Some(a), Some(b)) => equivalent(a, b),
                        (None, None) => true,
                        _ => false,
                    }
            }
            _ => false,
        }
    }
    match (Syntax::parse(a), Syntax::parse(b)) {
        (Some(a), Some(b)) => equivalent(&a, &b),
        _ => false,
    }
}

impl Declaration {
    fn mentions_field(&self, doc: &Document, name: &str) -> bool {
        if self.backing_field().as_deref() == Some(name) {
            return true;
        }
        if self.class_method || self.generated {
            return false;
        }
        let Some(node) = doc
            .tree
            .root_node()
            .named_descendant_for_byte_range(self.start, self.start)
            .and_then(|n| crate::syntax::ancestors(n).find(|n| n.kind() == "method_def"))
        else {
            return false;
        };
        let mut pending = vec![node];
        while let Some(n) = pending.pop() {
            if n.kind() == "instance_var" && doc.source(n) == name {
                return true;
            }
            if n != node
                && (crate::syntax::is_namespace(n.kind())
                    || matches!(n.kind(), "method_def" | "macro_def"))
            {
                continue;
            }
            pending.extend(n.named_children(&mut n.walk()));
        }
        false
    }

    fn matches_signature(
        &self,
        other: &Self,
        restriction: impl Fn(Option<&str>, Option<&str>) -> bool,
    ) -> bool {
        self.kind == other.kind
            && self.name == other.name
            && self.owner() == other.owner()
            && self.class_method == other.class_method
            && self.accepts_block() == other.accepts_block()
            && self.parameters.len() == other.parameters.len()
            && self.parameters.iter().zip(&other.parameters).all(|(a, b)| {
                // A setter's synthetic 'value' and the compiler's '@field'
                // are the same positional argument. Named-only labels matter.
                a.kind == b.kind
                    && restriction(a.ty.as_deref(), b.ty.as_deref())
                    && a.required == b.required
                    && (a.kind != ParameterKind::Named || a.name == b.name)
            })
    }
}

impl Index {
    // Macro output can change even when the file containing the invocation
    // is untouched. Keep generated names out of the source file's table.
    pub fn overlay(&self, paths: &crate::types::Interner) -> Self {
        let mut index = Self {
            paths: paths.clone(),
            constants: Default::default(),
            methods: Default::default(),
            fields: Default::default(),
            ..self.clone()
        };
        for d in std::mem::take(&mut index.declarations) {
            // Keep mutable type edges and forall scopes local to this expansion.
            if d.is_type() || d.has_forall() {
                index.push(d);
            } else {
                index.register(d);
            }
        }
        index
    }

    // Compare each provisional declaration with the rendered fragment.
    // A type reopening supplies no evidence for its children. Preserve
    // identifier spans independently for the members we can confirm.
    pub fn confirms_fallback(&self, d: &Declaration, doc: Option<&Document>) -> bool {
        let Some(id) = self.matching_expansion(d, |actual, expected| {
            (actual.is_none() && !d.field_restriction) || same_restriction(actual, expected)
        }) else {
            // Storage can be implicit, for example when a lazy reader
            // initializes its field inside a conditional. Inspect the
            // rendered method while its temporary tree is still available.
            let Some(doc) = doc else { return false };
            return d.kind == DeclarationKind::Field
                && self.methods.get(d.owner()).is_some_and(|ids| {
                    ids.iter()
                        .any(|&i| self.declarations[i].mentions_field(doc, &d.name))
                });
        };
        let actual = &self.declarations[id];
        if d.kind != actual.kind {
            return false;
        }
        if let (Some(super::Summary::Named(expected)), Some(super::Summary::Named(result))) =
            (&d.ty, &actual.ty)
        {
            return same_restriction(Some(expected), Some(result));
        }
        true
    }

    pub fn without_fallbacks(&self, rejected: &std::collections::HashSet<usize>) -> Self {
        let mut keep = vec![true; self.declarations.len()];
        let mut index = Self {
            constants: Default::default(),
            methods: Default::default(),
            fields: Default::default(),
            has_method_missing: false,
            ..self.clone()
        };
        // A record block can contain its own calls. Its new expansion
        // will schedule any block contents it actually splices.
        let mut end = 0;
        index.sites.retain(|site| {
            if site.start < end {
                return false;
            }
            if site.fallback.clone().any(|id| rejected.contains(&id)) {
                for id in site.fallback.clone() {
                    keep[id] = !rejected.contains(&id);
                }
                end = site.start + site.code.len();
            }
            true
        });
        let mut offsets = vec![0usize];
        for &retain in &keep {
            offsets.push(offsets.last().unwrap() + usize::from(retain));
        }
        for site in &mut index.sites {
            site.fallback = offsets[site.fallback.start]..offsets[site.fallback.end];
        }
        for (i, mut d) in std::mem::take(&mut index.declarations)
            .into_iter()
            .enumerate()
        {
            if keep[i] {
                d.descendants = offsets[i + 1 + d.descendants] - offsets[i + 1];
                index.push(d);
            }
        }
        index
    }

    pub fn same_macro_declarations(&self, next: &Self) -> bool {
        self.same_macro_declarations_with(next, |_, _, _| false)
    }

    // Retaining declaration handles requires the same order and owners.
    // Only a physical method signature can be independent of expansion.
    pub fn same_macro_declarations_with(
        &self,
        next: &Self,
        unobserved: impl Fn(usize, &Declaration, &Declaration) -> bool,
    ) -> bool {
        self.macro_declaration_pairs(next, unobserved, |_| false)
            .is_some()
    }

    /// Pair declarations macros can observe, as (old, new) indexes.
    /// Only check for unobserved members when the declarations differ.
    /// An unread field can be added or removed without breaking later pairs.
    pub fn macro_declaration_pairs(
        &self,
        next: &Self,
        unobserved: impl Fn(usize, &Declaration, &Declaration) -> bool,
        hidden: impl Fn(&Declaration) -> bool,
    ) -> Option<Vec<(usize, usize)>> {
        let same = |i, a: &Declaration, b: &Declaration| {
            a.kind == b.kind
                && a.owner() == b.owner()
                && a.class_method == b.class_method
                && ((a.name == b.name
                    && a.signature == b.signature
                    && a.accepts_block() == b.accepts_block())
                    || (a.kind == DeclarationKind::Method && !a.generated && unobserved(i, a, b)))
                && a.documentation == b.documentation
                && a.nodoc == b.nodoc
                && a.generated == b.generated
                && a.private == b.private
                && a.protected == b.protected
                && a.superclass() == b.superclass()
                && a.mixins(false).eq(b.mixins(false))
                && a.mixins(true).eq(b.mixins(true))
                && a.annotations() == b.annotations()
                && a.initializer() == b.initializer()
                && (a.kind == DeclarationKind::Method || a.ty == b.ty)
                && a.macro_scope.as_ref().map(|s| &s.template)
                    == b.macro_scope.as_ref().map(|s| &s.template)
        };
        let skip = |d: &Declaration| {
            (matches!(d.kind, DeclarationKind::Field | DeclarationKind::Variable)
                || (d.kind == DeclarationKind::Method && !d.generated && d.macro_scope.is_none()))
                && hidden(d)
        };
        let (old, new) = (&self.declarations, &next.declarations);
        let mut pairs = Vec::with_capacity(old.len().min(new.len()));
        let (mut i, mut j) = (0, 0);
        loop {
            match (old.get(i), new.get(j)) {
                (Some(a), Some(b)) if same(i, a, b) => {
                    pairs.push((i, j));
                    i += 1;
                    j += 1;
                }
                (Some(a), _) if skip(a) => i += 1,
                (_, Some(b)) if skip(b) => j += 1,
                (None, None) => return Some(pairs),
                _ => return None,
            }
        }
    }

    // Refresh physical summaries and translate the appended declarations
    // back to their new source positions, including injected macro locals.
    // `physical` is the number of source declarations before the edit, and
    // `pairs` maps each kept one to its new index.
    pub fn refresh_source(
        &mut self,
        next: &Self,
        anchors: &std::collections::BTreeMap<usize, (usize, super::Span, super::Span)>,
        physical: usize,
        pairs: &[(usize, usize)],
    ) -> Option<()> {
        let mut refreshed = next.overlay(&Default::default());
        for mut d in self
            .declarations
            .drain(physical.min(self.declarations.len())..)
        {
            let &(start, old, new) = anchors.get(&d.start)?;
            d.start = start;
            d.range = d.range.rebase(old, new)?;
            d.selection = d.selection.rebase(old, new)?;
            if let Some(scope) = &mut d.macro_scope {
                for local in &mut scope.locals {
                    local.span = local.span.rebase(old, new)?;
                }
            }
            refreshed.push(d);
        }
        for (start, host) in std::mem::take(&mut self.block_hosts) {
            refreshed.block_hosts.insert(anchors.get(&start)?.0, host);
        }
        // A fragment can mix a module into a physical type. The caller
        // already checked that source declarations and macro inputs match.
        for &(i, j) in pairs {
            let (Some(d), Some(old)) = (
                refreshed.declarations.get_mut(j),
                self.declarations.get_mut(i),
            ) else {
                continue;
            };
            if d.is_type() {
                old.rebind(&refreshed.paths);
                d.ancestors = old.ancestors.take();
            }
            if d.macro_origin == Some(super::MacroOrigin::Provisional) {
                d.macro_origin = old.macro_origin;
            }
        }
        *self = refreshed;
        Some(())
    }

    fn matching_expansion(
        &self,
        d: &Declaration,
        restriction: impl Fn(Option<&str>, Option<&str>) -> bool,
    ) -> Option<usize> {
        let ids = if d.callable() {
            self.methods.get(d.owner())
        } else if matches!(d.kind, DeclarationKind::Field | DeclarationKind::Variable) {
            self.fields.get(d.owner())
        } else {
            self.constants.get(&d.qualified())
        };
        ids?.iter().copied().find(|&i| {
            let old = &self.declarations[i];
            // Reopened types may spell the same qualified path differently.
            (d.is_type() && old.is_type()) || old.matches_signature(d, &restriction)
        })
    }

    pub fn add_expansion(
        &mut self,
        doc: &Document,
        parser: &mut Parser,
        (line, column): (usize, usize),
        owner: &str,
        source: &str,
        known_types: &std::collections::HashSet<&str>,
    ) -> bool {
        let Some(anchor) = invocation(doc, line, column) else {
            return false;
        };
        let Some(mut generated) = Self::fragment_in(&self.paths, parser, source.to_owned(), owner)
        else {
            return false;
        };
        let span = doc.span(anchor);
        if self.sites.iter().any(|s| s.nodoc && s.anchor == span) {
            generated.hide_in_completion();
        }
        self.merge_generated(generated, span, anchor.start_byte(), known_types)
    }

    pub fn fragment(parser: &mut Parser, source: String, owner: &str) -> Option<Self> {
        Self::fragment_in(&Default::default(), parser, source, owner)
    }

    pub fn fragment_in(
        paths: &crate::types::Interner,
        parser: &mut Parser,
        source: String,
        owner: &str,
    ) -> Option<Self> {
        Self::rendered_fragment(paths, parser, source, owner).map(RenderedFragment::into_index)
    }

    pub fn rendered_fragment(
        paths: &crate::types::Interner,
        parser: &mut Parser,
        source: String,
        owner: &str,
    ) -> Option<RenderedFragment> {
        let fragment = Document::new(parser, source, 0);
        let root = fragment.complete_root()?;
        // Visit in isolation so imports, render sites and :ditto: history
        // cannot escape. Merge children even when their type already exists.
        let mut generated = Self {
            paths: paths.clone(),
            ..Self::default()
        };
        generated.visit(&fragment, root, owner.trim_start_matches("::"));
        #[cfg(feature = "trace-types")]
        generated.trace_types();
        Some(RenderedFragment {
            index: generated,
            document: fragment,
        })
    }

    pub(crate) fn merge_generated(
        &mut self,
        generated: Index,
        span: super::Span,
        start: usize,
        known_types: &std::collections::HashSet<&str>,
    ) -> bool {
        self.merge_with_origin(
            generated,
            start..start,
            known_types,
            SourceMap::Invocation(span),
            super::MacroOrigin::Compiler,
        )
    }

    /// Find the method in this fragment that contains the caller's block.
    /// Generated text keeps the block's source, so one exact copy inside a
    /// def is enough. Repeated text cannot be told apart and has no host.
    pub fn block_host(&self, source: &str, block: &str) -> Option<super::BlockHost> {
        let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '@' | '?' | '!');
        let mut copies = source.match_indices(block).map(|(at, _)| at).filter(|&at| {
            !(block.starts_with(word) && source[..at].ends_with(word)
                || block.ends_with(word) && source[at + block.len()..].starts_with(word))
        });
        let at = copies.next()?;
        if copies.next().is_some() {
            return None;
        }
        let line = source[..at].rfind('\n').map_or(0, |n| n + 1);
        let position = (
            source[..at].matches('\n').count(),
            source[line..at].encode_utf16().count(),
        );
        let key = |p: crate::document::Position| (p.line, p.character);
        self.declarations
            .iter()
            .find(|d| {
                d.kind == DeclarationKind::Method
                    && d.macro_scope.is_none()
                    && key(d.selection.end) <= position
                    && position < key(d.range.end)
            })
            .map(|d| super::BlockHost {
                owner: d.owner().to_owned(),
                class: d.class_method,
            })
    }

    pub fn host_block(&mut self, start: usize, host: super::BlockHost) {
        self.block_hosts
            .entry(start)
            .and_modify(|old| {
                if old.as_ref() != Some(&host) {
                    *old = None;
                }
            })
            .or_insert(Some(host));
    }

    pub fn merge_fragment(
        &mut self,
        generated: Index,
        site: std::ops::Range<usize>,
        known_types: &std::collections::HashSet<&str>,
        map: SourceMap,
    ) -> bool {
        self.merge_with_origin(generated, site, known_types, map, super::MacroOrigin::Live)
    }

    fn merge_with_origin(
        &mut self,
        generated: Index,
        site: std::ops::Range<usize>,
        known_types: &std::collections::HashSet<&str>,
        map: SourceMap,
        origin: super::MacroOrigin,
    ) -> bool {
        let start = site.start;
        let before = self.declarations.len();
        let mut confirmed = false;
        for mut d in generated.declarations {
            if d.is_type() && known_types.contains(d.qualified().as_str()) {
                continue;
            }
            d.rebind(&self.paths);
            if let Some(i) = self.matching_expansion(&d, same_restriction) {
                // A snapshot knows the macro invocation. Live expansion can
                // additionally locate the actual name inside a literal arm.
                let old = &mut self.declarations[i];
                // Confirmation is itself an observable change. Preserve the
                // original per-argument selection of a provisional member.
                if origin == super::MacroOrigin::Compiler
                    && old.start == start
                    && old.macro_origin == Some(super::MacroOrigin::Provisional)
                {
                    old.macro_origin = Some(origin);
                    confirmed = true;
                }
                // A verbatim name can already be indexed inside a macro
                // begin. Its RHS still needs the bindings of the whole site.
                if d.kind == DeclarationKind::Constant
                    && site.contains(&old.start)
                    && let Some(value) = d.saved.as_mut().and_then(|s| s.value.take())
                {
                    old.rebind(&self.paths);
                    old.saved.get_or_insert_default().value = Some(value);
                    old.ty = d.ty.take();
                    old.summary_limited = d.summary_limited;
                }
                // A reopening or a more complete expansion of an indexed
                // type can add ancestors without adding a second symbol.
                if d.is_type()
                    && let Some(extra) = d.ancestors.take()
                {
                    let ancestors = old.ancestors.get_or_insert_default();
                    ancestors.superclass = ancestors.superclass.or(extra.superclass);
                    ancestors.includes.extend(extra.includes);
                    ancestors.extends.extend(extra.extends);
                }
                if old.generated && old.start == start && old.range == old.selection {
                    old.range = map.project(d.range);
                    old.selection = map.project(d.selection);
                }
                continue;
            }
            d.generated = true;
            d.macro_origin = Some(origin);
            d.descendants = 0;
            d.start = start;
            d.range = map.project(d.range);
            d.selection = map.project(d.selection);
            if let Some(scope) = &mut d.macro_scope {
                for local in &mut scope.locals {
                    local.span = map.project(local.span);
                }
            }
            self.push(d);
        }
        confirmed || self.declarations.len() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Summary;
    use crate::document::{Position, Span};

    #[test]
    fn bang_accessors_preserve_already_nilable_restrictions() {
        for (a, b, equal) in [
            ("Arena::Index?", "Arena::Index??", true),
            ("Int32???", "Int32?", true),
            ("Int32?", "Int32", false),
            ("Int32?", "String??", false),
            ("A? -> B", "A -> B??", false),
            ("A?*", "A*??", false),
        ] {
            assert_eq!(same_restriction(Some(a), Some(b)), equal, "{a} vs {b}");
        }
    }

    #[test]
    fn pointer_normalization_preserves_proc_slots_and_namespaces() {
        for (a, b, equal) in [
            ("Byte**", "::Pointer(::Pointer(Byte))", true),
            ("(A*, B) -> C*", "(::Pointer(A), B) -> ::Pointer(C)", true),
            ("A ->", "A -> Nil", false),
            ("A* -> B", "A -> ::Pointer(B)", false),
            ("A | B*", "::Pointer(A | B)", false),
            ("A*", "Pointer(A)", false),
            ("A*", "::Pointer(B)", false),
            ("A*", "::Pointer(A", false),
        ] {
            assert_eq!(same_restriction(Some(a), Some(b)), equal, "{a} vs {b}");
        }
    }

    #[test]
    fn foreign_fragment_paths_are_rebound_before_merges_and_reopenings() {
        let mut parser = crate::parser();
        let mut app = Index::collect(&Document::new(
            &mut parser,
            "module Other; end\nclass Box; end".into(),
            0,
        ));
        let span = app.declarations[0].selection;
        let source =
            "class Box < Base(Item)\n  include Mix(Item)\n  extend ::Helper\n  def value; end\nend";
        let foreign = Index::fragment(&mut parser, source.into(), "").unwrap();
        assert!(!foreign.paths.shared_with(&app.paths));
        app.merge_generated(foreign, span, 0, &Default::default());
        let ty = &app.declarations[app.constants["Box"][0]];
        assert_eq!(ty.superclass(), Some("Base(Item)"));
        assert_eq!(ty.mixins(false).collect::<Vec<_>>(), ["Mix(Item)"]);
        assert_eq!(ty.mixins(true).collect::<Vec<_>>(), ["::Helper"]);
        let value = &app.declarations[app.methods["Box"][0]];
        assert_eq!(value.owner(), "Box");
        assert!(app.paths.shared_with(&value.paths));
        assert_eq!(app.including("Mix").count(), 1);
    }

    #[test]
    fn matching_fields_need_no_search_for_macros_that_read_them() {
        let parse = |fields: &str, body: &str| {
            Index::collect(&Document::new(
                &mut crate::parser(),
                format!("class Item\n{fields}\n  def value; {body}; end\nend"),
                0,
            ))
        };
        let old = parse("  @id : Int32", "1");
        let edited = parse("\n  @id : Int32", "2");
        assert_eq!(old.declarations.len(), 3);
        let unchanged = old.macro_declaration_pairs(
            &edited,
            |_, _, _| false,
            |_| panic!("unchanged field triggered a graph scan"),
        );
        assert_eq!(unchanged, Some(vec![(0, 0), (1, 1), (2, 2)]));

        // Only an unread field may be skipped to realign a following method.
        let added = parse("  @id : Int32\n  @cache : String?", "2");
        let hidden = |d: &Declaration| d.name == "@cache";
        assert_eq!(
            old.macro_declaration_pairs(&added, |_, _, _| false, hidden),
            Some(vec![(0, 0), (1, 1), (2, 3)])
        );
        assert_eq!(
            added.macro_declaration_pairs(&old, |_, _, _| false, hidden),
            Some(vec![(0, 0), (1, 1), (3, 2)])
        );
        assert!(!old.same_macro_declarations(&added));
        let changed = parse("  @id : String", "2");
        assert!(
            old.macro_declaration_pairs(&changed, |_, _, _| false, hidden)
                .is_none()
        );
    }

    #[test]
    fn foreign_indexes_compare_by_path_even_when_the_numbers_match() {
        let mut parser = crate::parser();
        let mut parse = |name: &str| {
            Index::collect(&Document::new(
                &mut parser,
                format!("class A\n  include {name}\nend"),
                0,
            ))
        };
        let original = parse("One");
        let same = parse("One");
        let changed = parse("Two");
        assert!(original.same_macro_declarations(&same));
        assert!(!original.same_macro_declarations(&changed));
    }

    #[test]
    fn declarations_keep_their_owner_but_point_to_the_real_utf16_invocation() {
        let mut parser = crate::parser();
        let doc = Document::new(
            &mut parser,
            "module Shop\r\n  \"💎\"; build :item\r\nend".into(),
            0,
        );
        let mut index = Index::collect(&doc);
        let start = index.declarations.len();
        let outline = |index: &Index| {
            crate::outline(&index.declarations)
                .map(|(d, children)| (d.signature.clone(), d.range, d.selection, children.len()))
                .collect::<Vec<_>>()
        };
        let symbols = outline(&index);
        let fragment = r#"class Item
  @number : Int32
  CODE = "item"
  def number : Int32; @number; end
  def self.create(n : Int32) : Item; new; end
end"#;
        assert!(index.add_expansion(
            &doc,
            &mut parser,
            (2, 8),
            "::Shop",
            fragment,
            &Default::default()
        ));
        let methods = &index.methods["Shop::Item"];
        assert_eq!(methods.len(), 2);
        let create = &index.declarations[methods[1]];
        assert!(create.class_method);
        assert_eq!(create.name, "create");
        assert_eq!(create.parameters[0].ty.as_deref(), Some("Int32"));
        assert_eq!(create.ty, Some(Summary::Named(index.paths.typed("Item"))));
        assert_eq!(index.constants["Shop::Item"].len(), 1);
        assert_eq!(index.constants["Shop::Item::CODE"].len(), 1);
        let field = &index.declarations[index.fields["Shop::Item"][0]];
        assert_eq!(field.name, "@number");
        assert!(field.field_restriction);
        for d in &index.declarations[start..] {
            assert!(d.generated);
            assert_eq!(d.macro_origin, Some(crate::MacroOrigin::Compiler));
            let span = Span {
                start: Position {
                    line: 1,
                    character: 8,
                },
                end: Position {
                    line: 1,
                    character: 13,
                },
            };
            assert_eq!(d.selection, span, "{}", d.signature);
            assert_eq!(d.range, span, "{}", d.signature);
        }
        assert_eq!(outline(&index), symbols);
        assert!(!index.add_expansion(
            &doc,
            &mut parser,
            (2, 8),
            "Shop",
            fragment,
            &Default::default()
        ));
    }

    #[test]
    fn skip_existing_accessors_methods_and_type_shells_but_keep_overloads() {
        let mut parser = crate::parser();
        let doc = Document::new(
            &mut parser,
            r#"class Shop::Item
  property title : String
  def price(currency : String); end
  generate
end"#
                .into(),
            0,
        );
        let mut index = Index::collect(&doc);
        let old_count = index.declarations.len();
        let mut add = |owner, source| {
            index.add_expansion(
                &doc,
                &mut parser,
                (4, 3),
                owner,
                source,
                &Default::default(),
            )
        };
        assert!(!add("Shop::Item", "def title; @title; end"));
        assert!(!add("Shop::Item", "def title=(@title : String); end"));
        assert!(!add(
            "Shop::Item",
            "def price(currency : String) : Float64; 1.0; end"
        ));
        assert!(!add("Shop", "class Item; end"));
        assert!(add(
            "Shop",
            "class Item; def price(currency : Symbol); end; end"
        ));
        assert!(add("Shop::Item", "def self.price(currency : Symbol); end"));
        assert!(add("Shop::Item", "def price(currency : Symbol, &); end"));
        assert!(add("Shop::Item", "def price(*, unit : Symbol); end"));
        assert!(add("Shop::Item", "def price(*, market : Symbol); end"));
        assert_eq!(index.constants["Shop::Item"].len(), 1);
        assert_eq!(index.fields["Shop::Item"].len(), 1);
        assert_eq!(index.declarations.len(), old_count + 5);
        let original = &index.declarations[index.methods["Shop::Item"][2]];
        assert!(!original.generated);
        assert_eq!(original.selection.start.line, 2);
    }

    #[test]
    fn compiler_confirms_only_the_matching_invocation() {
        let mut parser = crate::parser();
        let doc = Document::new(
            &mut parser,
            "class A\n  getter value : Int32\n  getter other : Int32\nend".into(),
            0,
        );
        let mut index = Index::collect(&doc);
        assert!(index.add_expansion(
            &doc,
            &mut parser,
            (2, 3),
            "A",
            "def value : Int32; @value; end",
            &Default::default()
        ));
        let origin = |name: &str| {
            index
                .declarations
                .iter()
                .find(|d| d.name == name)
                .unwrap()
                .macro_origin
        };
        assert_eq!(origin("value"), Some(crate::MacroOrigin::Compiler));
        assert_eq!(origin("other"), Some(crate::MacroOrigin::Provisional));
    }

    #[test]
    fn fragments_collect_declarations_and_nested_macros() {
        let mut parser = crate::parser();
        let source = "class Feed\n  generate :label\n  def send(sink : Sink) : Bool\n    sink.write(1)\n  end\nend";
        let fragment = Index::fragment(&mut parser, source.into(), "").unwrap();
        assert_eq!(fragment.sites.len(), 1);
        let send = &fragment.declarations[fragment.methods["Feed"][0]];
        assert_eq!(send.name, "send");
        assert_eq!(send.ty, Some(Summary::Named(fragment.paths.typed("Bool"))));
    }

    #[test]
    fn generated_declarations_cannot_change_project_inputs_or_documentation_history() {
        let mut parser = crate::parser();
        let doc = Document::new(
            &mut parser,
            "require \"./real\"\n# Documented\ndef existing; end\nemit\n".into(),
            0,
        );
        let mut index = Index::collect(&doc);
        let previous = index.last_doc;
        let source =
            "require \"./other\"\n# :ditto:\ndef nested; ECR.render(\"generated.ecr\"); end";
        assert!(index.add_expansion(&doc, &mut parser, (4, 1), "", source, &Default::default()));
        assert_eq!(index.last_doc, previous);
        assert_eq!(index.requires, ["./real"]);
        assert!(index.templates.is_empty());
        assert!(index.declarations.last().unwrap().documentation.is_none());
    }

    #[test]
    fn reject_invalid_positions_and_incomplete_output_without_partial_insertion() {
        let mut parser = crate::parser();
        let doc = Document::new(&mut parser, " emit\n# ignored\n".into(), 0);
        let mut index = Index::collect(&doc);
        for (line, column) in [
            (0, 1),
            (1, 0),
            (1, 1),
            (1, 6),
            (2, 3),
            (3, 1),
            (4, 1),
            (1, usize::MAX),
        ] {
            assert!(!index.add_expansion(
                &doc,
                &mut parser,
                (line, column),
                "",
                "def bad; end",
                &Default::default()
            ));
        }
        assert!(!index.add_expansion(
            &doc,
            &mut parser,
            (1, 2),
            "",
            "def first; end\ndef incomplete(",
            &Default::default()
        ));
        assert!(index.declarations.is_empty());
        assert!(index.methods.is_empty());
    }
}
