//! Native host for trusted run macros. The engine owns invocation results.
//! One child at a time either builds a private executable or captures its
//! output. A save cancels work for that folder before retiring its tickets.
use super::{Server, Value, json, native_inputs::reply, native_macros::Folder, source};
use std::{
    collections::{BTreeMap, VecDeque, hash_map::RandomState},
    env, fs,
    hash::BuildHasher,
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant, SystemTime},
};

#[derive(Default)]
pub(super) struct Generators {
    pub folders: Vec<Folder>,
    pub ready: bool,
    pending: VecDeque<Call>,
    active: Option<Job>,
    binaries: BTreeMap<Program, Binary>,
    check: Option<Instant>,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Program {
    folder: usize,
    path: PathBuf,
    flags: Vec<String>,
}

struct Call {
    ticket: u64,
    program: Program,
    argv: Vec<String>,
}

struct Binary {
    path: PathBuf,
    modified: SystemTime,
}

impl Binary {
    fn new(modified: SystemTime) -> Option<Self> {
        let nonce = RandomState::new().hash_one(std::process::id());
        let path = env::temp_dir().join(format!("microlite-run-{nonce:016x}"));
        let mut dir = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            dir.mode(0o700);
        }
        dir.create(&path).ok()?;
        Some(Self {
            path: path.join(format!("generator{}", env::consts::EXE_SUFFIX)),
            modified,
        })
    }
}

impl Drop for Binary {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.path.parent().unwrap());
    }
}

enum Phase {
    Build(Binary),
    Run(mpsc::Receiver<String>),
}

struct Job {
    child: Process,
    phase: Phase,
    call: Call,
}

struct Process {
    child: Child,
    deadline: Instant,
}

impl Drop for Process {
    fn drop(&mut self) {
        super::native_macros::stop(&mut self.child);
    }
}

impl Process {
    fn start(mut command: Command, build: bool) -> Option<Self> {
        let child = command
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(if build { Stdio::null() } else { Stdio::piped() })
            .spawn()
            .ok()?;
        Some(Self {
            child,
            deadline: Instant::now() + Duration::from_secs(if build { 60 } else { 10 }),
        })
    }
}

fn modified(folder: &Folder, path: &Path) -> Option<SystemTime> {
    if !source(path, true)
        || path
            .ancestors()
            .take_while(|p| *p != folder.path)
            .any(Path::is_symlink)
    {
        return None;
    }
    let meta = path.metadata().ok()?;
    meta.is_file().then_some(())?;
    meta.modified().ok()
}

impl Generators {
    fn owner(&self, path: &Path) -> Option<usize> {
        self.folders.iter().position(|f| path.starts_with(&f.path))
    }

    pub fn dirty(&self, server: &Server, path: &Path) -> bool {
        self.owner(path)
            .is_some_and(|i| server.workspace_dirty(&self.folders[i].uri))
    }

    pub fn queue(
        &mut self,
        server: &Server,
        ticket: u64,
        req: &Value,
        path: PathBuf,
        root: &Path,
    ) -> Option<()> {
        let folder = self.owner(&path)?;
        let project = &self.folders[folder];
        if !self.ready
            || self.pending.len() >= 128
            || project.path != root
            || !req["crystalVersion"].is_null()
            || server.workspace_dirty(&project.uri)
        {
            return None;
        }
        // Require a valid, unpinned program, just like saved reflection.
        let (_, flags) = server.reflection_inputs(&project.uri)?;
        let argv = req["argv"]
            .as_array()?
            .iter()
            .map(|s| s.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()?;
        self.pending.push_back(Call {
            ticket,
            program: Program {
                folder,
                path,
                flags: flags.to_vec(),
            },
            argv,
        });
        Some(())
    }

    pub fn cancel(&mut self, ticket: u64) {
        if self
            .active
            .as_ref()
            .is_some_and(|j| j.call.ticket == ticket)
        {
            self.active = None;
        }
        self.pending.retain(|c| c.ticket != ticket);
    }

    pub fn invalidate(&mut self, server: &mut Server, path: &Path, rebuild: bool) {
        let Some(i) = self.owner(path) else { return };
        if self
            .active
            .as_ref()
            .is_some_and(|j| j.call.program.folder == i)
        {
            self.active = None;
        }
        self.pending.retain(|c| c.program.folder != i);
        if rebuild {
            self.binaries.retain(|p, _| p.folder != i);
        }
        server.request(
            json!({"method":"microlite/invalidateRuns","params":{"rootUri":self.folders[i].uri}}),
        );
    }

    pub fn wait(&self) -> Option<Duration> {
        if self.active.is_some() || !self.pending.is_empty() {
            Some(Duration::from_millis(25))
        } else if !self.binaries.is_empty() {
            Some(self.check?.saturating_duration_since(Instant::now()))
        } else {
            None
        }
    }

    fn start(&mut self, server: &Server, call: Call) -> Option<Job> {
        let p = &call.program;
        let folder = &self.folders[p.folder];
        if server.workspace_dirty(&folder.uri) {
            return None;
        }
        let changed = modified(folder, &p.path)?;
        if let Some(binary) = self.binaries.get(p).filter(|b| b.modified == changed) {
            let mut command = Command::new(&binary.path);
            command.current_dir(&folder.path).args(&call.argv);
            #[cfg(unix)]
            std::os::unix::process::CommandExt::process_group(&mut command, 0);
            let mut child = Process::start(command, false)?;
            let stdout = child.child.stdout.take()?;
            let (tx, rx) = mpsc::channel();
            thread::spawn(move || {
                const LIMIT: u64 = 64 * 1024;
                let mut text = String::new();
                if stdout.take(LIMIT + 1).read_to_string(&mut text).is_ok()
                    && text.len() as u64 <= LIMIT
                {
                    let _ = tx.send(text);
                }
            });
            return Some(Job {
                call,
                phase: Phase::Run(rx),
                child,
            });
        }
        let binary = Binary::new(changed)?;
        let mut command = folder.build(&self.folders, &p.flags, &["--no-debug", "--no-color"])?;
        command.arg(&p.path).arg("-o").arg(&binary.path);
        let child = Process::start(command, true)?;
        Some(Job {
            call,
            phase: Phase::Build(binary),
            child,
        })
    }

    pub fn poll(&mut self, server: &mut Server) -> bool {
        if self.folders.is_empty() {
            return false;
        }
        let mut changed = false;
        if self.check.is_none_or(|t| t <= Instant::now()) {
            self.check = Some(Instant::now() + Duration::from_millis(500));
            if let Some((p, _)) = self
                .binaries
                .iter()
                .find(|(p, b)| modified(&self.folders[p.folder], &p.path) != Some(b.modified))
            {
                self.invalidate(server, &p.path.clone(), true);
                changed = true;
            }
        }
        if let Some(job) = self.active.take() {
            changed |= self.finish(server, job);
        }
        if self.active.is_none()
            && let Some(call) = self.pending.pop_front()
        {
            let ticket = call.ticket;
            self.active = self.start(server, call);
            if self.active.is_none() {
                reply(server, ticket, "unavailable", None);
                changed = true;
            }
        }
        changed
    }

    fn finish(&mut self, server: &mut Server, mut job: Job) -> bool {
        let status = job.child.child.try_wait();
        if Instant::now() < job.child.deadline {
            match status {
                Ok(None) => {
                    self.active = Some(job);
                    return false;
                }
                Ok(Some(exit)) if exit.success() => match job.phase {
                    Phase::Build(binary) => {
                        let p = &job.call.program;
                        if binary.path.is_file()
                            && !binary.path.is_symlink()
                            && modified(&self.folders[p.folder], &p.path) == Some(binary.modified)
                        {
                            if self.binaries.len() >= 32 {
                                self.binaries.pop_first();
                            }
                            self.binaries.insert(p.clone(), binary);
                            self.pending.push_front(job.call);
                            return false;
                        }
                    }
                    Phase::Run(ref rx) => match rx.try_recv() {
                        Ok(out) => {
                            reply(server, job.call.ticket, "file", Some(&out));
                            return true;
                        }
                        Err(mpsc::TryRecvError::Empty) => {
                            self.active = Some(job);
                            return false;
                        }
                        Err(_) => {}
                    },
                },
                _ => {}
            }
        }
        reply(server, job.call.ticket, "error", None);
        true
    }
}
