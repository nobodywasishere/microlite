//! Native hosts for the same JSON-RPC engine used by the editor worker.
use microlite::Server;
use serde_json::{Value, json};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
};
use url::Url;

mod cache;
mod mcp;
mod native_generators;
mod native_inputs;
mod native_macros;
mod scheduler;
mod transport;

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [] => serve(false, None),
        [flag] if flag == "--stdio" => serve(false, None),
        [flag] if flag == "--macros" => serve(true, None),
        [a, b] if (a == "--stdio" && b == "--macros") || (a == "--macros" && b == "--stdio") => {
            serve(true, None)
        }
        [flag, path] if flag == "--replay-expansions" => serve(false, Some(path)),
        [stdio, flag, path] | [flag, path, stdio]
            if stdio == "--stdio" && flag == "--replay-expansions" =>
        {
            serve(false, Some(path))
        }
        [flag] if flag == "--mcp" => mcp::serve(Path::new(".")),
        [flag, root] if flag == "--mcp" => mcp::serve(Path::new(root)),
        [cmd, location] if cmd == "inspect" => inspect(location),
        [flag] if flag == "--help" || flag == "-h" => {
            println!(
                "microlite [--stdio] [--macros | --replay-expansions PATH]\n  --macros enables compiler reflection and on-demand generators. Use only with trusted workspaces.\n  --replay-expansions loads saved compiler records for single-workspace benchmarks.\nmicrolite --mcp [ROOT]\nmicrolite inspect PATH:LINE:COLUMN (1-based UTF-16)"
            );
            Ok(())
        }
        _ => Err(io::Error::other(
            "usage: microlite [--stdio] [--macros | --replay-expansions PATH] | --mcp [ROOT] | inspect PATH:LINE:COLUMN",
        )),
    }
}

fn serve(macros: bool, snapshot: Option<&str>) -> io::Result<()> {
    let records = match snapshot {
        Some(path) => Some(serde_json::from_slice(&fs::read(path)?)?),
        None => None,
    };
    scheduler::run(macros, records, transport::reader(), io::stdout().lock())
}

fn rpc_error(id: &Value, code: i32, reason: &str) -> Value {
    json!({"jsonrpc":"2.0", "id":id, "error":{"code":code, "message":reason}})
}

fn file_path(uri: &str) -> Option<PathBuf> {
    let url = Url::parse(uri).ok()?;
    if url.scheme() != "file" {
        return None;
    }
    url.to_file_path().ok()
}

// Native disk indexing emits file:///C:/... while clients can send
// file:///c%3A/... for the same document. Keep one key for open and disk
// overlays. Only normalize the drive, never the path or a UNC authority.
#[cfg(any(windows, test))]
fn normalize_drives(params: &mut Value) {
    let normalize = |value: Option<&mut Value>| {
        let Some(Value::String(uri)) = value else {
            return;
        };
        let Some(path) = uri.strip_prefix("file:///") else {
            return;
        };
        let (drive, rest) = path.split_once('/').unwrap_or((path, ""));
        if let [letter, b':'] | [letter, b'%', b'3', b'A' | b'a'] = drive.as_bytes()
            && letter.is_ascii_alphabetic()
        {
            *uri = format!(
                "file:///{}:/{rest}",
                char::from(letter.to_ascii_uppercase())
            );
        }
    };
    normalize(params.get_mut("rootUri"));
    normalize(params.pointer_mut("/textDocument/uri"));
    for field in ["workspaceFolders", "changes"] {
        if let Some(items) = params.get_mut(field).and_then(Value::as_array_mut) {
            for item in items {
                normalize(item.get_mut("uri"));
            }
        }
    }
}

fn config(root: &Path) -> Option<Value> {
    let path = root.join(".microlite.json");
    if !path.is_file() {
        return None;
    }
    let mut settings = fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({"entrypoints":[]}));
    if settings.get("stdlibPath").is_some_and(|v| {
        v.as_str()
            .is_none_or(|s| s.trim().is_empty() || s.contains('\0'))
    }) {
        return Some(json!({"entrypoints":[]}));
    }
    if let Some(path) = settings["stdlibPath"].as_str().filter(|p| !p.is_empty()) {
        settings["stdlibPath"] = json!(root.join(path).to_str());
    }
    Some(settings)
}

// The engine receives per-folder project settings. The native process shares
// one standard library, with explicit initialization options taking priority.
fn workspace(params: &mut Value) -> (Vec<PathBuf>, Value) {
    if params["workspaceFolders"]
        .as_array()
        .is_none_or(Vec::is_empty)
        && let Some(uri) = params["rootUri"].as_str()
    {
        params["workspaceFolders"] = json!([{"uri":uri}]);
    }
    let mut roots = Vec::new();
    let mut stdlib = params["initializationOptions"]["stdlibPath"].clone();
    if let Some(folders) = params
        .get_mut("workspaceFolders")
        .and_then(Value::as_array_mut)
    {
        for folder in folders {
            let Some(root) = folder["uri"].as_str().and_then(file_path) else {
                continue;
            };
            if let Some(options) = config(&root) {
                if stdlib.is_null() {
                    stdlib = options["stdlibPath"].clone();
                }
                folder["microlite"] = options;
            }
            roots.push(root);
        }
    }
    (roots, stdlib)
}

// Avoid PATH entries relative to the current directory and executables
// inside a project, even through symlinks.
fn compiler_command(workspaces: &[PathBuf]) -> Option<std::process::Command> {
    let roots: Vec<_> = workspaces
        .iter()
        .map(|root| root.canonicalize().unwrap_or_else(|_| root.clone()))
        .collect();
    let external = |path: &Path| !roots.iter().any(|root| path.starts_with(root));
    let dirs: Vec<_> = env::split_paths(&env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute() && external(dir))
        .filter_map(|dir| dir.canonicalize().ok())
        .filter(|dir| external(dir))
        .collect();
    let compiler = dirs
        .iter()
        .map(|dir| dir.join(format!("crystal{}", env::consts::EXE_SUFFIX)))
        .find(|path| path.is_file() && path.canonicalize().is_ok_and(|real| external(&real)))?;
    let mut command = std::process::Command::new(&compiler);
    command
        .current_dir(compiler.parent()?)
        .env("PATH", env::join_paths(&dirs).ok()?);
    Some(command)
}

fn compiler_stdlib(workspaces: &[PathBuf]) -> Option<PathBuf> {
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    let mut child = compiler_command(workspaces)?
        .args(["env", "CRYSTAL_PATH"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(1);
    while child.try_wait().ok()?.is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let output = child.wait_with_output().ok()?;
    if !output.status.success() {
        return None;
    }
    let paths = std::str::from_utf8(&output.stdout).ok()?.trim();
    env::split_paths(paths)
        .find(|p| p.is_absolute() && p.join("string.cr").is_file())?
        .canonicalize()
        .ok()
}

fn stdlib_root(setting: &Value, workspaces: &[PathBuf]) -> Option<PathBuf> {
    if setting == false {
        return None;
    }
    if let Some(root) = setting
        .as_str()
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("MICROLITE_STDLIB_PATH")
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
        })
    {
        return root.is_absolute().then_some(root);
    }

    // CRYSTAL_PATH usually includes ./lib. Never treat a relative project
    // directory as the installed standard library.
    if let Some(path) = env::var_os("CRYSTAL_PATH")
        && let Some(root) =
            env::split_paths(&path).find(|p| p.is_absolute() && p.join("string.cr").is_file())
    {
        return Some(root);
    }
    if let Some(root) = compiler_stdlib(workspaces) {
        return Some(root);
    }
    let mut roots = Vec::new();
    if let Some(prefix) = env::var_os("HOMEBREW_PREFIX").map(PathBuf::from) {
        roots.push(prefix.join("share/crystal/src"));
        roots.push(prefix.join("opt/crystal/share/crystal/src"));
    }
    roots.extend(
        [
            "/opt/homebrew/share/crystal/src",
            "/opt/homebrew/opt/crystal/share/crystal/src",
            "/usr/local/share/crystal/src",
            "/usr/local/opt/crystal/share/crystal/src",
            "/usr/share/crystal/src",
            "/usr/lib/crystal/lib",
            "/usr/lib/crystal/src",
            "/usr/lib/crystal",
            "/opt/crystal/share/crystal/src",
            "/opt/crystal/src",
            r"C:\Program Files\Crystal\src",
        ]
        .map(PathBuf::from),
    );
    roots
        .into_iter()
        .find(|p| p.is_absolute() && p.join("string.cr").is_file())
}

type Imports = std::cell::OnceCell<std::collections::HashSet<String>>;

fn stdlib_files(
    setting: Value,
    workspaces: Vec<PathBuf>,
) -> impl Iterator<Item = io::Result<(Url, PathBuf)>> {
    ordered_stdlib(setting, workspaces, None)
}

fn ordered_stdlib(
    setting: Value,
    workspaces: Vec<PathBuf>,
    imports: Option<&Imports>,
) -> impl Iterator<Item = io::Result<(Url, PathBuf)>> {
    // Defer discovery until after initialize. Yield the prelude and common
    // types first, then walk the rest of this SDK lazily without a file cap.
    std::iter::once_with(move || {
        let root = stdlib_root(&setting, &workspaces)?;
        let uri = Url::from_file_path(&root).ok()?;
        root.is_dir().then_some((root, uri))
    })
    .flatten()
    .flat_map(move |(root, uri)| {
        let priority: Vec<_> = include_str!("../stdlib.txt")
            .lines()
            .map(|name| root.join(name))
            .collect();
        let rest = walk(vec![root.clone()], true, imports, |_, _| {});
        priority
            .clone()
            .into_iter()
            .filter(move |path| {
                path.is_file()
                    && !path
                        .ancestors()
                        .take_while(|p| *p != root)
                        .any(Path::is_symlink)
            })
            .map(Ok)
            .chain(rest.filter(move |path| !path.as_ref().is_ok_and(|p| priority.contains(p))))
            .map(move |path| path.map(|p| (uri.clone(), p)))
    })
}

fn disk_file(
    server: &mut Server,
    uri: &str,
    path: &Path,
    sdk: Option<&Url>,
    deleted: bool,
) -> bool {
    // Missing, non-regular and unreadable files must not retain stale declarations.
    let text = if deleted || !path.is_file() {
        None
    } else if shard_manifest(path) && !server.root_manifest(uri) {
        // A boundary needs only the path, never the manifest contents.
        Some(String::new())
    } else {
        fs::read_to_string(path).ok()
    };
    let loaded = deleted || text.is_some();
    match sdk {
        Some(root) => server.index_stdlib(uri, text.as_deref(), Some(root.as_str())),
        None => server.index_source(uri, text.as_deref(), None),
    }
    loaded
}

fn source(path: &Path, sdk: bool) -> bool {
    path.extension()
        .is_some_and(|ext| ext == "cr" || (!sdk && (ext == "ecr" || ext == "jbuilder")))
}

fn shard_manifest(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        name == "shard.yml" || (cfg!(windows) && name.eq_ignore_ascii_case("shard.yml"))
    })
}

fn indexed_file(path: &Path, sdk: bool) -> bool {
    source(path, sdk) || (!sdk && shard_manifest(path))
}

fn excluded_directory(name: &std::ffi::OsStr) -> bool {
    matches!(name.to_str(), Some(".git" | ".cache" | "node_modules"))
}

// Surface workspace read failures so an incomplete scan cannot enable rename.
// Preserve the lazy walk and skip symlinks without treating them as errors.
fn walk(
    roots: Vec<PathBuf>,
    sdk: bool,
    imports: Option<&Imports>,
    mut observe: impl FnMut(&Path, bool),
) -> impl Iterator<Item = io::Result<PathBuf>> {
    let mut prioritized = false;
    let mut pending: Vec<_> = roots.into_iter().map(Ok).collect();
    std::iter::from_fn(move || {
        while !pending.is_empty() {
            // Pop directly required libraries and core top-level files
            // before walking unrelated SDK subtrees (e.g. the compiler).
            if !prioritized
                && pending.len() > 1
                && let Some(names) = imports.and_then(Imports::get)
            {
                prioritized = true;
                pending.sort_by_key(|entry| {
                    entry.as_ref().ok().map(|path| {
                        let name = path
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or_default();
                        (names.contains(name), path.extension().is_some())
                    })
                });
            }
            let next = pending.pop()?;
            let path = match next {
                Ok(path) => path,
                Err(err) => return Some(Err(err)),
            };
            let file = path.is_file();
            observe(&path, file);
            if file {
                return Some(Ok(path));
            }
            let entries = match fs::read_dir(path) {
                Ok(entries) => entries,
                Err(err) => return Some(Err(err)),
            };
            for entry in entries {
                let (kind, entry) = match entry.and_then(|e| Ok((e.file_type()?, e))) {
                    Ok(pair) => pair,
                    Err(err) => {
                        pending.push(Err(err));
                        continue;
                    }
                };
                if kind.is_dir() {
                    if sdk || !excluded_directory(&entry.file_name()) {
                        pending.push(Ok(entry.path()));
                    }
                } else if kind.is_file() {
                    let path = entry.path();
                    if indexed_file(&path, sdk) {
                        pending.push(Ok(path));
                    }
                }
            }
        }
        None
    })
}

fn files(roots: Vec<PathBuf>) -> impl Iterator<Item = io::Result<PathBuf>> {
    observed_files(roots, |_, _| {})
}

fn observed_files(
    roots: Vec<PathBuf>,
    observe: impl FnMut(&Path, bool),
) -> impl Iterator<Item = io::Result<PathBuf>> {
    const LIMIT: usize = 10_000;
    walk(roots, false, None, observe).scan(0, |count, path| {
        if *count > LIMIT {
            return None;
        }
        if !path.as_ref().is_ok_and(|p| shard_manifest(p)) {
            *count += 1;
        }
        Some(if *count > LIMIT {
            Err(io::Error::other("workspace file limit exceeded"))
        } else {
            path
        })
    })
}

fn index(server: &mut Server, path: &Path, sdk: Option<&Url>) -> bool {
    Url::from_file_path(path).is_ok_and(|uri| disk_file(server, uri.as_str(), path, sdk, false))
}

fn parse_location(location: &str) -> io::Result<(&str, usize, usize)> {
    let mut parts = location.rsplitn(3, ':');
    let mut coordinate = || parts.next()?.parse::<usize>().ok()?.checked_sub(1);
    let err = || io::Error::other("expected PATH:LINE:COLUMN with 1-based UTF-16 coordinates");
    let character = coordinate().ok_or_else(err)?;
    let line = coordinate().ok_or_else(err)?;
    let path = parts.next().filter(|s| !s.is_empty()).ok_or_else(err)?;
    Ok((path, line, character))
}

fn inspect(location: &str) -> io::Result<()> {
    let (path, line, character) = parse_location(location)?;
    let path = fs::canonicalize(path)?;
    if !path.is_file() {
        return Err(io::Error::other("expected a regular file"));
    }
    let text = fs::read_to_string(&path)?;
    let uri = Url::from_file_path(&path).map_err(|_| io::Error::other("invalid file path"))?;
    let parent = path.parent().unwrap();
    let root = parent
        .ancestors()
        .find(|dir| dir.join("shard.yml").is_file())
        .or_else(|| {
            parent
                .ancestors()
                .find(|dir| dir.join(".microlite.json").is_file())
        })
        .unwrap_or(parent);
    let mut server = Server::default();
    let root_uri = Url::from_file_path(root).map_err(|_| io::Error::other("invalid root path"))?;
    let mut params = json!({"rootUri":root_uri.as_str()});
    let (roots, setting) = workspace(&mut params);
    let mut inputs = native_inputs::Inputs::new(&roots);
    server.request(json!({"id":0,"method":"initialize","params":params}));
    let mut sdk = stdlib_files(setting, roots.clone()).peekable();
    let mut complete = true;
    if sdk.peek().is_some() {
        cache::load_sdk(&mut server);
        for entry in sdk {
            complete &= entry.is_ok_and(|(root, file)| index(&mut server, &file, Some(&root)));
        }
        cache::save_sdk(&mut server, complete);
    }
    let cache = cache::load_project(&mut server, &roots);
    for file in files(roots) {
        complete &= file.is_ok_and(|file| index(&mut server, &file, None));
    }
    cache::save_project(&mut server, cache.as_deref(), complete);
    server.finish_indexing(complete);
    server
        .apply_change(microlite::DocumentChange::Open {
            uri: uri.as_str(),
            language: Some("crystal"),
            version: 1,
            text: &text,
        })
        .map_err(io::Error::other)?;
    let position = microlite::document::Position { line, character };
    let definition = inputs
        .retry(&mut server, None, |server| {
            server.definitions(uri.as_str(), position)
        })
        .map_err(io::Error::other)?;
    let hover = inputs
        .retry(&mut server, None, |server| {
            server.hover_at(uri.as_str(), position)
        })
        .map_err(io::Error::other)?;
    let result = json!({"definition":definition,"hover":hover});
    if complete {
        cache::save_graph(&mut server, cache.as_deref());
    }
    println!("{result:#}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_workspace_resolves_stdlib_without_requiring_entrypoints() {
        let root = env::temp_dir().join(format!("microlite config {}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join(".microlite.json"), r#"{"stdlibPath":"sdk"}"#).unwrap();
        let uri = Url::from_file_path(&root).unwrap();
        let mut params = json!({"rootUri":uri.as_str()});
        workspace(&mut params);
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            params["workspaceFolders"][0]["microlite"],
            json!({"stdlibPath":root.join("sdk")})
        );
    }

    #[test]
    fn sdk_walk_prioritizes_imports_learned_mid_scan() {
        let root = env::temp_dir().join(format!("microlite late imports {}", std::process::id()));
        fs::create_dir(&root).unwrap();
        for name in ["a.cr", "b.cr", "c.cr"] {
            fs::write(root.join(name), "").unwrap();
        }
        let imports = Imports::new();
        let paths = ["a.cr", "b.cr", "c.cr"].map(|name| root.join(name));
        let mut scan = walk(paths.to_vec(), true, Some(&imports), |_, _| {});
        assert_eq!(scan.next().unwrap().unwrap(), paths[2]);
        imports.set(["a".to_owned()].into()).unwrap();
        assert_eq!(scan.next().unwrap().unwrap(), paths[0]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn workspace_scans_include_templates_and_report_failures_and_truncation() {
        let root = env::temp_dir().join(format!("microlite scan {}", std::process::id()));
        fs::create_dir(&root).unwrap();
        for name in ["view.html.ecr", "main.cr", "page.jbuilder", "ignored.txt"] {
            fs::write(root.join(name), "").unwrap();
        }
        for dir in ["node_modules", ".cache", ".git"] {
            fs::create_dir(root.join(dir)).unwrap();
            fs::write(root.join(dir).join("hidden.cr"), "").unwrap();
        }
        let mut paths = files(vec![root.clone()])
            .collect::<io::Result<Vec<_>>>()
            .unwrap();
        paths.sort();
        assert_eq!(
            paths,
            [
                root.join("main.cr"),
                root.join("page.jbuilder"),
                root.join("view.html.ecr")
            ]
        );
        assert!(files(vec![root.join("missing")]).next().unwrap().is_err());
        let mut roots = vec![root.join("main.cr"); 10_001];
        fs::write(root.join("shard.yml"), "").unwrap();
        roots.push(root.join("shard.yml"));
        let mut scan = files(roots);
        assert!(scan.nth(10_000).unwrap().is_ok());
        assert!(scan.next().unwrap().is_err());
        assert!(scan.next().is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn drive_aliases_keep_the_case_and_encoding_of_every_path_component() {
        let mut params = json!({
            "rootUri":"file:///c%3A/My%20App",
            "workspaceFolders":[{"uri":"file:///c:/My%20App"}, {"uri":"file://host/C:/App"}],
            "textDocument":{"uri":"file:///c%3a/My%20App/Draft.cr"},
            "changes":[{"uri":"file:///d:/SDK/String.cr"}, {"uri":"file:///home/else.cr"}, {"uri":"untitled:d:/Edit"}]
        });
        normalize_drives(&mut params);
        assert_eq!(params["rootUri"], "file:///C:/My%20App");
        assert_eq!(params["workspaceFolders"][0]["uri"], params["rootUri"]);
        assert_eq!(params["workspaceFolders"][1]["uri"], "file://host/C:/App");
        assert_eq!(
            params["textDocument"]["uri"],
            "file:///C:/My%20App/Draft.cr"
        );
        assert_eq!(params["changes"][0]["uri"], "file:///D:/SDK/String.cr");
        assert_eq!(params["changes"][1]["uri"], "file:///home/else.cr");
        assert_eq!(params["changes"][2]["uri"], "untitled:d:/Edit");
    }

    #[test]
    fn splits_locations_from_the_right() {
        assert_eq!(
            parse_location(r"C:\path with spaces\source.cr:1:3").unwrap(),
            (r"C:\path with spaces\source.cr", 0, 2)
        );
        assert!(parse_location("file.cr:0:1").is_err());
    }
}
