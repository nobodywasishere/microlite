pub(crate) mod compiler;
use crate::{document::Document, index::Index};
use serde_json::Value;
use tree_sitter::Node;

impl Index {
    pub(crate) fn skipped(&self, project: Option<&Project>) -> bool {
        self.skipped_by.contains(&project.map(|p| p.program().id))
    }

    pub(crate) fn possible_imports(&self, project: Option<&Project>) -> Option<&[String]> {
        match self
            .uncertain_requires
            .get(&project.map(|p| p.program().id))
        {
            Some(paths) => paths.as_deref(),
            None => Some(&[]),
        }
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
    pub libc_target: Option<String>,
    pub(super) triple: Option<String>,
    pub(super) host: Option<String>,
    pub(super) metadata: std::collections::BTreeMap<String, Option<String>>,
    pub(crate) macro_env: std::collections::BTreeMap<String, Option<String>>,
    pub(super) arch: Option<&'static str>,
    pub(super) os: Option<&'static str>,
    pub(super) abi: Option<&'static str>,
}

pub(crate) static DEFAULT_TARGET: Target = Target {
    flags: Vec::new(),
    libc_target: None,
    triple: None,
    host: None,
    metadata: std::collections::BTreeMap::new(),
    macro_env: std::collections::BTreeMap::new(),
    arch: None,
    os: None,
    abi: None,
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

    #[cfg(test)]
    fn flag(&self, key: &str) -> Option<bool> {
        self.flag_value(key, false).map(|v| v.truthy())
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
            target: Target::configured(params, flags, crystal_version, entry)?,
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
                target: Target::detect(params, vec![], None),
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
                        target: Target::detect(params, vec![], None),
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

    pub fn collect(projects: &[Self], fallback: &Target, doc: &Document) -> Index {
        let mut index = Index::collect(doc);
        if doc.text.contains("skip_file") {
            for program in projects.iter().flat_map(|p| &p.programs) {
                if program.target.skips_file(doc) == Some(true) {
                    index.skipped_by.push(Some(program.id));
                }
            }
            if fallback.skips_file(doc) == Some(true) {
                index.skipped_by.push(None);
            }
        }
        if !doc.text.contains("require") || !doc.text.contains("{%") {
            return index;
        }
        // Keep one declaration index. Only guard-dependent import lists can
        // vary by program, including in a shared SDK that has no retained AST.
        for program in projects.iter().flat_map(|p| &p.programs) {
            let mut paths = index.requires.clone();
            let other = program.target.add_imports(doc, &mut paths, None);
            if !matches!(&other, Some(v) if v.is_empty()) {
                index.uncertain_requires.insert(Some(program.id), other);
            }
            index.project_requires.insert(program.id, paths);
        }
        let other = fallback.add_imports(doc, &mut index.requires, None);
        if !matches!(&other, Some(v) if v.is_empty()) {
            index.uncertain_requires.insert(None, other);
        }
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
        let mut pending = root.named_children(&mut root.walk()).collect::<Vec<_>>();
        pending.reverse();
        while let Some(node) = pending.pop() {
            if node.is_extra() || doc.source(node).trim().is_empty() {
                continue;
            }
            if node.has_error() {
                return None;
            }
            if matches!(node.kind(), "macro_if" | "macro_unless") {
                if let Some(body) = self.selected_arm(doc, node)? {
                    let mut parts = body.named_children(&mut body.walk()).collect::<Vec<_>>();
                    parts.reverse();
                    pending.extend(parts);
                }
                continue;
            }
            if node.kind() != "macro_statement" {
                return None;
            }
            let expr = node.named_child(0)?.named_child(0)?;
            match expr.kind() {
                "identifier" if doc.source(expr) == "skip_file" => return Some(true),
                "modifier_if" | "modifier_unless"
                    if doc.source(expr.child_by_field_name("then")?) == "skip_file" =>
                {
                    // Even an unknown earlier skip cannot defeat a subsequent
                    // unconditional skip. Neither directive emits source.
                    if self.condition(doc, expr.child_by_field_name("cond")?)
                        == Some(expr.kind() == "modifier_if")
                    {
                        return Some(true);
                    }
                }
                _ => return None,
            }
        }
        Some(false)
    }

    // Only revisit files with unresolved imports guarded by file access.
    // Start with unconditional edges so selected arms retain source order.
    pub(crate) fn input_imports(
        &self,
        doc: &Document,
        inputs: crate::server::Inputs<'_>,
    ) -> Vec<String> {
        let mut paths = Index::collect(doc).requires;
        self.add_imports(doc, &mut paths, Some(inputs));
        paths
    }

    fn add_imports(
        &self,
        doc: &Document,
        requires: &mut Vec<String>,
        inputs: Option<crate::server::Inputs<'_>>,
    ) -> Option<Vec<String>> {
        let mut uncertain = Some(Vec::new());
        let root = doc.tree.root_node();
        let mut cursor = root.walk();
        // Index::collect already has the unconditional requires. Insert each
        // selected arm where it appears so definition results stay in order.
        let mut offset = 0;
        for node in root.named_children(&mut cursor) {
            if node.kind() == "require" {
                offset += 1;
            } else if matches!(node.kind(), "macro_if" | "macro_unless") {
                if let Some(paths) = self
                    .branch_imports(doc, node)
                    .or_else(|| self.declaration_imports(doc, node, inputs))
                {
                    let at = offset.min(requires.len());
                    offset = at + paths.len();
                    requires.splice(at..at, paths);
                } else if doc.source(node).contains("require") {
                    match (&mut uncertain, import_branches(doc, node)) {
                        (Some(all), Some(paths)) => all.extend(paths),
                        _ => uncertain = None,
                    }
                }
            }
        }
        uncertain
    }

    // A selected branch may declare a type or foreign function beside its
    // imports. Evaluate with no program symbols and validate the whole output
    // before taking any paths. Never execute a project call to discover files.
    fn declaration_imports(
        &self,
        doc: &Document,
        node: Node,
        inputs: Option<crate::server::Inputs<'_>>,
    ) -> Option<Vec<String>> {
        if !doc.source(node).contains("require") {
            return None;
        }
        // File contents can select a literal import, never supply its path.
        let inputs = inputs.filter(|_| import_branches(doc, node).is_some());
        let context = crate::macros::Context {
            inputs,
            owners: None,
            files: &[],
            owner: "",
            target: self,
            uri: inputs.map_or("", |i| i.origin),
            before: 0,
        };
        let text = crate::macros::inline(&context, doc, node)?;
        if text.trim().is_empty() {
            return Some(vec![]);
        }
        let body = Document::new(&mut crate::parser(), text, 0);
        let root = body.tree.root_node();
        if root.has_error() || !body.recovered_dots.is_empty() {
            return None;
        }
        let mut paths = vec![];
        let mut declaration = false;
        for stmt in root.named_children(&mut root.walk()) {
            let decl = if stmt.kind() == "visibility_modifier" {
                stmt.named_child(1)?
            } else {
                stmt
            };
            match decl.kind() {
                "comment" | "annotation" => {}
                "require" => literal_imports(body.source(decl), &mut paths)?,
                "class_def" | "struct_def" | "module_def" | "lib_def" | "fun_def" | "alias"
                | "const_assign" | "method_def" => declaration = true,
                _ => return None,
            }
        }
        (declaration || inputs.is_some()).then_some(paths)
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
            if self.condition(doc, cond)? != (n.kind() == "macro_unless") {
                break n.child_by_field_name("then");
            }
            let Some(next) = n.child_by_field_name("else") else {
                break None;
            };
            n = next;
        })
    }

    // Follow only selected arms, in source order, without borrowing Rust's
    // call stack for deeply nested conditions in generated files.
    fn branch_imports(&self, doc: &Document, n: Node<'_>) -> Option<Vec<String>> {
        enum Part<'a> {
            Guard(Node<'a>),
            Text(&'a str),
        }
        let mut paths = Vec::new();
        let mut pending = vec![Part::Guard(n)];
        while let Some(part) = pending.pop() {
            let guard = match part {
                Part::Guard(guard) => guard,
                Part::Text(text) => {
                    literal_imports(text, &mut paths)?;
                    continue;
                }
            };
            let Some(body) = self.selected_arm(doc, guard)? else {
                continue;
            };
            // Quoted paths can span several macro_content nodes. Parse
            // contiguous literal text together, splitting at nested guards.
            let at = pending.len();
            let mut start = body.start_byte();
            for child in body.named_children(&mut body.walk()) {
                match child.kind() {
                    "macro_content" => continue,
                    "macro_if" | "macro_unless" => {}
                    _ => return None,
                }
                let prefix = &doc.text[start..child.start_byte()];
                // Keep controls on statement boundaries, otherwise a comment
                // or a partial statement could join the adjacent text.
                let suffix = &doc.text[child.end_byte()..body.end_byte()];
                let tail = suffix.split(['\r', '\n']).next()?.trim_start();
                if !prefix.rsplit(['\r', '\n']).next()?.trim().is_empty()
                    || (!tail.is_empty() && !tail.starts_with('#'))
                {
                    return None;
                }
                pending.push(Part::Text(prefix));
                pending.push(Part::Guard(child));
                start = child.end_byte();
            }
            pending.push(Part::Text(&doc.text[start..body.end_byte()]));
            pending[at..].reverse();
        }
        Some(paths)
    }

    // The skipped side of a short circuit may refer to an unavailable
    // platform-specific constant, so don't validate it ahead of time.
    fn condition(&self, doc: &Document, node: Node<'_>) -> Option<bool> {
        enum Step<'a> {
            Test(Node<'a>),
            Negate,
            If(bool, Node<'a>),
        }
        let mut pending = vec![Step::Test(node)];
        let mut result = false;
        while let Some(step) = pending.pop() {
            match step {
                Step::Negate => result = !result,
                Step::If(expected, right) => {
                    if result == expected {
                        pending.push(Step::Test(right));
                    }
                }
                Step::Test(n) => match (n.kind(), n.named_child_count()) {
                    ("expressions", 1) => pending.push(Step::Test(n.named_child(0)?)),
                    ("not", 2) => {
                        pending.push(Step::Negate);
                        pending.push(Step::Test(n.named_child(1)?));
                    }
                    ("and" | "or", 3) => {
                        pending.push(Step::If(n.kind() == "and", n.named_child(2)?));
                        pending.push(Step::Test(n.named_child(0)?));
                    }
                    _ => result = crate::macros::target_guard(self, doc, n)?,
                },
            }
        }
        Some(result)
    }
}

// An undecidable guard can still bound its dependencies. These files may
// veto a negative lookup, but never participate in ordinary resolution.
pub(crate) fn import_branches(doc: &Document, node: Node) -> Option<Vec<String>> {
    if !matches!(node.kind(), "macro_if" | "macro_unless") || node.has_error() {
        return None;
    }
    let mut paths = vec![];
    for arm in std::iter::successors(Some(node), |n| n.child_by_field_name("else")) {
        let Some(body) = arm
            .child_by_field_name("then")
            .or_else(|| arm.child_by_field_name("body"))
        else {
            continue;
        };
        for line in doc.source(body).lines().map(str::trim) {
            if let Some((lhs, rhs)) = line.strip_prefix("alias ").and_then(|s| s.split_once('='))
                && [lhs, rhs].iter().all(|name| {
                    name.trim().split("::").all(|id| {
                        id.starts_with(char::is_uppercase)
                            && id.chars().all(|c| c.is_alphanumeric() || c == '_')
                    })
                })
            {
                continue;
            }
            literal_imports(line, &mut paths)?;
        }
    }
    Some(paths)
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

impl Target {
    // The same platform drives guard evaluation and CrystalPath's lib_c
    // directory. Never mistake the WASM engine's own target for the user's.
    fn platform(params: &Value, flags: &[String], triple: Option<&str>) -> Self {
        let choices = |key: &str, default: &'static str| {
            triple
                .into_iter()
                .flat_map(|s| s.split('-'))
                .map(|s| match s {
                    s if s.starts_with("macos") || s.starts_with("darwin") => "darwin",
                    s if s.starts_with("freebsd") => "freebsd",
                    s if s.starts_with("openbsd") => "openbsd",
                    s if s.starts_with("netbsd") => "netbsd",
                    "linux" if triple.is_some_and(|t| t.contains("-android")) => "android",
                    _ => s,
                })
                .chain(flags.iter().map(String::as_str))
                .chain(params["microliteHost"][key].as_str())
                .chain((!cfg!(target_arch = "wasm32")).then_some(default))
        };
        let os = choices("platform", std::env::consts::OS).find_map(|name| {
            Some(match name {
                "win32" | "windows" => "windows",
                "macos" | "darwin" => "darwin",
                "linux" => "linux",
                "android" => "android",
                "sunos" | "solaris" => "solaris",
                "freebsd" => "freebsd",
                "openbsd" => "openbsd",
                "netbsd" => "netbsd",
                "dragonfly" => "dragonfly",
                "wasm32" | "wasm" | "wasi" | "wasip1" | "wasip2" => "wasi",
                _ => return None,
            })
        });
        let arch = match os {
            Some("wasi") => Some("wasm32"),
            _ => choices("arch", std::env::consts::ARCH).find_map(|name| {
                Some(match name {
                    "x64" | "x86_64" => "x86_64",
                    "arm64" | "aarch64" => "aarch64",
                    "x86" | "ia32" | "i386" => "i386",
                    "arm" => "arm",
                    _ => return None,
                })
            }),
        };
        let has = |key| {
            triple.map_or_else(
                || flags.iter().any(|f| f == key),
                |s| s.split('-').any(|f| f == key),
            )
        };
        let abi = os.map(|os| match os {
            "linux" if arch == Some("arm") => "gnueabihf",
            "linux" if has("musl") || (cfg!(target_env = "musl") && !has("gnu")) => "musl",
            "linux" => "gnu",
            "windows" if has("gnu") => "gnu",
            "windows" => "msvc",
            "wasi" if has("wasip2") => "wasip2",
            "wasi" => "wasip1",
            _ => "",
        });
        // Windows and Android use canonical directories behind SDK aliases.
        let libc_target = match os {
            Some("wasi") => Some("wasm32-wasi".into()),
            Some("windows") => Some("x86_64-windows-msvc".into()),
            Some("android") => Some("aarch64-linux-android".into()),
            Some("linux") => arch
                .zip(abi)
                .map(|(arch, abi)| format!("{arch}-linux-{abi}")),
            _ => arch.zip(os).map(|(arch, os)| format!("{arch}-{os}")),
        };
        let mut target = Target {
            libc_target,
            os,
            arch,
            abi,
            ..Default::default()
        };
        target.triple = triple
            .map(str::to_owned)
            .or_else(|| target.default_triple());
        target
    }
}

#[cfg(test)]
mod tests {
    use crate::Server;
    use serde_json::json;

    #[test]
    fn builtins_follow_the_selected_program_without_changing_compiler_flags() {
        let mut s = Server::default();
        s.request(json!({"method":"initialize","params":{
            "microliteHost":{"platform":"darwin","arch":"arm64"},
            "workspaceFolders":[{"uri":"file:///app","microlite":{"entrypoints":[
                {"path":"main.cr","flags":["custom"]},
                {"path":"cross.cr","flags":["linux","i386","musl"]},
                {"path":"win.cr","flags":["win32","x86_64"]},
                {"path":"web.cr","flags":["wasi"]}
            ]}}]
        }}));
        let uri = "file:///app/main.cr";
        let check = |target: &super::Target, yes: &[&str], no: &[&str]| {
            for &key in yes {
                assert_eq!(target.flag(key), Some(true), "{key}");
            }
            for &key in no {
                assert_eq!(target.flag(key), Some(false), "{key}");
            }
        };
        check(
            s.target(uri),
            &["darwin", "unix", "aarch64", "bits64", "custom"],
            &["win32", "gnu", "x86_64"],
        );
        check(
            s.target("file:///other.cr"),
            &["unix", "darwin", "aarch64"],
            &["custom"],
        );
        assert_eq!(s.reflection_inputs("file:///app").unwrap().1, ["custom"]);
        for (path, yes, no) in [
            (
                "cross.cr",
                &["linux", "unix", "musl", "i386", "bits32"][..],
                &["gnu", "darwin", "bits64", "aarch64"][..],
            ),
            (
                "win.cr",
                &["win32", "windows", "msvc", "x86_64"],
                &["darwin", "unix", "gnu"],
            ),
            (
                "web.cr",
                &["wasm", "wasm32", "wasi", "wasip1", "unix", "bits32"],
                &["aarch64", "bits64", "darwin"],
            ),
        ] {
            s.request(json!({"method":"microlite/selectEntrypoint","params":{"rootUri":"file:///app","name":path}}));
            check(s.target(uri), yes, no);
        }
    }

    #[test]
    fn web_without_platform_cannot_resolve_builtin_guards() {
        let unknown = super::Target::default();
        assert_eq!(unknown.flag("unix"), None);
        assert_eq!(unknown.flag("bits64"), None);
        assert_eq!(unknown.flag("preview"), Some(false));
    }

    #[test]
    fn native_platform_is_available_without_workspace_settings() {
        let s = Server::default();
        let target = s.target("file:///file.cr");
        assert_eq!(target.flag("unix"), Some(cfg!(unix)));
        assert_eq!(target.flag("win32"), Some(cfg!(windows)));
        assert_eq!(
            target.flag("bits64"),
            Some(cfg!(target_pointer_width = "64"))
        );
    }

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
        assert_eq!(
            server.target("file:///app/view.cr").flag("preview"),
            Some(true)
        );
    }
}
