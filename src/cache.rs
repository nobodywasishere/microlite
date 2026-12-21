//! The native host owns one SDK snapshot and one per workspace.
//! Cache I/O is optional. In particular, a read-only home still works.
use microlite::Server;
use std::{
    env, fs,
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Write},
    path::{Path, PathBuf},
};

fn directory() -> Option<PathBuf> {
    let base = env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            if cfg!(windows) {
                env::var_os("LOCALAPPDATA").map(PathBuf::from)
            } else {
                env::home_dir().map(|p| {
                    p.join(if cfg!(target_os = "macos") {
                        "Library/Caches"
                    } else {
                        ".cache"
                    })
                })
            }
        })?;
    base.is_absolute().then(|| base.join("microlite"))
}

pub fn load_sdk(server: &mut Server) {
    if let Some(dir) = directory() {
        let data = fs::read(dir.join("stdlib.bin")).unwrap_or_default();
        server.load_sdk_cache(&data);
    }
}

pub fn save_sdk(server: &mut Server, complete: bool) {
    if let Some(data) = server.take_sdk_cache()
        && complete
        && let Some(dir) = directory()
    {
        let _ = publish(&dir, "stdlib.bin", |file| data.write_to(file));
    }
}

fn project_dir(roots: &[PathBuf]) -> Option<PathBuf> {
    if roots.is_empty() {
        return None;
    }
    let mut hash = DefaultHasher::new();
    roots.hash(&mut hash);
    Some(
        directory()?
            .join("projects")
            .join(format!("{:016x}", hash.finish())),
    )
}

// The MCP process only consumes snapshots from the native host. Missing
// entries go through normal indexing without starting a cache writer.
pub fn read_snapshots(server: &mut Server, root: &Path) {
    let Some(base) = directory() else { return };
    let read = |path: PathBuf| {
        let path = path.canonicalize().ok()?;
        if path.starts_with(root) || !path.is_file() {
            return None;
        }
        fs::read(path).ok()
    };
    if let Some(data) = read(base.join("stdlib.bin")) {
        server.load_sdk_cache(&data);
    }
    if let Some(dir) = project_dir(&[root.to_owned()]) {
        if let Some(data) = read(dir.join("index.bin")) {
            server.load_project_cache(&data);
        }
        if let Some(data) = read(dir.join("graph.bin")) {
            server.load_graph_cache(&data);
        }
    }
}

pub fn load_project(server: &mut Server, roots: &[PathBuf]) -> Option<PathBuf> {
    let dir = project_dir(roots)?;
    let data = fs::read(dir.join("index.bin")).unwrap_or_default();
    server.load_project_cache(&data);
    server.load_graph_cache(&fs::read(dir.join("graph.bin")).unwrap_or_default());
    Some(dir)
}

pub fn save_project(server: &mut Server, dir: Option<&Path>, complete: bool) {
    if let Some(dir) = dir
        && let Some(data) = server.finish_project_cache()
        && complete
    {
        let _ = publish(dir, "index.bin", |file| file.write_all(&data));
    }
}

pub fn save_graph(server: &mut Server, dir: Option<&Path>) {
    server.save_graph_cache(|cache| publish(dir?, "graph.bin", |file| cache.write_to(file)).ok());
}

fn publish(
    dir: &Path,
    name: &str,
    write: impl FnOnce(&mut io::BufWriter<fs::File>) -> io::Result<()>,
) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("{name}-{}.tmp", std::process::id()));
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = io::BufWriter::new(options.write(true).create_new(true).open(&tmp)?);
    let written = write(&mut file).and_then(|_| file.flush());
    drop(file);
    let result = written.and_then(|_| fs::rename(&tmp, dir.join(name)));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
