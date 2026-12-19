//! Re-index only the method whose body an edit changed. Declarations before
//! it are unchanged and later ones move by the edit. Anything that could add
//! or remove a declaration, macro site or template falls back to a full
//! collection.
use super::{
    BlockInputs, Index, Limits, SavedSource, Summary, UNKNOWN, declared_type, summarize, yields,
};
use crate::document::{Document, Position, Span};
use tree_sitter::Node;

// Words that can declare something, expand a macro or render a template,
// unless they are a method call such as `.includes?` or `self.class`.
const DECLARING: &[&str] = &[
    "def",
    "macro",
    "class",
    "module",
    "struct",
    "enum",
    "lib",
    "fun",
    "alias",
    "annotation",
    "getter",
    "setter",
    "property",
    "record",
    "include",
    "extend",
    "require",
    "method_missing",
    "delegate",
    "forward_missing_to",
    "skip_file",
    "render",
    "embed",
];

fn declares(text: &str) -> bool {
    if ["{{", "{%", "ECR"].iter().any(|s| text.contains(s)) {
        return true;
    }
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let mut rest = text;
    while let Some(at) = rest.find(|c: char| ident(c)) {
        let before = rest[..at].chars().last();
        let word_end = rest[at..]
            .find(|c: char| !ident(c) && c != '?' && c != '!')
            .map_or(rest.len(), |n| at + n);
        let word = rest[at..word_end].trim_end_matches(['?', '!']);
        if before != Some('.')
            && before != Some('@')
            && before != Some(':')
            && (DECLARING.contains(&word) || word.starts_with("def_"))
        {
            return true;
        }
        rest = &rest[word_end..];
    }
    false
}

impl Index {
    /// The index after an edit inside one method body, or None when only a
    /// full collection is safe. `method` is that method in the new tree and
    /// `edit` is the change as (start, old end, new end) byte offsets.
    pub fn reindex_body(
        &self,
        doc: &Document,
        method: Node,
        edit: (usize, usize, usize),
    ) -> Option<Self> {
        let (_, old_end, new_end) = edit;
        let delta = new_end as isize - old_end as isize;
        let full = method
            .parent()
            .filter(|n| n.kind() == "visibility_modifier")
            .unwrap_or(method);
        let name = method.child_by_field_name("name")?;
        // The body, after the header line, which the edit didn't touch.
        let source = &doc.text[method.byte_range()];
        let rest = &source[source.find('\n')?..];
        if self.incomplete
            || doc.tree.root_node().has_error()
            || !doc.recovered_dots.is_empty()
            || doc.template.is_some()
            || doc.source(name) == "initialize"
            // A forall method binds its types to a scope when it is pushed.
            || crate::types::generics::forall(&doc.text[full.start_byte()..method.end_byte()]).is_some()
            || declares(rest)
        {
            return None;
        }
        // The reparse must not have restructured anything outside the body.
        let body = method.child_by_field_name("body")?;
        let inside =
            |from: usize, to: usize| body.start_byte() <= from && to + 3 <= method.end_byte();
        if !inside(edit.0, new_end)
            || doc
                .edited
                .as_ref()?
                .changed_ranges(&doc.tree)
                .any(|r| !inside(r.start_byte, r.end_byte))
        {
            return None;
        }
        let old_method_end = (method.end_byte() as isize - delta) as usize;
        let i = self
            .declarations
            .iter()
            .position(|d| d.kind == 6 && d.start == full.start_byte())?;
        let old = &self.declarations[i];
        // Nothing else may be declared inside the method, and nothing that
        // moves may come after it on the same line.
        if self
            .declarations
            .iter()
            .enumerate()
            .any(|(j, d)| j != i && d.start >= full.start_byte() && d.start < old_method_end)
            || self.declarations[i + 1..]
                .iter()
                // Generated declarations keep positions relative to their macro.
                .any(|d| {
                    d.range.start.line <= old.range.end.line
                        || d.macro_scope.is_some()
                        || d.generated
                })
            || self
                .sites
                .iter()
                .any(|s| s.start >= full.start_byte() && s.anchor.start.line <= old.range.end.line)
        {
            return None;
        }
        let range = doc.span(full);
        let lines = range.end.line as isize - old.range.end.line as isize;
        // Enclosing types end later. One that ends on the method's last
        // line would also move sideways.
        let end = old.range.end;
        if self.declarations[..i]
            .iter()
            .any(|d| d.range.end.line == end.line && d.range.end != end)
        {
            return None;
        }
        let mut next = self.clone();
        for d in &mut next.declarations[..i] {
            if d.range.end.line > end.line {
                d.range.end.line = (d.range.end.line as isize + lines) as usize;
            }
        }
        let d = &mut next.declarations[i];
        let (ty, summary_limit) = Limits::capture(|| {
            declared_type(&next.paths, doc, method)
                .filter(|name| name.as_str() != UNKNOWN)
                .map(Summary::Named)
                .or_else(|| summarize(&next.paths, doc, method))
        });
        let ((yielding, block_inputs), block_limit) =
            Limits::capture(|| yields(&next.paths, doc, method, &d.parameters));
        let deferred = if summary_limit.is_some() || block_limit.is_some() {
            super::deferred::Deferred::new(doc, method)
        } else {
            None
        };
        let annotations = d.annotations().map(Into::into);
        d.ty = ty;
        d.summary_limited = summary_limit.is_some();
        d.yields = yielding;
        d.block_inputs = block_inputs;
        d.block_inputs_limited = block_limit.is_some();
        d.saved = (annotations.is_some() || deferred.is_some()).then(|| {
            Box::new(SavedSource {
                annotations,
                value: None,
                deferred,
            })
        });
        d.range = range;
        for d in &mut next.declarations[i + 1..] {
            d.start = (d.start as isize + delta) as usize;
            d.range = shift(d.range, lines);
            d.selection = shift(d.selection, lines);
            if let BlockInputs::Sites(sites) = &mut d.block_inputs {
                for site in sites.iter_mut() {
                    site.start = (site.start as isize + delta) as usize;
                }
            }
            if let Some(fragment) = d.deferred_mut() {
                fragment.shift(delta);
            }
        }
        for site in next
            .sites
            .iter_mut()
            .filter(|s| s.start >= full.start_byte())
        {
            site.start = (site.start as isize + delta) as usize;
            site.anchor = shift(site.anchor, lines);
            site.origin.0 = (site.origin.0 as isize + lines) as usize;
        }
        next.templates = super::templates::Site::collect(doc);
        next.template_origins = super::origins::templates(doc);
        next.guarded_templates =
            doc.has_guards() && super::templates::Site::possible_text(&doc.text);
        Some(next)
    }
}

fn shift(span: Span, lines: isize) -> Span {
    let at = |p: Position| Position {
        line: (p.line as isize + lines) as usize,
        character: p.character,
    };
    Span {
        start: at(span.start),
        end: at(span.end),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;

    // Partial results must match a full collection exactly, positions too.
    fn same(a: &Index, b: &Index) -> Result<(), String> {
        let changes = a.observable_changes(b);
        if changes != crate::observable::Changes::None {
            return Err(format!("observable change {changes:?}"));
        }
        for (x, y) in a.declarations.iter().zip(&b.declarations) {
            let yield_starts = |d: &super::super::Declaration| match &d.block_inputs {
                BlockInputs::Sites(sites) => sites.iter().map(|s| s.start).collect(),
                _ => vec![],
            };
            let deferred = |d: &super::super::Declaration| d.deferred().map(|f| f.start());
            if x.start != y.start
                || x.range != y.range
                || x.selection != y.selection
                || yield_starts(x) != yield_starts(y)
                || deferred(x) != deferred(y)
            {
                return Err(format!(
                    "{} differs: start {} {}, selection {:?} {:?}, yields {:?} {:?}, deferred {:?} {:?}, generated {}",
                    x.name,
                    x.start,
                    y.start,
                    x.selection,
                    y.selection,
                    yield_starts(x),
                    yield_starts(y),
                    deferred(x),
                    deferred(y),
                    x.generated
                ));
            }
        }
        let templates = |i: &Index| {
            i.templates
                .iter()
                .map(|t| (t.path.clone(), t.at))
                .collect::<Vec<_>>()
        };
        let sites = |i: &Index| {
            i.sites
                .iter()
                .map(|s| (s.start, s.anchor, s.origin))
                .collect::<Vec<_>>()
        };
        if templates(a) != templates(b)
            || sites(a) != sites(b)
            || a.template_origins != b.template_origins
        {
            return Err("sites or templates differ".into());
        }
        Ok(())
    }

    fn methods(node: Node, out: &mut Vec<(usize, usize)>) {
        if node.kind() == "method_def"
            && let Some(body) = node.child_by_field_name("body")
        {
            out.push((body.start_byte(), body.end_byte()));
        }
        for child in node.children(&mut node.walk()) {
            methods(child, out);
        }
    }

    // Edit inside every method body of each source, and compare with a full
    // collection whenever the partial path applies. Returns (applied, edits).
    fn check(text: &str) -> (usize, usize) {
        let mut parser = crate::parser();
        let original = Document::new(&mut parser, text.to_owned(), 1);
        let mut bodies = vec![];
        methods(original.tree.root_node(), &mut bodies);
        let (mut applied, mut edits) = (0, 0);
        for (start, end) in bodies {
            for replacement in ["\nprobe = 42\n", "\"text\"", ""] {
                let line_end = text[start..end].find('\n').map_or(end, |n| start + n);
                let edited = format!("{}{}{}", &text[..start], replacement, &text[line_end..]);
                let mut doc = Document::new(&mut parser, text.to_owned(), 1);
                let old = Index::collect(&doc);
                doc.change(&mut parser, edited, 2);
                edits += 1;
                let Some(edit) = doc.last_edit else { continue };
                let Some(method) = doc
                    .tree
                    .root_node()
                    .descendant_for_byte_range(edit.0, edit.2.max(edit.0))
                    .and_then(|n| {
                        std::iter::successors(Some(n), |n| n.parent())
                            .find(|n| n.kind() == "method_def")
                    })
                else {
                    continue;
                };
                let Some(partial) = old.reindex_body(&doc, method, edit) else {
                    continue;
                };
                applied += 1;
                if let Err(why) = same(&partial, &Index::collect(&doc)) {
                    panic!(
                        "{why}\n--- edited method ---\n{}",
                        &doc.text[method.byte_range()]
                    );
                }
            }
        }
        (applied, edits)
    }

    #[test]
    fn partial_reindexing_matches_a_full_collection() {
        let sample = "class Box(T)\n  getter size = 0\n\n  def read(a)\n    a + 1\n  end\n\n  def each(&)\n    yield 1\n    yield \"two\"\n  end\n\n  # Documented.\n  def write : Nil\n    nil\n  end\nend\n\nmodule Util\n  def self.run(x)\n    x.to_s\n  end\nend\n";
        let (applied, _) = check(sample);
        assert!(applied > 0, "the partial path never applied");
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut files: Vec<_> = [
            "bench/targets.cr",
            "bench/untyped-receivers.cr",
            "tests/fixtures/hover.cr",
        ]
        .iter()
        .map(|f| root.join(f))
        .collect();
        // Optionally a larger corpus, such as a Crystal checkout.
        if let Some(dir) = std::env::var_os("MICROLITE_REINDEX_CORPUS") {
            fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
                for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        walk(&path, out);
                    } else if path.extension().is_some_and(|e| e == "cr") {
                        out.push(path);
                    }
                }
            }
            let path = std::path::Path::new(&dir);
            if path.is_file() {
                files.push(path.to_owned());
            } else {
                walk(path, &mut files);
            }
        }
        let (mut applied, mut edits) = (0, 0);
        for file in files {
            if let Ok(text) = std::fs::read_to_string(&file) {
                let (a, e) = check(&text);
                applied += a;
                edits += e;
            }
        }
        eprintln!("partial reindex applied to {applied} of {edits} edits");
    }
}
