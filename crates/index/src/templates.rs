//! Locate possible template insertions while indexing a Crystal file.
//! Resolving the caller and its bindings belongs to the live query.
use crate::{document::Document, syntax::ancestors};
use percent_encoding::percent_decode_str;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Site {
    pub path: String,
    pub from_dir: bool,
    pub at: usize,
    pub direct: bool,
}

/// The template named by a `json.partial!` call in a Jbuilder template, or by
/// `partial` in its `openapi` block, when the cursor is on the call's name or
/// on the path.
pub fn partial_at(doc: &Document, byte: usize) -> Option<&str> {
    let node = doc
        .tree
        .root_node()
        .named_descendant_for_byte_range(byte, byte)?;
    let call =
        crate::syntax::ancestors(node).find(|n| n.child_by_field_name("method").is_some())?;
    let method = call.child_by_field_name("method")?;
    match (doc.source(method), call.child_by_field_name("receiver")) {
        ("partial!", Some(_)) | ("partial", None) => {}
        _ => return None,
    }
    let path = call
        .child_by_field_name("arguments")?
        .named_child(0)
        .filter(|n| n.kind() == "string")?;
    if ![method, path]
        .iter()
        .any(|n| (n.start_byte()..=n.end_byte()).contains(&byte))
    {
        return None;
    }
    let text = doc.source(path).strip_prefix('"')?.strip_suffix('"')?;
    (!text.is_empty() && !text.contains(['\\', '\n']) && !text.contains("#{")).then_some(text)
}

impl Site {
    pub fn possible_generator(text: &str) -> bool {
        // A false positive makes every call to this macro a potential renderer
        // of every template, including in nested templates.
        text.contains("{{") && crate::syntax::offsets(text, "run").next().is_some()
    }

    // Template searches and their inverse (can this local be captured?)
    // must agree on macros that can supply a filename implicitly.
    pub fn wrapper<'a>(
        d: &'a crate::Declaration,
        names: &[std::borrow::Cow<'_, str>],
    ) -> Option<&'a str> {
        let body = d.macro_scope.as_ref()?.template.as_deref()?;
        (Self::possible_generator(body) || names.iter().any(|name| body.contains(name.as_ref())))
            .then_some(d.name.as_str())
    }

    pub fn possible_text(text: &str) -> bool {
        text.contains(".ecr\"")
            || text.contains("ECR.")
            || text.contains(".cr\"")
            || text.contains("read_file")
            || Self::possible_generator(text)
    }
    pub fn direct(&self, source: &str, path: &str) -> bool {
        self.direct && self.matches(source, path)
    }
    // Both paths are decoded for comparison. An explicit __DIR__ pins a
    // particular file, even with multiple views sharing the same basename.
    pub fn matches(&self, source: &str, path: &str) -> bool {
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

    pub fn specificity(&self) -> (bool, usize) {
        (
            self.from_dir,
            if self.from_dir { 0 } else { self.path.len() },
        )
    }

    pub fn collect(doc: &Document) -> Vec<Site> {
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

#[cfg(test)]
mod tests {
    use super::Site;

    #[test]
    fn generator_candidates_require_a_run_identifier() {
        for body in [
            "{{ value }} # chosen at runtime",
            "{{ runner(tool) }}",
            "{{ pre_run(tool) }}",
            "{{ αrun(tool) }}",
            "{{ run数(tool) }}",
            "run(tool)",
        ] {
            assert!(!Site::possible_generator(body), "{body}");
        }
        for body in [
            "{{run(tool)}}",
            "{{\n  run tool, path\n}}",
            r#"\{{ run("ecr/process", {{path}}, "io") }}"#,
        ] {
            assert!(Site::possible_generator(body), "{body}");
        }
    }
}
