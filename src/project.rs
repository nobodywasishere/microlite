use crate::{document::Document, index::Index};
use serde_json::Value;
use tree_sitter::Node;

impl Index {
    pub(crate) fn imports_for(&self, project: Option<&Project>) -> &[String] {
        project
            .and_then(|p| self.project_requires.get(&p.root))
            .unwrap_or(&self.requires)
    }
}

// These are analysis inputs. Crystal derives its own platform and version
// when the optional build check runs.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Target {
    pub flags: Vec<String>,
    pub crystal_version: Option<Box<str>>,
}

pub(crate) static DEFAULT_TARGET: Target = Target {
    flags: Vec::new(),
    crystal_version: None,
};

impl Target {
    pub(crate) fn version(&self) -> &str {
        // Default language level follows the bundled SDK.
        self.crystal_version.as_deref().unwrap_or("1.22.3")
    }

    pub(crate) fn flag(&self, key: &str) -> bool {
        self.flags.iter().any(|f| f.split('=').next() == Some(key))
    }
}

#[derive(Default)]
pub struct Project {
    pub root: String,
    pub entries: Vec<String>,
    pub libc_target: Option<String>,
    // Only explicit project flags count. The editor's host need not be the
    // compilation target, so platform flags such as unix must be configured.
    pub(crate) target: Target,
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
            let flags: Vec<_> = option("flags")
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            let entries =
                if let Some(path) = option("entrypoint").as_str().filter(|s| !s.is_empty()) {
                    // Reuse the host-specific URI escaping used for requires.
                    vec![format!("./{}", path.replace('\\', "/"))]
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
                libc_target: libc_target(params, &flags),
                target: Target {
                    flags,
                    crystal_version: option("crystalVersion")
                        .as_str()
                        .filter(|v| crate::macros::version(v).is_some())
                        .map(Into::into),
                },
            });
        }
        // A nested workspace folder owns its own targets.
        folders.sort_by_key(|f| std::cmp::Reverse(f.root.len()));
        folders
    }

    pub fn find<'a>(projects: &'a [Self], uri: &str) -> Option<&'a Self> {
        projects.iter().find(|p| uri.starts_with(&p.root))
    }

    pub fn collect_for(projects: &[Self], uri: &str, doc: &Document) -> Index {
        let mut index = Self::collect(projects, doc);
        if let Some(project) = Self::find(projects, uri) {
            index.macro_target.clone_from(&project.target);
        }
        index
    }

    pub fn collect(projects: &[Self], doc: &Document) -> Index {
        let mut index = Index::collect(doc);
        if !doc.text.contains("require")
            || !(doc.text.contains("flag?(") || doc.text.contains("compare_versions"))
        {
            return index;
        }
        // An SDK source can be shared by workspaces with different flags.
        // Keep one set of declarations and only store differing import lists.
        for project in projects.iter().filter(|p| p.target != DEFAULT_TARGET) {
            let mut paths = index.requires.clone();
            project.add_imports(doc, &mut paths);
            index.project_requires.insert(project.root.clone(), paths);
        }
        Self::default().add_imports(doc, &mut index.requires);
        index
            .project_requires
            .retain(|_, paths| *paths != index.requires);
        index
    }

    fn add_imports(&self, doc: &Document, requires: &mut Vec<String>) {
        let root = doc.tree.root_node();
        let mut cursor = root.walk();
        // Index::collect already has the unconditional requires. Insert each
        // selected arm where it appears so definition results stay in order.
        let mut offset = 0;
        for node in root.named_children(&mut cursor) {
            if node.kind() == "require" {
                offset += 1;
            } else if matches!(node.kind(), "macro_if" | "macro_unless")
                && let Some(paths) = self.branch_imports(doc, node, 32)
            {
                let at = offset.min(requires.len());
                offset = at + paths.len();
                requires.splice(at..at, paths);
            }
        }
    }

    fn branch_imports(&self, doc: &Document, mut n: Node<'_>, depth: u8) -> Option<Vec<String>> {
        let depth = depth.checked_sub(1)?;
        if n.has_error() {
            return None;
        }
        let selected = loop {
            if n.kind() == "macro_else" {
                break n.child_by_field_name("body");
            }
            let cond = n.child_by_field_name("cond")?;
            if self.condition(doc, cond, 32)? != (n.kind() == "macro_unless") {
                break n.child_by_field_name("then");
            }
            let Some(next) = n.child_by_field_name("else") else {
                break None;
            };
            n = next;
        };

        // An empty selection contributes no paths. An unsupported selection
        // invalidates the entire enclosing arm, including any earlier paths.
        let mut paths = Vec::new();
        let Some(body) = selected else {
            return Some(paths);
        };
        // Quoted paths can span several macro_content nodes. Parse contiguous
        // literal text together, splitting only at nested conditionals.
        let mut start = body.start_byte();
        for child in body.named_children(&mut body.walk()) {
            match child.kind() {
                "macro_content" => continue,
                "macro_if" | "macro_unless" => {}
                _ => return None,
            }
            let prefix = &doc.text[start..child.start_byte()];
            // Keep nested controls on statement boundaries. Otherwise a
            // comment or a partial statement could join the adjacent text.
            let suffix = &doc.text[child.end_byte()..body.end_byte()];
            let tail = suffix.split(['\r', '\n']).next()?.trim_start();
            if !prefix.rsplit(['\r', '\n']).next()?.trim().is_empty()
                || (!tail.is_empty() && !tail.starts_with('#'))
            {
                return None;
            }
            literal_imports(prefix, &mut paths)?;
            paths.extend(self.branch_imports(doc, child, depth)?);
            start = child.end_byte();
        }
        literal_imports(&doc.text[start..body.end_byte()], &mut paths)?;
        Some(paths)
    }

    // Tree-sitter already groups operators by precedence. Require both operands
    // to be literal flag expressions, even when the left would short-circuit.
    fn condition(&self, doc: &Document, node: Node<'_>, depth: u8) -> Option<bool> {
        let depth = depth.checked_sub(1)?;
        let child = |i| self.condition(doc, node.named_child(i)?, depth);
        match (node.kind(), node.named_child_count()) {
            ("call", _) => self
                .flag(doc.source(node))
                .or_else(|| crate::macros::version_guard(&self.target, doc, node)),
            ("expressions", 1) => child(0),
            ("not", 2) => Some(!child(1)?),
            ("and", 3) => Some(child(0)? & child(2)?),
            ("or", 3) => Some(child(0)? | child(2)?),
            _ => None,
        }
    }

    fn flag(&self, call: &str) -> Option<bool> {
        let arg = call.strip_prefix("flag?(")?.strip_suffix(')')?.trim();
        let flag = if let Some(symbol) = arg.strip_prefix(':') {
            if !symbol
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                return None;
            }
            symbol
        } else {
            let text = arg.strip_prefix('"')?.strip_suffix('"')?;
            if text.contains(['"', '\\']) || text.contains("#{") {
                return None;
            }
            text
        };
        if flag.is_empty() {
            return None;
        }
        // Crystal treats a configured name=value flag as truthy for flag?(:name).
        Some(self.target.flag(flag))
    }
}

// Keep an entire arm opaque if it contains more than literal requires and
// comments. Bare package imports don't invalidate neighboring local imports.
fn literal_imports(body: &str, paths: &mut Vec<String>) -> Option<()> {
    if body.contains("{{") || body.contains("{%") {
        return None;
    }
    for line in body.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (path, tail) = line
            .strip_prefix("require")?
            .strip_prefix(char::is_whitespace)?
            .trim_start()
            .strip_prefix('"')?
            .split_once('"')?;
        let tail = tail.trim_start();
        if path.contains('\\')
            || path.contains("#{")
            || (!tail.is_empty() && !tail.starts_with('#'))
        {
            return None;
        }
        paths.push(path.to_owned());
    }
    Some(())
}

// CrystalPath adds lib_c/<architecture>-<os> after the SDK. Use the host
// only to choose this directory, never to inject flags into project macros.
// WASM runs inside an editor, so its own wasm32-wasi triple is irrelevant.
pub(crate) fn libc_target(params: &Value, flags: &[String]) -> Option<String> {
    let choices = |key: &str, default: &'static str| {
        flags
            .iter()
            .map(String::as_str)
            .chain(params["uviteHost"][key].as_str())
            .chain((!cfg!(target_arch = "wasm32")).then_some(default))
    };
    let arch = choices("arch", std::env::consts::ARCH).find_map(|name| {
        Some(match name {
            "x64" | "x86_64" => "x86_64",
            "arm64" | "aarch64" => "aarch64",
            "x86" | "ia32" | "i386" => "i386",
            "arm" => "arm",
            _ => return None,
        })
    });
    let musl = flags.iter().any(|f| f == "musl")
        || (cfg!(target_env = "musl") && !flags.iter().any(|f| f == "gnu"));
    // Use the canonical directories behind Crystal's platform aliases.
    for platform in choices("platform", std::env::consts::OS) {
        let os = match platform {
            "wasi" => return Some("wasm32-wasi".into()),
            "win32" | "windows" => return Some("x86_64-windows-msvc".into()),
            "android" => return Some("aarch64-linux-android".into()),
            "macos" | "darwin" => "darwin",
            "linux" if arch == Some("arm") => "linux-gnueabihf",
            "linux" if musl => "linux-musl",
            "linux" => "linux-gnu",
            "sunos" => "solaris",
            "solaris" | "freebsd" | "openbsd" | "netbsd" | "dragonfly" => platform,
            _ => continue,
        };
        return Some(format!("{}-{os}", arch?));
    }
    None
}
