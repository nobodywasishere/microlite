//! Locate possible template insertions while indexing a Crystal file.
//! Resolving the caller and its bindings belongs to the live query.
use crate::{document::Document, syntax::ancestors};
use percent_encoding::percent_decode_str;

#[derive(Clone)]
pub(crate) struct Site {
    pub(crate) path: String,
    pub(crate) from_dir: bool,
    pub(crate) at: usize,
    pub(crate) direct: bool,
}

impl Site {
    pub(crate) fn possible_generator(text: &str) -> bool {
        text.contains("{{") && text.contains("run")
    }

    pub(crate) fn possible_text(text: &str) -> bool {
        text.contains(".ecr\"")
            || text.contains("ECR.")
            || text.contains(".cr\"")
            || text.contains("read_file")
            || Self::possible_generator(text)
    }
    pub(crate) fn direct(&self, source: &str, path: &str) -> bool {
        self.direct && self.matches(source, path)
    }
    // Both paths are decoded for comparison. An explicit __DIR__ pins a
    // particular file, even with multiple views sharing the same basename.
    pub(crate) fn matches(&self, source: &str, path: &str) -> bool {
        if self.path.is_empty() {
            return false;
        }
        if self.from_dir {
            let uri = percent_decode_str(source).decode_utf8_lossy();
            crate::requires::relative(&uri, &self.path).as_deref() == Some(path)
        } else {
            path.ends_with(&self.path)
        }
    }

    pub(crate) fn specificity(&self) -> (bool, usize) {
        (
            self.from_dir,
            if self.from_dir { 0 } else { self.path.len() },
        )
    }

    pub(crate) fn collect(doc: &Document) -> Vec<Site> {
        let mut sites = vec![];
        if !Site::possible_text(&doc.text) {
            return sites;
        }
        let root = doc.tree.root_node();
        for (at, _) in doc.text.match_indices('"') {
            let Some(string) = root
                .named_descendant_for_byte_range(at, at + 1)
                .filter(|n| n.kind() == "string" && n.start_byte() == at)
            else {
                continue;
            };
            let Some(arg) = string
                .parent()
                .and_then(|p| {
                    if p.kind() == "named_expr" {
                        p.parent()
                    } else {
                        Some(p)
                    }
                })
                .filter(|a| a.kind() == "argument_list")
            else {
                continue;
            };
            let Some(call) = arg.parent().filter(|n| n.kind() == "call") else {
                continue;
            };
            let Some(method) = call.child_by_field_name("method") else {
                continue;
            };
            if call
                .child_by_field_name("receiver")
                .is_some_and(|r| r.kind() != "constant")
                || ancestors(call).any(|n| n.kind().starts_with("macro_"))
            {
                continue;
            }
            let filename = arg.named_child(0) == Some(string)
                || string
                    .parent()
                    .filter(|n| n.kind() == "named_expr")
                    .and_then(|n| n.child_by_field_name("name"))
                    .is_some_and(|id| doc.source(id) == "filename");
            let direct = filename
                && call
                    .child_by_field_name("receiver")
                    .is_some_and(|r| doc.source(r).trim_start_matches("::") == "ECR")
                && matches!(doc.source(method), "render" | "embed" | "def_to_s");
            let Some(literal) = doc
                .source(string)
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
            else {
                continue;
            };
            if !direct && !literal.ends_with(".ecr") && !literal.ends_with(".cr") {
                continue;
            }
            let relative = literal.strip_prefix("#{__DIR__}/");
            let path = relative.unwrap_or(literal);
            let path = path.strip_prefix("./").unwrap_or(path);
            if path.is_empty() || path.contains("#{") || path.contains('\\') {
                continue;
            }
            sites.push(Site {
                path: if relative.is_some() {
                    path.into()
                } else {
                    format!("/{path}")
                },
                from_dir: relative.is_some(),
                at: method.start_byte(),
                direct,
            });
        }
        if doc.text.contains("read_file") || Site::possible_generator(&doc.text) {
            for (at, _) in doc.text.match_indices("{{") {
                if let Some(expr) = root.named_descendant_for_byte_range(at, at + 2)
                    && expr.kind() == "macro_expression"
                    && !ancestors(expr).any(|n| n.kind() == "macro_def")
                {
                    // Only a direct splice can insert the generated code.
                    // Resolve the generator in the caller's project at query time.
                    let direct = expr
                        .named_child(0)
                        .filter(|n| n.child_by_field_name("receiver").is_none())
                        .and_then(|n| n.child_by_field_name("method"))
                        .is_some_and(|m| doc.source(m) == "run");
                    if direct || doc.source(expr).contains("read_file") {
                        sites.push(Site {
                            path: String::new(),
                            from_dir: false,
                            at,
                            direct,
                        });
                    }
                }
            }
        }
        sites
    }
}
