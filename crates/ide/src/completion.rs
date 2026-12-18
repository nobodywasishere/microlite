//! Merge providers in priority order and apply one replacement policy.
mod members;
mod scope;

use microlite_index::Declaration;
use microlite_semantics::analysis::Ctx;
use microlite_syntax::{
    document::{Document, Span, TextEdit},
    in_text, word,
};
use std::collections::BTreeMap;

pub struct Completion {
    pub label: String,
    pub kind: CompletionKind,
    pub detail: String,
    pub documentation: Option<String>,
    pub edit: TextEdit,
}

#[derive(PartialEq, Eq)]
pub enum CompletionKind {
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

// Suggest only members available at every known render site.
pub fn completion(
    ctx: &mut Ctx<'_>,
    byte: usize,
    same_shard: impl Fn(&str) -> bool,
) -> Vec<Completion> {
    let include = |uri: &str, d: &Declaration| !d.nodoc || same_shard(uri);
    if !ctx.multiple_renderers() {
        return completion_at(ctx, byte, &include);
    }
    let mut result = Vec::new();
    ctx.each_renderer(|analysis| {
        let items = completion_at(analysis, byte, &include);
        if result.is_empty() {
            result = items;
        } else {
            let labels: std::collections::BTreeSet<_> =
                items.iter().map(|item| &item.label).collect();
            result.retain(|item| labels.contains(&item.label));
        }
        !result.is_empty()
    });
    result
}

fn completion_at(
    ctx: &Ctx<'_>,
    byte: usize,
    include: &dyn Fn(&str, &Declaration) -> bool,
) -> Vec<Completion> {
    let (left, mut out) = Candidates::at(ctx.doc, byte, include);
    if let Some(receiver) = left.strip_suffix('.') {
        members::complete(ctx, receiver, &mut out);
    } else if byte == 0
        || !ctx
            .doc
            .tree
            .root_node()
            .named_descendant_for_byte_range(byte - 1, byte)
            .is_some_and(in_text)
    {
        scope::complete(ctx, byte, left.strip_suffix("::"), &mut out);
    }
    out.items
}

// Provider order is the ranking. A duplicate may supply missing documentation
// without moving the original item or replacing a higher-priority kind.
struct Candidates<'a> {
    include: &'a dyn Fn(&str, &Declaration) -> bool,
    prefix: &'a str,
    range: Span,
    has_operator: bool,
    items: Vec<Completion>,
    seen: BTreeMap<String, usize>,
}

impl<'a> Candidates<'a> {
    fn at(
        doc: &'a Document,
        byte: usize,
        include: &'a dyn Fn(&str, &Declaration) -> bool,
    ) -> (&'a str, Self) {
        let before = &doc.text[..byte];
        // Editors disagree on whether @, ? and ! belong to a word. Supply
        // the full replacement, including any suffix to the right of the caret.
        let stem = before.strip_suffix(['?', '!']).unwrap_or(before);
        let mut start = stem.trim_end_matches(word).len();
        if start == stem.len() {
            start = byte;
        }
        start = before[..start].trim_end_matches('@').len();
        let rest = doc.text[start..]
            .trim_start_matches('@')
            .trim_start_matches(word);
        let mut end = doc.text.len() - rest.len();
        if end > start && rest.starts_with(['?', '!']) && !rest.starts_with("!=") {
            end += 1;
        }
        let range = doc.byte_span(start, end.max(byte));
        let tail = doc.text[end..].trim_start_matches([' ', '\t']);
        let has_operator = tail.starts_with(['=', '<', '>']) || tail.starts_with("!=");
        let (left, prefix) = before.split_at(start);
        (
            left,
            Self {
                include,
                prefix,
                range,
                has_operator,
                items: Vec::new(),
                seen: BTreeMap::new(),
            },
        )
    }

    fn macro_methods(&mut self, methods: Vec<(&str, &Declaration)>) {
        for (uri, d) in methods {
            if (self.include)(uri, d) {
                self.method(d);
            }
        }
    }

    fn method(&mut self, d: &Declaration) {
        self.add(
            &d.name,
            CompletionKind::Method,
            &d.signature,
            d.documentation.as_deref(),
        );
    }

    fn add(&mut self, name: &str, kind: CompletionKind, detail: &str, docs: Option<&str>) {
        if !name.starts_with(self.prefix) {
            return;
        }
        if let Some(&i) = self.seen.get(name) {
            // Prefer a documented overload when a project reopens a core type.
            if let Some(text) = docs
                && self.items[i].documentation.is_none()
                && kind == CompletionKind::Method
                && self.items[i].kind == CompletionKind::Method
            {
                self.items[i].documentation = Some(text.to_owned());
                self.items[i].detail = detail.to_owned();
            }
        } else {
            self.seen.insert(name.to_owned(), self.items.len());
            // A setter must not turn an existing assignment into equality
            // or change a comparison. Leave the operator and spacing intact.
            let insert = name
                .strip_suffix('=')
                .filter(|stem| self.has_operator && stem.ends_with(word))
                .unwrap_or(name);
            self.items.push(Completion {
                label: name.to_owned(),
                kind,
                detail: detail.to_owned(),
                documentation: docs.map(str::to_owned),
                edit: TextEdit {
                    span: self.range,
                    text: insert.to_owned(),
                },
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use microlite_index::Index;

    #[test]
    fn providers_keep_priority_and_documented_overloads_keep_their_position() {
        let source = r#"class Item
  def find(value); end
  # A method hidden by a local.
  def filter; end
  def fetch; end
  # Search by text.
  def find(value : String); end
  def example
    filter = true
    f
  end
end
def finish; end"#;
        let byte = source.find("f\n  end").unwrap() + 1;
        let doc = Document::new(&mut microlite_syntax::parser(), source.into(), 0);
        let index = Index::collect(&doc);
        let target = Default::default();
        let mut ctx = Ctx::new("file", &doc, vec![("file", &index)], &target);
        let items = completion(&mut ctx, byte, |_| true);
        assert_eq!(
            items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(),
            ["false", "filter", "find", "fetch", "finish"],
        );
        assert!(items[1].kind == CompletionKind::Variable);
        assert!(items[1].documentation.is_none());
        assert_eq!(items[2].documentation.as_deref(), Some("Search by text."));
        assert!(items[2].detail.contains("value : String"));
        assert!(
            items
                .iter()
                .all(|i| i.edit.span == doc.byte_span(byte - 1, byte))
        );
    }
}
