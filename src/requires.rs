use crate::{analysis::ancestors, document::Document, project::Project, server::Server};
use percent_encoding::{
    AsciiSet, CONTROLS, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;

// VS Code escapes "+" and "@". Standard file URLs can leave them literal.
const EDITOR: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'/')
    .remove(b'.')
    .remove(b'-')
    .remove(b'_')
    .remove(b'~')
    .remove(b'*');
const FILE: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'<')
    .add(b'>')
    .add(b'`')
    .add(b'#')
    .add(b'?')
    .add(b'{')
    .add(b'}')
    .add(b'%')
    .add(b'\\');

pub(crate) fn spellings(path: &str) -> impl Iterator<Item = String> {
    let editor = utf8_percent_encode(path, EDITOR).to_string();
    let file = editor
        .contains('%')
        .then(|| utf8_percent_encode(path, FILE).to_string())
        .filter(|other| other != &editor);
    std::iter::once(editor).chain(file)
}

impl Server {
    pub(crate) fn require_links(&self, uri: &str, doc: &Document) -> Value {
        let root = doc.tree.root_node();
        let mut links = Vec::new();
        // The keyword is only a candidate. Consult the current syntax tree to
        // exclude comments, strings, markup and inactive compile-time branches.
        for (at, keyword) in doc.text.match_indices("require") {
            let Some(req) = root.named_descendant_for_byte_range(at, at + keyword.len()) else {
                continue;
            };
            if req.kind() != "require" || req.start_byte() != at || req.has_error() {
                continue;
            }
            let Some(literal) = req.named_child(0).filter(|n| n.kind() == "string") else {
                continue;
            };
            let Some(path) = doc
                .source(literal)
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
            else {
                continue;
            };
            if path.is_empty() || path.contains(['\\', '\n', '\r', '"']) || path.contains("#{") {
                continue;
            }
            // A DocumentLink has one destination. F12 can still present
            // every match for a wildcard import.
            if let [target] = self.imports(uri, path).as_slice() {
                links.push(json!({
                    "range":doc.edit_range(literal.start_byte()+1, literal.end_byte()-1),
                    "target":target
                }));
            }
        }
        Value::Array(links)
    }

    pub(crate) fn require_completion(
        &self,
        uri: &str,
        doc: &Document,
        byte: usize,
    ) -> Option<Value> {
        let leaf = doc
            .tree
            .root_node()
            .named_descendant_for_byte_range(byte.checked_sub(1)?, byte)?;
        let string = ancestors(leaf)
            .find(|n| n.kind() == "require")?
            .named_child(0)?;
        let start = string.start_byte() + 1;
        if string.kind() != "string" || !doc.source(string).starts_with('"') || byte < start {
            return None;
        }
        // A missing quote may absorb later statements. Stop at the first line or tag boundary.
        let end = string.end_byte().min(doc.code_end(start)?);
        let line = doc.text[start..end].split(['\r', '\n']).next()?;
        let closed = line.ends_with('"');
        let text = line.strip_suffix('"').unwrap_or(line);
        let end = start + text.len();
        if byte > end || text.contains(['"', '\\']) || text.contains("#{") {
            return Some(json!([]));
        }
        let prefix = &doc.text[start..byte];
        let mut names = BTreeSet::new();
        let mut add = |path: String, key: &str| {
            if uri == key || path.contains(['\n', '\r', '"', '\\']) || path.contains("#{") {
                return;
            }
            // Prefer the short form of models/models.cr, unless it resolves
            // to a different file or the user has already typed the directory.
            let short = path
                .rsplit_once('/')
                .and_then(|(dir, file)| (dir.rsplit('/').next() == Some(file)).then_some(dir));
            for name in short.into_iter().chain([path.as_str()]) {
                let name = if name.starts_with(prefix) {
                    name.to_owned()
                } else if prefix.starts_with(name) && format!("{name}.cr").starts_with(prefix) {
                    format!("{name}.cr")
                } else {
                    continue;
                };
                // Search order, collisions, URI encoding and open overrides
                // must agree with navigation for every offered edit.
                if self
                    .imports(uri, &name)
                    .first()
                    .is_some_and(|found| found == key)
                {
                    names.insert(name);
                    break;
                }
            }
        };
        if prefix.is_empty() || prefix.starts_with('.') {
            let dir = prefix
                .rfind('/')
                .map_or(if prefix == ".." { "../" } else { "./" }, |i| &prefix[..=i]);
            // Start the ordered scans at the typed prefix, not the first
            // file in the workspace. Only the directory needs normalization.
            let typed = if prefix.starts_with(dir) { prefix } else { dir };
            for encoded in spellings(typed) {
                let split = encoded.rfind('/').unwrap() + 1;
                let Some(base) = relative(uri, &encoded[..split]) else {
                    break;
                };
                for key in self.under(&format!("{base}{}", &encoded[split..])) {
                    if let Some(path) = decoded(&key[base.len()..]) {
                        add(format!("{dir}{path}"), key);
                    }
                }
            }
        }
        if !prefix.starts_with('.') {
            // A shard's src directory can sit between the first and second
            // path segments. Narrow by the shard name, then check the alias.
            for (root, alias) in self.search_roots(uri, Project::find(&self.projects, uri)) {
                let shard = prefix
                    .strip_prefix(alias)
                    .unwrap_or("")
                    .split('/')
                    .next()
                    .unwrap();
                for head in spellings(shard) {
                    for key in self.under(&format!("{root}{head}")) {
                        if let Some(path) = decoded(&key[root.len()..]) {
                            add(format!("{alias}{}", package_name(&path)), key);
                        }
                    }
                }
            }
        }
        let range = doc.edit_range(start, end);
        Some(Value::Array(
            names
                .into_iter()
                .map(|label| {
                    let insert = if closed {
                        label.clone()
                    } else {
                        format!("{label}\"")
                    };
                    json!({"label":label,"kind":17,"textEdit":{"newText":insert,"range":range}})
                })
                .collect(),
        ))
    }

    // Search the current project's lib before the SDK selected by the host.
    fn search_roots(
        &self,
        uri: &str,
        project: Option<&Project>,
    ) -> impl Iterator<Item = (String, &'static str)> {
        let workspace = project.map(|p| p.root.trim_end_matches('/')).or_else(|| {
            uri.split_once("/src/")
                .or_else(|| uri.rsplit_once('/'))
                .map(|(dir, _)| dir)
        });
        let target = project
            .map_or(&self.default_target, |p| &p.program().target)
            .libc_target
            .as_deref();
        let sdk = self.stdlib_root.as_deref();
        let libc = sdk.zip(target);
        // On Linux, c/linux is a symlink to lib_c/linux shared by all architectures.
        [
            workspace.map(|root| (format!("{root}/lib/"), "")),
            sdk.map(|root| (root.to_owned(), "")),
            libc.map(|(root, target)| (format!("{root}lib_c/{target}/"), "")),
            libc.filter(|(_, target)| target.contains("-linux-"))
                .map(|(root, _)| (format!("{root}lib_c/linux/"), "c/linux/")),
        ]
        .into_iter()
        .flatten()
    }

    fn under<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = &'a String> {
        self.disk
            .range(prefix.to_owned()..)
            .map(|(k, _)| k)
            .take_while(move |k| k.starts_with(prefix))
            .chain(
                self.open
                    .range(prefix.to_owned()..)
                    .map(|(k, _)| k)
                    .take_while(move |k| k.starts_with(prefix)),
            )
    }

    pub(crate) fn imports(&self, uri: &str, path: &str) -> Vec<String> {
        let mut targets = self.project_imports(uri, path, Project::find(&self.projects, uri));
        // A wildcard can include the importing file. Never navigate back
        // to its first line or treat it as an additional destination.
        targets.retain(|target| target != uri);
        targets
    }

    pub(crate) fn project_imports(
        &self,
        uri: &str,
        path: &str,
        project: Option<&Project>,
    ) -> Vec<String> {
        if path.starts_with('.') {
            for name in spellings(path) {
                let Some(base) = relative(uri, &name) else {
                    break;
                };
                if let Some(files) = self.files_at(&base, None) {
                    return files;
                }
            }
        } else if !path.split('/').any(|s| matches!(s, "" | "." | "..")) {
            for (root, alias) in self.search_roots(uri, project) {
                let Some(name) = path.strip_prefix(alias) else {
                    continue;
                };
                for name in spellings(name) {
                    if let Some(files) = self.files_at(&format!("{root}{name}"), Some(&name)) {
                        return files;
                    }
                }
            }
        }
        vec![]
    }

    fn files_at(&self, base: &str, package: Option<&str>) -> Option<Vec<String>> {
        if base.ends_with("/*") || base.ends_with("/**") {
            let prefix = base.trim_end_matches('*');
            let recursive = base.ends_with("/**");
            // CrystalPath stops at the first existing directory. A descendant
            // proves it exists even when a nonrecursive glob matches no files.
            let mut entries = self.under(prefix).peekable();
            entries.peek()?;
            let mut paths = Vec::new();
            for key in entries {
                let suffix = &key[prefix.len()..];
                if suffix.ends_with(".cr") && (recursive || !suffix.contains('/')) {
                    paths.push(key.clone());
                }
            }
            // Crystal visits sorted files first, then subdirectories.
            paths.sort_unstable_by(|a, b| {
                let (adir, afile) = a.rsplit_once('/').unwrap();
                let (bdir, bfile) = b.rsplit_once('/').unwrap();
                adir.split('/').cmp(bdir.split('/')).then(afile.cmp(bfile))
            });
            paths.dedup();
            return Some(paths);
        }
        // CrystalPath#each_file_expansion. A direct file takes priority over
        // the non-namespaced and namespaced src layouts, then nested modules.
        let stem = base.strip_suffix(".cr").unwrap_or(base);
        let direct = format!("{stem}.cr");
        if self.index(&direct).is_some() {
            return Some(vec![direct]);
        }
        let name = stem.rsplit('/').next().unwrap();
        let nested = format!("{base}/{name}.cr");
        let candidates = if let Some((shard, rest)) = package.and_then(|p| p.split_once('/')) {
            let src = format!("{}src", &base[..base.len() - rest.len()]);
            let tail = rest.strip_suffix(".cr").unwrap_or(rest);
            vec![
                format!("{src}/{tail}.cr"),
                format!("{src}/{shard}/{tail}.cr"),
                nested,
                format!("{src}/{rest}/{tail}.cr"),
                format!("{src}/{shard}/{rest}/{tail}.cr"),
            ]
        } else if package.is_some() {
            vec![nested, format!("{base}/src/{name}.cr")]
        } else {
            vec![nested]
        };
        candidates
            .into_iter()
            .find(|key| self.index(key).is_some())
            .map(|path| vec![path])
    }
}

fn decoded(file: &str) -> Option<std::borrow::Cow<'_, str>> {
    percent_decode_str(file.strip_suffix(".cr")?)
        .decode_utf8()
        .ok()
}

fn package_name(path: &str) -> String {
    if let Some((shard, rest)) = path.split_once("/src/")
        && !shard.contains('/')
    {
        if rest.split('/').next() == Some(shard) {
            return rest.to_owned();
        }
        return format!("{shard}/{rest}");
    }
    path.to_owned()
}

pub(crate) fn relative(uri: &str, path: &str) -> Option<String> {
    // Source paths are literal UTF-8, while the editor sends escaped URIs.
    // Preserve the existing directory, including escaped drives and authorities.
    let (scheme, rest) = uri.split_once(':')?;
    let (authority, file) = if let Some(rest) = rest.strip_prefix("//") {
        let (host, file) = rest.split_once('/')?;
        (format!("//{host}"), file)
    } else {
        (String::new(), rest.strip_prefix('/')?)
    };
    let mut parts: Vec<_> = file.split('/').collect();
    parts.pop();
    for component in path.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(component),
        }
    }
    let mut uri = format!("{scheme}:{authority}/{}", parts.join("/"));
    if path.ends_with('/') && !uri.ends_with('/') {
        uri.push('/');
    }
    Some(uri)
}

// File names in pragmas and read_file calls are relative to the selected
// project, outside the require graph. Never search by suffix for these.
pub(crate) fn project_path(root: &str, filename: &str) -> Option<String> {
    let mut path = filename.replace('\\', "/");
    let base = percent_decode_str(root).decode_utf8().ok()?;
    if path.starts_with('/') || path.as_bytes().get(1) == Some(&b':') {
        let mut directory = base.strip_prefix("file://")?.to_owned();
        if path.as_bytes().get(1) == Some(&b':') {
            directory = directory.trim_start_matches('/').into();
            if !directory.starts_with(|c: char| c.is_ascii_alphabetic()) {
                return None;
            }
            directory[..1].make_ascii_lowercase();
            path[..1].make_ascii_lowercase();
        }
        path = path.strip_prefix(&directory)?.into();
    }
    relative(&base, &path)?
        .strip_prefix(base.as_ref())
        .map(str::to_owned)
}
