//! The native host owns one replaceable SDK snapshot outside the workspace.
//! Cache I/O is optional. In particular, a read-only home still works.
use microlite::Server;
use std::{
    env, fs,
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

pub fn load(server: &mut Server) {
    if let Some(dir) = directory() {
        let data = fs::read(dir.join("stdlib.bin")).unwrap_or_default();
        server.load_sdk_cache(&data);
    }
}

pub fn save(server: &mut Server, complete: bool) {
    if let Some(data) = server.finish_sdk_cache()
        && complete
        && let Some(dir) = directory()
    {
        let _ = publish(&dir, &data);
    }
}

fn publish(dir: &Path, data: &[u8]) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("stdlib-{}.tmp", std::process::id()));
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.write(true).create_new(true).open(&tmp)?;
    let written = file.write_all(data);
    drop(file);
    let result = written.and_then(|_| fs::rename(&tmp, dir.join("stdlib.bin")));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
