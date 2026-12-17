use crate::{document::Document, index::Index};
use serde_json::Value;
use tree_sitter::Node;

impl Index {
    pub(crate) fn skipped(&self, project: Option<&Project>) -> bool {
        self.skipped_by.contains(&project.map(|p| p.program().id))
    }

    pub(crate) fn imports_for(&self, project: Option<&Project>) -> &[String] {
        project
            .and_then(|p| self.project_requires.get(&p.program().id))
            .unwrap_or(&self.requires)
    }
}

// These are analysis inputs. Crystal derives its own platform and version
// when the optional build check runs.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Target {
    pub flags: Vec<String>,
    pub crystal_version: Option<Box<str>>,
}

pub(crate) static DEFAULT_TARGET: Target = Target {
    flags: Vec::new(),
    crystal_version: None,
};

impl Default for Target {
    fn default() -> Self {
        DEFAULT_TARGET.clone()
    }
}

impl Target {
    pub(crate) fn version(&self) -> &str {
        // Default language level follows the bundled SDK.
        self.crystal_version.as_deref().unwrap_or("1.22.3")
    }

    pub(crate) fn flag(&self, key: &str) -> bool {
        self.flags.iter().any(|f| f.split('=').next() == Some(key))
    }
}

pub(crate) struct Project {
    pub root: String,
    programs: Vec<Program>,
    active: usize,
}

pub(crate) struct Program {
    // Stable across switches. Several programs may use the same source path.
    id: usize,
    name: Option<String>,
    pub entries: Vec<String>,
    pub libc_target: Option<String>,
    pub target: Target,
}

fn nonempty(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|s| !s.trim().is_empty() && !s.contains('\0'))
}

impl Program {
    fn configured(params: &Value, entry: &Value, id: usize) -> Option<Self> {
        let path = nonempty(&entry["path"])?;
        let name = entry.get("name").map_or(Some(path), nonempty)?;
        let path = path.replace('\\', "/");
        if path.starts_with('/')
            || path.as_bytes().get(1) == Some(&b':')
            || path.split('/').any(|part| part == "..")
        {
            return None;
        }
        let mut flags = vec![];
        if let Some(values) = entry.get("flags") {
            for flag in values.as_array()? {
                flags.push(nonempty(flag)?.to_owned());
            }
        }
        let crystal_version = if let Some(v) = entry.get("crystalVersion") {
            let value = v.as_str()?;
            crate::macros::version(value)?;
            Some(value.into())
        } else {
            None
        };
        Some(Self {
            id,
            name: Some(name.into()),
            entries: vec![format!("./{path}")],
            libc_target: libc_target(params, &flags),
            target: Target {
                flags,
                crystal_version,
            },
        })
    }
}

impl Project {
    fn configured(params: &Value, settings: &Value, root: &str, id: usize) -> Option<Self> {
        let options = &params["initializationOptions"];
        let option = |key: &str| options.get(key).or_else(|| settings.get(key));
        if ["entrypoint", "flags", "crystalVersion"]
            .iter()
            .any(|key| option(key).is_some())
        {
            return None;
        }
        let mut programs = Vec::new();
        if let Some(entries) = option("entrypoints") {
            let mut names = std::collections::HashSet::new();
            for entry in entries.as_array()? {
                let program = Program::configured(params, entry, id + programs.len())?;
                if !names.insert(program.name.clone()) {
                    return None;
                }
                programs.push(program);
            }
            programs.first()?;
        } else {
            let name = root.trim_end_matches('/').rsplit('/').next()?;
            programs.push(Program {
                id,
                name: None,
                entries: vec![
                    format!("{root}src/entrypoint.cr"),
                    format!("{root}src/main.cr"),
                    format!("{root}src/{name}.cr"),
                    format!("{root}main.cr"),
                ],
                libc_target: libc_target(params, &[]),
                target: Target::default(),
            });
        }
        let mut project = Self {
            root: root.into(),
            programs,
            active: 0,
        };
        if let Some(active) = option("activeEntrypoint") {
            project.select(active.as_str()?)?;
        }
        Some(project)
    }

    pub fn folders(params: &Value) -> Vec<Self> {
        let mut folders = Vec::new();
        let mut id = 0;
        for folder in params["workspaceFolders"].as_array().into_iter().flatten() {
            let Some(root) = folder["uri"].as_str() else {
                continue;
            };
            let root = format!("{}/", root.trim_end_matches('/'));
            // Malformed settings still allow editing the file and its own
            // imports. Never choose a different build by accident.
            let project =
                Self::configured(params, &folder["microlite"], &root, id).unwrap_or_else(|| Self {
                    root,
                    active: 0,
                    programs: vec![Program {
                        id,
                        name: None,
                        entries: vec![],
                        libc_target: None,
                        target: Target::default(),
                    }],
                });
            id += project.programs.len();
            folders.push(project);
        }
        folders.sort_by_key(|f| std::cmp::Reverse(f.root.len()));
        folders
    }

    pub fn program(&self) -> &Program {
        &self.programs[self.active]
    }

    pub fn select(&mut self, name: &str) -> Option<()> {
        self.active = self
            .programs
            .iter()
            .position(|p| p.name.as_deref() == Some(name))?;
        Some(())
    }

    pub fn find<'a>(projects: &'a [Self], uri: &str) -> Option<&'a Self> {
        projects.iter().find(|p| uri.starts_with(&p.root))
    }

    pub fn collect(projects: &[Self], doc: &Document) -> Index {
        let mut index = Index::collect(doc);
        if doc.text.contains("skip_file") {
            for program in projects.iter().flat_map(|p| &p.programs) {
                if program.target.skips_file(doc) == Some(true) {
                    index.skipped_by.push(Some(program.id));
                }
            }
            if DEFAULT_TARGET.skips_file(doc) == Some(true) {
                index.skipped_by.push(None);
            }
        }
        if !doc.text.contains("require") || !Target::has_guards(doc) {
            return index;
        }
        // Keep one declaration index. Only guard-dependent import lists can
        // vary by program, including in a shared SDK that has no retained AST.
        for program in projects
            .iter()
            .flat_map(|p| &p.programs)
            .filter(|p| p.target != DEFAULT_TARGET)
        {
            let mut paths = index.requires.clone();
            program.target.add_imports(doc, &mut paths);
            index.project_requires.insert(program.id, paths);
        }
        DEFAULT_TARGET.add_imports(doc, &mut index.requires);
        index
            .project_requires
            .retain(|_, paths| *paths != index.requires);
        index
    }
}

impl Target {
    // Only a leading, definitely executed skip can discard the entire file.
    // Preserve earlier declarations and files with undecidable guards.
    fn skips_file(&self, doc: &Document) -> Option<bool> {
        let root = doc.tree.root_node();
        let mut node = root
            .named_children(&mut root.walk())
            .find(|n| !n.is_extra())?;
        if let Some(body) = self.selected_arm(doc, node) {
            let body = body?;
            node = body
                .named_children(&mut body.walk())
                .find(|n| !doc.source(*n).trim().is_empty())?;
        }
        if node.kind() != "macro_statement" || node.has_error() {
            return None;
        }
        let expr = node.named_child(0)?.named_child(0)?;
        match expr.kind() {
            "identifier" => Some(doc.source(expr) == "skip_file"),
            "modifier_if" | "modifier_unless"
                if doc.source(expr.child_by_field_name("then")?) == "skip_file" =>
            {
                Some(
                    self.condition(doc, expr.child_by_field_name("cond")?, 32)?
                        == (expr.kind() == "modifier_if"),
                )
            }
            _ => None,
        }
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

    // Unknown conditions and known empty branches have different semantics.
    pub(crate) fn selected_arm<'a>(
        &self,
        doc: &Document,
        mut n: Node<'a>,
    ) -> Option<Option<Node<'a>>> {
        if !matches!(n.kind(), "macro_if" | "macro_unless") {
            return None;
        }
        if n.has_error() {
            return None;
        }
        Some(loop {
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
        })
    }

    fn branch_imports(&self, doc: &Document, n: Node<'_>, depth: u8) -> Option<Vec<String>> {
        let depth = depth.checked_sub(1)?;
        let selected = self.selected_arm(doc, n)?;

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
                .flag_guard(doc.source(node))
                .or_else(|| crate::macros::version_guard(self, doc, node)),
            ("expressions", 1) => child(0),
            ("not", 2) => Some(!child(1)?),
            ("and", 3) => Some(child(0)? & child(2)?),
            ("or", 3) => Some(child(0)? | child(2)?),
            _ => None,
        }
    }

    fn flag_guard(&self, call: &str) -> Option<bool> {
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
        Some(self.flag(flag))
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
            .chain(params["microliteHost"][key].as_str())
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

#[cfg(test)]
mod tests {
    use crate::Server;
    use serde_json::json;

    #[test]
    fn obsolete_display_options_do_not_break_entrypoint_selection() {
        let mut server = Server::default();
        server.request(json!({"method":"initialize","params":{"workspaceFolders":[
            {"uri":"file:///app", "microlite":{"compactUnknowns":"invalid",
                "entrypoints":[{"path":"one.cr"},{"path":"two.cr","flags":["preview"]}]}}
        ]}}));
        server.request(json!({"method":"microlite/selectEntrypoint","params":{
            "rootUri":"file:///app", "name":"two.cr"
        }}));
        assert!(server.target("file:///app/view.cr").flag("preview"));
    }
}
