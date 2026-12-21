//! Poll the kernel synchronously at the start of a request. A background
//! channel could still be empty immediately after an agent writes a file.
//! A directory event, lost watch or ambiguous identity requires a fresh walk.
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(super) struct Watch {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    queue: Option<platform::Queue>,
    paths: HashMap<i32, Option<PathBuf>>,
}

impl Watch {
    pub fn start() -> Self {
        Self {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            queue: platform::Queue::new(),
            paths: HashMap::new(),
        }
    }

    pub fn observe(&mut self, path: &Path, file: bool) {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if let Some(queue) = &mut self.queue {
            // Bound descriptor use even in trees of empty directories.
            if self.paths.len() < 12_000
                && let Some(key) = queue.add(path, file)
                && self
                    .paths
                    .insert(key, file.then(|| path.to_owned()))
                    .is_none()
            {
                return;
            }
            *self = Self::default();
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let _ = (path, file);
    }

    pub fn changes(&self) -> Option<HashSet<PathBuf>> {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            let mut paths = HashSet::new();
            self.queue.as_ref()?.drain(|key| {
                paths.insert(self.paths.get(&key)?.clone()?);
                Some(())
            })?;
            Some(paths)
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            let _ = &self.paths;
            None
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::{
        fs::File,
        os::{
            fd::{AsRawFd, FromRawFd, OwnedFd},
            unix::fs::OpenOptionsExt,
        },
        path::Path,
        ptr,
    };

    pub struct Queue {
        fd: OwnedFd,
        files: Vec<File>,
    }

    impl Queue {
        pub fn new() -> Option<Self> {
            // SAFETY: kqueue returns a fresh descriptor on success.
            let fd = unsafe { libc::kqueue() };
            if fd < 0 {
                return None;
            }
            Some(Self {
                fd: unsafe { OwnedFd::from_raw_fd(fd) },
                files: vec![],
            })
        }

        pub fn add(&mut self, path: &Path, _: bool) -> Option<i32> {
            let file = File::options()
                .read(true)
                .custom_flags(libc::O_EVTONLY | libc::O_NOFOLLOW)
                .open(path)
                .ok()?;
            let key = file.as_raw_fd();
            let change = libc::kevent64_s {
                ident: key as u64,
                filter: libc::EVFILT_VNODE,
                flags: libc::EV_ADD | libc::EV_CLEAR,
                fflags: libc::NOTE_WRITE
                    | libc::NOTE_ATTRIB
                    | libc::NOTE_DELETE
                    | libc::NOTE_RENAME
                    | libc::NOTE_REVOKE,
                data: 0,
                udata: 0,
                ext: [0; 2],
            };
            // SAFETY: one initialized change, no output. Retain the file
            // until the queue is dropped so its descriptor cannot be reused.
            if unsafe {
                libc::kevent64(
                    self.fd.as_raw_fd(),
                    &change,
                    1,
                    ptr::null_mut(),
                    0,
                    0,
                    ptr::null(),
                )
            } != 0
            {
                return None;
            }
            self.files.push(file);
            Some(key)
        }

        pub fn drain(&self, mut visit: impl FnMut(i32) -> Option<()>) -> Option<()> {
            let timeout = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            let mut events = [std::mem::MaybeUninit::<libc::kevent64_s>::uninit(); 64];
            // SAFETY: the supplied capacity matches the buffer. Only the
            // initialized prefix indicated by the return value is read.
            let count = unsafe {
                libc::kevent64(
                    self.fd.as_raw_fd(),
                    ptr::null(),
                    0,
                    events.as_mut_ptr().cast(),
                    events.len() as i32,
                    0,
                    &timeout,
                )
            };
            if count < 0 || count as usize == events.len() {
                return None;
            }
            for event in &events[..count as usize] {
                let event = unsafe { event.assume_init_ref() };
                if event.flags & (libc::EV_ERROR | libc::EV_EOF) != 0
                    || event.fflags & (libc::NOTE_DELETE | libc::NOTE_RENAME | libc::NOTE_REVOKE)
                        != 0
                {
                    return None;
                }
                visit(event.ident as i32)?;
            }
            Some(())
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::{
        ffi::CString,
        fs::File,
        io::{ErrorKind, Read},
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::ffi::OsStrExt,
        },
        path::Path,
    };

    pub struct Queue(File);

    impl Queue {
        pub fn new() -> Option<Self> {
            // SAFETY: inotify_init1 returns a fresh descriptor on success.
            let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
            if fd < 0 {
                return None;
            }
            Some(Self(unsafe { File::from_raw_fd(fd) }))
        }
        pub fn add(&mut self, path: &Path, file: bool) -> Option<i32> {
            let path = CString::new(path.as_os_str().as_bytes()).ok()?;
            let events = libc::IN_DONT_FOLLOW
                | libc::IN_DELETE_SELF
                | libc::IN_MOVE_SELF
                | libc::IN_ATTRIB
                | if file {
                    libc::IN_MODIFY
                } else {
                    libc::IN_ONLYDIR | libc::IN_CREATE | libc::IN_DELETE | libc::IN_MOVE
                };
            // SAFETY: path is NUL-terminated and lives through the call.
            let wd = unsafe { libc::inotify_add_watch(self.0.as_raw_fd(), path.as_ptr(), events) };
            (wd >= 0).then_some(wd)
        }
        pub fn drain(&self, mut visit: impl FnMut(i32) -> Option<()>) -> Option<()> {
            let mut buffer = [0u8; 4096];
            // File notifications have a fixed size. Any directory event
            // (with a variable-length name) triggers a membership rescan.
            let mut fd = &self.0;
            for _ in 0..8 {
                let n = match fd.read(&mut buffer) {
                    Err(e) if e.kind() == ErrorKind::WouldBlock => return Some(()),
                    Err(_) | Ok(0) => return None,
                    Ok(n) => n,
                };
                let (events, tail) =
                    buffer[..n].as_chunks::<{ size_of::<libc::inotify_event>() }>();
                if !tail.is_empty() {
                    return None;
                }
                for event in events {
                    let wd = i32::from_ne_bytes(event[..4].try_into().ok()?);
                    let mask = u32::from_ne_bytes(event[4..8].try_into().ok()?);
                    if mask & !(libc::IN_MODIFY | libc::IN_ATTRIB) != 0 {
                        return None;
                    }
                    visit(wd)?;
                }
            }
            None
        }
    }
}
