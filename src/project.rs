use crate::{document::Document, index::Index};
use serde_json::Value;
use tree_sitter::Node;

pub struct Project {
    pub root: String,
    pub entries: Vec<String>,
    flags: Vec<String>,
}

impl Project {
    pub fn folders(params: &Value) -> Vec<Self> {
        let mut folders = Vec::new();
        for folder in params["workspaceFolders"].as_array().into_iter().flatten() {
            let Some(root) = folder["uri"].as_str() else {
                continue;
            };
            let root = format!("{}/", root.trim_end_matches('/'));
            let option = |key: &str| {
                params["initializationOptions"]
                    .get(key)
                    .unwrap_or(&folder["uvite"][key])
            };
            let flags = option("flags")
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            let entries =
                if let Some(path) = option("entrypoint").as_str().filter(|s| !s.is_empty()) {
                    vec![format!(
                        "{root}{}",
                        path.trim_start_matches("./").replace(' ', "%20")
                    )]
                } else {
                    let name = root.trim_end_matches('/').rsplit('/').next().unwrap_or("");
                    vec![
                        format!("{root}src/entrypoint.cr"),
                        format!("{root}src/main.cr"),
                        format!("{root}src/{name}.cr"),
                        format!("{root}main.cr"),
                    ]
                };
            folders.push(Project {
                root,
                entries,
                flags,
            });
        }
        // A nested workspace folder owns its own targets.
        folders.sort_by_key(|f| std::cmp::Reverse(f.root.len()));
        folders
    }

    pub fn find<'a>(projects: &'a [Self], uri: &str) -> Option<&'a Self> {
        projects.iter().find(|p| uri.starts_with(&p.root))
    }

    pub fn collect(projects: &[Self], uri: &str, doc: &Document) -> Index {
        let mut index = Index::collect(doc);
        let Some(project) = Self::find(projects, uri) else {
            return index;
        };
        let root = doc.tree.root_node();
        let mut cursor = root.walk();
        for node in root.named_children(&mut cursor) {
            if matches!(node.kind(), "macro_if" | "macro_unless")
                && let Some(branch) = project.branch(doc, node)
            {
                // Only accept an entire arm made up of literal relative imports.
                // Unknown conditions and arbitrary macro bodies stay opaque.
                let paths: Option<Vec<_>> = doc
                    .source(branch)
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty() && !l.starts_with('#'))
                    .map(|line| {
                        let path = line.strip_prefix("require \"")?.strip_suffix('"')?;
                        (path.starts_with('.') && !path.contains(['"', '#']))
                            .then(|| path.to_owned())
                    })
                    .collect();
                if let Some(paths) = paths {
                    index.requires.extend(paths);
                }
            }
        }
        index
    }

    fn branch<'a>(&self, doc: &Document, mut n: Node<'a>) -> Option<Node<'a>> {
        loop {
            if n.kind() == "macro_else" {
                return n.child_by_field_name("body");
            }
            let cond = doc.source(n.child_by_field_name("cond")?);
            let flag = cond.strip_prefix("flag?(:")?.strip_suffix(')')?;
            if !flag.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return None;
            }
            if self.flags.iter().any(|f| f == flag) != (n.kind() == "macro_unless") {
                return n.child_by_field_name("then");
            }
            n = n.child_by_field_name("else")?;
        }
    }
}
