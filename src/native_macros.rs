//! Only the explicit native --macros switch may run the project compiler.
//! Keep one child active and one pending save per folder. Pipe I/O happens
//! off the request thread, which also owns cancellation on shutdown or EOF.
use super::{Server, Url, Value, compiler_command, file_path, json, source};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::{
    collections::{VecDeque, hash_map::RandomState},
    env, fs,
    hash::BuildHasher,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Builds {
    pub ready: bool,
    folders: Vec<Folder>,
    pending: VecDeque<(usize, Option<PathBuf>)>,
    job: Option<Job>,
}

pub(super) struct Folder {
    pub path: PathBuf,
    pub uri: String,
    stdlib: Option<PathBuf>,
}

impl Folder {
    pub fn all(params: &Value) -> Vec<Self> {
        let mut folders = vec![];
        for folder in params["workspaceFolders"].as_array().into_iter().flatten() {
            let Some(uri) = folder["uri"].as_str() else {
                continue;
            };
            let Some(path) = file_path(uri) else { continue };
            let stdlib = params["initializationOptions"]
                .get("stdlibPath")
                .or_else(|| folder["microlite"].get("stdlibPath"))
                .and_then(Value::as_str)
                .map(PathBuf::from);
            folders.push(Folder {
                path,
                uri: uri.into(),
                stdlib,
            });
        }
        folders.sort_by_key(|f| std::cmp::Reverse(f.path.components().count()));
        folders
    }

    pub fn build(
        &self,
        folders: &[Self],
        flags: &[String],
        options: &[&str],
    ) -> Option<std::process::Command> {
        let root = &self.path;
        let roots = folders.iter().map(|f| f.path.clone()).collect::<Vec<_>>();
        let mut command = compiler_command(&roots)?;
        command.current_dir(root).arg("build").args(options);
        #[cfg(unix)]
        command.process_group(0);
        for flag in flags {
            if !TARGET_FLAGS
                .split_ascii_whitespace()
                .any(|target| flag == target)
            {
                command.args(["-D", flag]);
            }
        }
        if let Some(path) = &self.stdlib {
            let sdk = root.join(path);
            if sdk.join("prelude.cr").is_file() {
                let mut paths = vec![PathBuf::from("lib"), sdk];
                if let Some(extra) = env::var_os("CRYSTAL_PATH") {
                    paths.extend(env::split_paths(&extra));
                }
                command.env("CRYSTAL_PATH", env::join_paths(paths).ok()?);
            }
        }
        Some(command)
    }
}

impl Builds {
    pub fn new(params: &Value) -> Self {
        let folders = Folder::all(params);
        Self {
            pending: (0..folders.len()).map(|i| (i, None)).collect(),
            folders,
            ..Self::default()
        }
    }

    fn owner(&self, file: &Path) -> Option<usize> {
        self.folders.iter().position(|f| file.starts_with(&f.path))
    }

    pub fn save(&mut self, file: PathBuf) {
        if !source(&file, false) {
            return;
        }
        let Some(i) = self.owner(&file) else { return };
        if self.job.as_ref().is_some_and(|j| j.folder == i) {
            self.job = None;
        }
        self.pending.retain(|(other, _)| *other != i);
        self.pending.push_front((i, Some(file)));
    }

    // Poll only while a compiler is running. The input channel remains
    // independent so a stuck child cannot keep stdio alive after EOF.
    pub fn poll(&mut self, server: &mut Server) -> bool {
        if !self.ready {
            return false;
        }
        if let Some(job) = &mut self.job {
            if !job.done(server) {
                return true;
            }
            self.job = None;
        }
        while let Some((i, saved)) = self.pending.pop_front() {
            if let Some(job) = self.start(server, i, saved) {
                self.job = Some(job);
                return true;
            }
        }
        false
    }

    fn start(&self, server: &mut Server, i: usize, saved: Option<PathBuf>) -> Option<Job> {
        let folder = &self.folders[i];
        let root = &folder.path;
        let (entrypoint, flags) = server.reflection_inputs(&folder.uri)?;
        let file = entry(root, entrypoint, saved)?;
        if self.owner(&file) != Some(i)
            || file
                .strip_prefix(root)
                .ok()?
                .components()
                .any(|c| c == std::path::Component::ParentDir)
            || file
                .ancestors()
                .take_while(|p| *p != root)
                .any(Path::is_symlink)
        {
            return None;
        }
        let mut input = fs::File::open(&file).ok()?;
        let mut command = folder.build(
            &self.folders,
            flags,
            &[
                "--no-codegen",
                "--no-debug",
                "--no-color",
                "--format",
                "json",
            ],
        )?;
        let uri = folder.uri.clone();
        let ticket = server.request(
            json!({"method":"microlite/beginExpansions","id":0,"params":{"rootUri":uri}}),
        )?["result"]
            .as_u64()?;
        let marker = format!("MICROLITE_{:016x}_", RandomState::new().hash_one(ticket));
        let prefix = format!(
            "{}/",
            root.to_str()?.replace('\\', "/").trim_end_matches('/')
        );
        let suffix = include_str!("../extension/expansions.cr")
            .replace("\"MICROLITE_MACRO_RECORD\"", &json!(marker).to_string())
            .replace(
                "\"MICROLITE_PROJECT_ROOT\"",
                &json!(prefix).to_string().replace("#{", "\\#{"),
            );
        let mut child = command
            .arg("--stdin-filename")
            .arg(&file)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut stdin = child.stdin.take()?;
        let stdout = child.stdout.take()?;
        thread::spawn(move || {
            if io::copy(&mut input, &mut stdin).is_ok() {
                let _ = writeln!(stdin, "\n\n{suffix}");
            }
        });
        let root = root.to_owned();
        let (tx, result) = mpsc::channel();
        thread::spawn(move || {
            if let Some(records) = records(stdout, &marker, &root) {
                let _ = tx.send(json!({"method":"microlite/expansions","params":{"rootUri":uri,"ticket":ticket,"records":records}}));
            }
        });
        Some(Job {
            folder: i,
            child,
            result,
            started: Instant::now(),
        })
    }
}

struct Job {
    folder: usize,
    child: Child,
    result: mpsc::Receiver<Value>,
    started: Instant,
}

impl Job {
    fn done(&mut self, server: &mut Server) -> bool {
        if self.started.elapsed() > Duration::from_secs(60) {
            return true;
        }
        match self.child.try_wait() {
            Ok(None) => return false,
            // Crystal can emit all declarations before reporting a later
            // semantic error. Keep those records, but never accept a crash.
            Ok(Some(status)) if matches!(status.code(), Some(0 | 1)) => {
                match self.result.try_recv() {
                    Ok(message) => {
                        server.request(message);
                    }
                    Err(mpsc::TryRecvError::Empty) => return false,
                    Err(mpsc::TryRecvError::Disconnected) => {}
                }
            }
            _ => {}
        }
        true
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        stop(&mut self.child);
    }
}

// Both the compiler and a generator may spawn a subprocess that holds the
// output pipe open. Cancel the process tree while the leader still owns its ID.
pub(super) fn stop(child: &mut Child) {
    if !matches!(child.try_wait(), Ok(None)) {
        return;
    }
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn killpg(group: i32, signal: i32) -> i32;
        }
        // SAFETY: spawned with process_group(0). Its positive ID denotes the
        // child's own group, and the parent has not reaped the child.
        if let Ok(group) = i32::try_from(child.id())
            && group > 1
        {
            unsafe {
                killpg(group, 9);
            }
        }
    }
    #[cfg(windows)]
    if let Some(root) = env::var_os("SystemRoot")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        let _ = std::process::Command::new(root.join("System32").join("taskkill.exe"))
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn records(output: impl Read, marker: &str, root: &Path) -> Option<Vec<Value>> {
    const LIMIT: u64 = 4 * 1024 * 1024;
    let mut bytes = vec![];
    output.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > LIMIT {
        return None;
    }
    let mut rows = vec![];
    for line in bytes.split(|b| *b == b'\n') {
        let Some(row) = line.strip_prefix(marker.as_bytes()) else {
            continue;
        };
        let Ok((path, line, col, owner, text)) =
            serde_json::from_slice::<(PathBuf, u64, u64, String, String)>(row)
        else {
            continue;
        };
        if line == 0
            || col == 0
            || !source(&path, true)
            || !path.starts_with(root)
            || path
                .components()
                .any(|c| c == std::path::Component::ParentDir)
        {
            continue;
        }
        if rows.len() == 32768 {
            return None;
        }
        let uri = Url::from_file_path(path).ok()?;
        rows.push(json!([uri.as_str(), line, col, owner, text]));
    }
    Some(rows)
}

// Match the editor's checks.cjs. Crystal supplies platform defines itself.
const TARGET_FLAGS: &str = "unix darwin linux win32 windows android solaris bsd freebsd netbsd openbsd dragonfly wasm wasi wasip1 wasip2 x86_64 i386 aarch64 arm armhf wasm32 avr bits16 bits32 bits64 msvc gnu musl apple";

fn entry(root: &Path, configured: Option<&str>, saved: Option<PathBuf>) -> Option<PathBuf> {
    if let Some(name) = configured.filter(|s| !s.is_empty()) {
        let file = root.join(name.replace('\\', "/"));
        return (file.starts_with(root) && file.is_file() && source(&file, true)).then_some(file);
    }
    if saved
        .as_ref()
        .is_some_and(|p| p.to_string_lossy().ends_with("_spec.cr"))
    {
        return saved.filter(|p| p.is_file());
    }
    for name in [
        "src/entrypoint.cr",
        "src/main.cr",
        &format!("src/{}.cr", root.file_name()?.to_str()?),
        "main.cr",
    ] {
        let file = root.join(name);
        if file.is_file() {
            return Some(file);
        }
    }
    saved.filter(|p| source(p, true) && p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Reuse the test executable so Windows CI exercises the native cancellation
    // path without a shell or Crystal. Only the grandchild announces readiness.
    #[test]
    #[cfg(any(unix, windows))]
    fn stopping_a_native_build_closes_descendant_output() {
        use std::{io::BufRead, process::Command};

        let mut command = Command::new(env::current_exe().unwrap());
        command.args([
            "--exact",
            "native_macros::tests::stopping_a_native_build_closes_descendant_output",
            "--nocapture",
        ]);
        const ROLE: &str = "MICROLITE_TEST_BUILD_ROLE";
        match env::var(ROLE).as_deref() {
            Ok("compiler") => {
                command.env(ROLE, "macro").status().unwrap();
                return;
            }
            Ok("macro") => {
                writeln!(io::stdout(), "macro ready").unwrap();
                thread::sleep(Duration::from_secs(20));
                return;
            }
            _ => {}
        }

        #[cfg(unix)]
        command.process_group(0);
        let mut compiler = command
            .env(ROLE, "compiler")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let pipe = compiler.stdout.take().unwrap();
        let (send, receive) = mpsc::channel();
        thread::spawn(move || {
            for line in io::BufReader::new(pipe).lines() {
                if line.unwrap().ends_with("macro ready") {
                    send.send("ready").unwrap();
                }
            }
            send.send("closed").unwrap();
        });
        let timeout = Duration::from_secs(5);
        let started = receive.recv_timeout(timeout);
        stop(&mut compiler);
        assert_eq!(started.unwrap(), "ready");
        assert_eq!(receive.recv_timeout(timeout).unwrap(), "closed");
    }

    #[test]
    fn only_marked_workspace_records_are_accepted_and_output_is_bounded() {
        let root = env::temp_dir().join("example with spaces");
        let source = root.join("main.cr");
        let valid = json!([source, 2, 3, "Owner", "def item; end"]);
        let mut data = format!("{valid}\nother{valid}\nmarker[bad]\nmarker{valid}\r\n");
        for bad in [
            json!([source, 0, 3, "Owner", ""]),
            json!([source, 2, 3, "Owner"]),
            json!([root.join("template.ecr"), 2, 3, "Owner", ""]),
            json!([root.join("../outside.cr"), 2, 3, "Owner", ""]),
            json!([
                root.with_extension("suffix").join("main.cr"),
                2,
                3,
                "Owner",
                ""
            ]),
        ] {
            data.push_str(&format!("marker{bad}\n"));
        }
        assert_eq!(
            records(data.as_bytes(), "marker", &root).unwrap(),
            vec![json!([
                Url::from_file_path(&source).unwrap().as_str(),
                2,
                3,
                "Owner",
                "def item; end"
            ])]
        );
        assert!(records(io::repeat(b'x'), "marker", &root).is_none());
    }
}
