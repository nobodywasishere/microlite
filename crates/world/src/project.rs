use crate::{
    document::Document,
    index::Index,
    macros::{CompilerTarget, import_branches},
    target::Target,
};
use serde_json::Value;
use tree_sitter::Node;

// Interpret the index's per-program entries with the currently selected project.
pub trait ProjectImports {
    fn skipped(&self, project: Option<&Project>) -> bool;
    fn possible_imports(&self, project: Option<&Project>) -> Option<&[String]>;
    fn imports_for(&self, project: Option<&Project>) -> &[String];
}

impl ProjectImports for Index {
    fn skipped(&self, project: Option<&Project>) -> bool {
        self.skipped_by.contains(&project.map(|p| p.program().id))
    }

    fn possible_imports(&self, project: Option<&Project>) -> Option<&[String]> {
        match self
            .uncertain_requires
            .get(&project.map(|p| p.program().id))
        {
            Some(paths) => paths.as_deref(),
            None => Some(&[]),
        }
    }

    fn imports_for(&self, project: Option<&Project>) -> &[String] {
        project
            .and_then(|p| self.project_requires.get(&p.program().id))
            .unwrap_or(&self.requires)
    }
}

#[derive(Clone)]
pub struct Project {
    pub root: String,
    programs: Vec<Program>,
    pub library: Option<String>,
    active: usize,
}

#[derive(Clone)]
pub struct Program {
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
            library: None,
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
                    library: None,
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

    // Import and skip_file decisions are stored by program ID, including
    // inactive entrypoints. The same target list can serve different roots.
    pub fn target_key(projects: &[Self], fallback: &Target) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut key = DefaultHasher::new();
        fallback.hash(&mut key);
        for p in projects.iter().flat_map(|p| &p.programs) {
            p.id.hash(&mut key);
            p.target.hash(&mut key);
        }
        key.finish()
    }

    // Only conventional discovery may be supplemented by shard.yml.
    // Explicit entries have names, invalid configurations have no entries.
    pub fn discovers_library(&self) -> bool {
        self.program().name.is_none() && !self.program().entries.is_empty()
    }

    pub fn program(&self) -> &Program {
        &self.programs[self.active]
    }

    pub fn other_programs(&self) -> impl Iterator<Item = &Program> {
        self.programs.iter().filter(|p| p.id != self.program().id)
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

    pub fn collect(
        paths: &crate::types::Interner,
        projects: &[Self],
        fallback: &Target,
        doc: &Document,
    ) -> Index {
        let mut index = Index::collect_in(doc, paths);
        if doc.text.contains("skip_file") {
            for program in projects.iter().flat_map(|p| &p.programs) {
                if skips_file(&program.target, doc) == Some(true) {
                    index.skipped_by.push(Some(program.id));
                }
            }
            if skips_file(fallback, doc) == Some(true) {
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
            let other = add_imports(&program.target, doc, &mut paths, None);
            if !matches!(&other, Some(v) if v.is_empty()) {
                index.uncertain_requires.insert(Some(program.id), other);
            }
            index.project_requires.insert(program.id, paths);
        }
        let other = add_imports(fallback, doc, &mut index.requires, None);
        if !matches!(&other, Some(v) if v.is_empty()) {
            index.uncertain_requires.insert(None, other);
        }
        index
            .project_requires
            .retain(|_, paths| *paths != index.requires);
        index
    }
}

// Only a leading, definitely executed skip can discard the entire file.
// Preserve earlier declarations and files with undecidable guards.
fn skips_file(target: &Target, doc: &Document) -> Option<bool> {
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
            if let Some(body) = target.selected_arm(doc, node)? {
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
                if target.condition(doc, expr.child_by_field_name("cond")?)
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
pub fn input_imports(
    target: &Target,
    doc: &Document,
    inputs: crate::macros::Inputs<'_>,
) -> Vec<String> {
    let mut paths = Index::collect(doc).requires;
    add_imports(target, doc, &mut paths, Some(inputs));
    paths
}

fn add_imports(
    target: &Target,
    doc: &Document,
    requires: &mut Vec<String>,
    inputs: Option<crate::macros::Inputs<'_>>,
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
            if let Some(paths) = branch_imports(target, doc, node)
                .or_else(|| declaration_imports(target, doc, node, inputs))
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
    target: &Target,
    doc: &Document,
    node: Node,
    inputs: Option<crate::macros::Inputs<'_>>,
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
        target,
        uri: inputs.map_or("", |i| i.origin),
        before: 0,
    };
    let text = context
        .expand(doc, node, crate::macros::Invocation::Inline)?
        .source;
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

// Follow only selected arms, in source order, without borrowing Rust's
// call stack for deeply nested conditions in generated files.
fn branch_imports(target: &Target, doc: &Document, n: Node<'_>) -> Option<Vec<String>> {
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
        let Some(body) = target.selected_arm(doc, guard)? else {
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

#[cfg(test)]
mod tests {
    use crate::macros::CompilerTarget;
    #[test]
    fn web_without_platform_cannot_resolve_builtin_guards() {
        let unknown = super::Target::default();
        let flag = |key| unknown.flag_value(key, false).map(|v| v.truthy());
        assert_eq!(flag("unix"), None);
        assert_eq!(flag("bits64"), None);
        assert_eq!(flag("preview"), Some(false));
    }
}
