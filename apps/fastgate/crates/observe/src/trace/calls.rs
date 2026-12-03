//! Each supported syscall either records what it can read or supplies proof it is housekeeping.

use super::{Access, Parsed, Sharing, fields};
use crate::{InputKind as Kind, Presence, Unkeyable};
use std::path::{Path, PathBuf};

pub(super) fn record(
    trace: &mut Parsed,
    pid: u32,
    name: &str,
    args: &[&str],
    result: &str,
) -> Option<()> {
    let call = Call { pid, args, result };
    match name {
        "open" => call.open(trace, None, 0, 1),
        "openat" | "openat2" => call.open(trace, Some(0), 1, 2),
        "execve" => call.exec(trace, None, 0),
        "execveat" => call.exec(trace, Some(0), 1),
        "chdir" => call.chdir(trace, None, 0),
        "fchdir" => call.chdir(trace, Some(0), 0),
        "stat" | "stat64" | "lstat" | "lstat64" | "access" | "readlink" | "statfs" | "statfs64"
        | "getxattr" | "lgetxattr" | "listxattr" | "llistxattr" => {
            call.path_read(trace, Kind::Metadata, None, 0)
        }
        "statx" if trace.ordinary.is_some() && call.statx_availability_probe() => Some(()),
        "newfstatat" | "fstatat64" | "statx" | "faccessat" | "faccessat2" | "readlinkat" => {
            call.path_read(trace, Kind::Metadata, Some(0), 1)
        }
        "fstat" | "fstat64" | "fstatfs" | "fstatfs64" | "fgetxattr" | "flistxattr" => {
            call.fd_read(trace, Kind::Metadata, 0)
        }
        "getdents" | "getdents64" => call.fd_read(trace, Kind::DirectoryListing, 0),
        "read" | "readv" | "pread64" | "preadv" | "preadv2" | "splice" | "copy_file_range" => {
            call.fd_read(trace, Kind::Content, 0)
        }
        "sendfile" | "sendfile64" => call.fd_read(trace, Kind::Content, 1),
        "mmap" | "mmap2" if call.arg(3)?.contains("MAP_ANON") => Some(()),
        "mmap" | "mmap2" => call.fd_read(trace, Kind::Content, 4),
        "pipe" | "pipe2" => call.pipe(trace),
        "clone" | "clone3" | "fork" | "vfork" => call.spawn(trace),
        "sched_getaffinity" | "sched_setaffinity" if trace.ordinary.is_some() => Some(()),
        "sched_getaffinity" => call.affinity(trace),
        "connect" | "accept" | "accept4" | "sendto" | "recvfrom" | "sendmsg" | "recvmsg"
        | "sendmmsg" | "recvmmsg" => {
            if trace.ordinary.is_none() {
                trace.faults.insert(Unkeyable::Network);
            }
            Some(())
        }
        "io_uring_setup" | "io_uring_enter" | "io_uring_register" if call.success() => {
            trace.faults.insert(Unkeyable::IoUring);
            Some(())
        }
        "getcwd" | "exit" | "exit_group" | "wait4" | "waitid" | "waitpid" | "kill" | "tkill"
        | "tgkill" | "pidfd_send_signal" | "socket" | "socketpair" | "bind" | "listen"
        | "shutdown" | "getsockname" | "getpeername" | "setsockopt" | "getsockopt"
        | "io_uring_setup" | "io_uring_enter" | "io_uring_register" => Some(()),
        "prctl" if !call.arg(0)?.contains("SECCOMP") => Some(()),
        "ioctl" if call.result.starts_with("-1 ENOTTY") => Some(()),
        "ioctl" if trace.ordinary.is_some() && call.local_pipe_nonblocking(trace) => Some(()),
        "mkdir" => call.mkdir(trace, None, 0),
        "mkdirat" => call.mkdir(trace, Some(0), 1),
        "rmdir" | "unlink" | "creat" | "chmod" | "truncate" => call.path_write(trace, None, 0),
        "unlinkat" | "fchmodat" | "fchmodat2" => call.path_write(trace, Some(0), 1),
        "rename" | "link" => {
            call.path_write(trace, None, 0)?;
            call.path_write(trace, None, 1)
        }
        "renameat" | "renameat2" | "linkat" => {
            call.path_write(trace, Some(0), 1)?;
            call.path_write(trace, Some(2), 3)
        }
        "symlink" => call.path_write(trace, None, 1),
        "symlinkat" => call.path_write(trace, Some(1), 2),
        // Unknown syscall names are fixed by strace, never derived from a trace argument.
        _ if name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_') =>
        {
            trace
                .faults
                .insert(Unkeyable::UnsupportedOperation(name.to_owned()));
            Some(())
        }
        _ => None,
    }
}

pub(super) struct Call<'a> {
    pid: u32,
    args: &'a [&'a str],
    result: &'a str,
}

impl Call<'_> {
    fn affinity(&self, trace: &mut Parsed) -> Option<()> {
        let target = self.arg(0)?.parse::<u32>().ok()?;
        if target != 0 && target != self.pid {
            trace.faults.insert(Unkeyable::UnsupportedOperation(
                "another task's cpu affinity".into(),
            ));
            return Some(());
        }
        let length = self
            .result
            .parse::<usize>()
            .ok()
            .filter(|length| *length > 0)?;
        let mask = self.arg(2)?.strip_prefix('[')?.strip_suffix(']')?;
        let cpus = mask
            .split_ascii_whitespace()
            .map(str::parse::<u32>)
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        if cpus.is_empty()
            || cpus.windows(2).any(|pair| pair[0] >= pair[1])
            || *cpus.last()? as usize / 8 >= length
        {
            return None;
        }
        if trace.affinity.as_ref().is_some_and(|known| known != &cpus) {
            return None;
        }
        trace.affinity = Some(cpus);
        Some(())
    }

    fn local_pipe_nonblocking(&self, trace: &Parsed) -> bool {
        // FIONBIO only updates an open file description's own flags. Require the
        // same observed pipe provenance that is needed to credit a pipe read.
        self.result == "0"
            && self.args.len() == 3
            && self.arg(1) == Some("FIONBIO")
            && matches!(self.arg(2), Some("[0]" | "[1]"))
            && self
                .arg(0)
                .and_then(pipe_identity)
                .is_some_and(|id| trace.pipes.contains(&id))
    }

    fn statx_availability_probe(&self) -> bool {
        // libc probes for kernel support with invalid pointers. EFAULT observes the API,
        // with no path lookup or returned file metadata.
        self.arg(1) == Some("NULL")
            && self.arg(4) == Some("NULL")
            && self.result.starts_with("-1 EFAULT ")
    }

    fn arg(&self, i: usize) -> Option<&str> {
        self.args.get(i).copied()
    }

    fn success(&self) -> bool {
        !self.result.starts_with('-') && !self.result.starts_with('?')
    }

    fn presence(&self) -> Presence {
        if self.success() || self.result.starts_with("-1 EEXIST ") {
            Presence::Present
        } else if self.result.starts_with("-1 ENOENT ") {
            Presence::Missing
        } else {
            Presence::Unknown
        }
    }

    fn path(&self, trace: &Parsed, dir: Option<usize>, idx: usize) -> Option<PathBuf> {
        let path = PathBuf::from(fields::quoted(self.arg(idx)?)?);
        if path.is_absolute() {
            return Some(path);
        }
        let base = match dir {
            Some(n) if trace.ordinary.is_some() && self.arg(n) == Some("AT_FDCWD") => {
                trace.cwd.get(&self.pid)?.clone()
            }
            Some(n) => fd_path(self.arg(n)?)?,
            None => trace.cwd.get(&self.pid)?.clone(),
        };
        if trace.ordinary.is_some() && path.as_os_str().is_empty() {
            Some(base)
        } else {
            Some(base.join(path))
        }
    }

    fn path_read(
        &self,
        trace: &mut Parsed,
        kind: Kind,
        dir: Option<usize>,
        idx: usize,
    ) -> Option<()> {
        trace.access(Access {
            kind,
            path: self.path(trace, dir, idx)?,
            resolved: None,
            presence: self.presence(),
        });
        Some(())
    }

    fn path_write(&self, trace: &mut Parsed, dir: Option<usize>, idx: usize) -> Option<()> {
        let path = self.path(trace, dir, idx)?;
        if trace.mutation(&path) {
            return Some(());
        }
        self.path_read(trace, Kind::Metadata, dir, idx)
    }

    fn fd_read(&self, trace: &mut Parsed, kind: Kind, idx: usize) -> Option<()> {
        let fd = self.arg(idx)?;
        if trace.ordinary.is_some()
            && descriptor_identity(fd).is_some_and(|id| trace.generated_descriptors.contains(id))
        {
            return Some(());
        }
        if !self.success() {
            if trace.ordinary.is_some() {
                return Some(());
            }
            trace.faults.insert(Unkeyable::UnverifiedDescriptor);
        }
        if let Some(path) = fd_path(fd) {
            let presence = if self.success() {
                Presence::Present
            } else {
                Presence::Unknown
            };
            trace.access(Access {
                kind,
                path: path.clone(),
                resolved: Some(path),
                presence,
            });
        } else if fd.contains("<TCP") || fd.contains("<UDP") || fd.contains("<UNIX") {
            if trace.ordinary.is_none() {
                trace.faults.insert(Unkeyable::Network);
            }
        } else if self.success()
            && !(trace.ordinary.is_some() && kind == Kind::Content && self.result == "0")
            && !pipe_identity(fd).is_some_and(|id| trace.pipes.contains(&id))
        {
            trace.faults.insert(Unkeyable::UnverifiedDescriptor);
        }
        Some(())
    }

    fn pipe(&self, trace: &mut Parsed) -> Option<()> {
        if self.success() {
            let endpoints = self.arg(0)?.strip_prefix('[')?.strip_suffix(']')?;
            let (reader, writer) = endpoints.split_once(',')?;
            let pipe = pipe_identity(reader)?;
            if pipe_identity(writer)? != pipe || !trace.pipes.insert(pipe) {
                return None;
            }
        }
        Some(())
    }

    fn mkdir(&self, trace: &mut Parsed, dir: Option<usize>, idx: usize) -> Option<()> {
        let path = self.path(trace, dir, idx)?;
        if !self.success() || !trace.create(&path) {
            trace.access(Access {
                kind: Kind::Metadata,
                path,
                resolved: None,
                presence: self.presence(),
            });
        }
        Some(())
    }

    fn open(&self, trace: &mut Parsed, dir: Option<usize>, idx: usize, flags: usize) -> Option<()> {
        let Some(path) = self.path(trace, dir, idx) else {
            if trace.ordinary.is_some() && trace.gap.is_none() {
                trace.gap = Some("an openat pathname or directory descriptor".into());
            }
            return None;
        };
        let flags = self.arg(flags)?;
        let resolved = self.success().then(|| fd_path(self.result)).flatten();
        if self.success() && resolved.is_none() {
            if trace.ordinary.is_some() {
                if flags.contains("O_TMPFILE") {
                    return self.temporary_open(trace, &path);
                }
                if crate::ordinary::ignored(&path) || trace.generated_path(&path) {
                    return Some(());
                }
                trace.gap.get_or_insert_with(|| {
                    "an openat result without a named file descriptor".into()
                });
            }
            return None;
        }
        if flags.contains("O_CREAT")
            && flags.contains("O_EXCL")
            && resolved.as_ref() == Some(&path)
            && trace.create(&path)
        {
            return Some(());
        }
        let kind = if self.success() && flags.contains("O_DIRECTORY") {
            Kind::DirectoryListing
        } else if !self.success()
            || flags.contains("O_PATH")
            || flags.contains("O_WRONLY")
            || flags.contains("O_TRUNC")
            || flags.contains("O_EXCL")
        {
            Kind::Metadata
        } else {
            Kind::Content
        };
        trace.access(Access {
            kind,
            path,
            resolved,
            presence: self.presence(),
        });
        Some(())
    }

    fn temporary_open(&self, trace: &mut Parsed, directory: &Path) -> Option<()> {
        let deleted = self.result.trim().strip_suffix(">(deleted)");
        if let Some((fd, path)) = deleted.and_then(|entry| entry.split_once('<')) {
            let _ = fd.parse::<u32>().ok()?;
            let path = PathBuf::from(fields::decode(path)?);
            let inode = path.file_name()?.to_str()?.strip_prefix('#')?;
            let in_scratch = trace
                .scratch
                .as_ref()
                .is_some_and(|root| directory.starts_with(root));
            // O_TMPFILE proves creation here. Later events need separate proof
            // because the fd and its printed path can be reused.
            return (path.is_absolute()
                && path.parent()? == directory
                && !inode.is_empty()
                && inode.bytes().all(|byte| byte.is_ascii_digit())
                && !crate::forbidden(directory)
                && (in_scratch || trace.generated_path(directory)))
            .then_some(());
        }
        let identity = descriptor_identity(self.result)?;
        trace.generated_descriptors.insert(identity.to_owned());
        Some(())
    }

    fn exec(&self, trace: &mut Parsed, dir: Option<usize>, idx: usize) -> Option<()> {
        let path = self.path(trace, dir, idx)?;
        if path.file_name().is_some_and(|n| n == "docker") {
            trace.faults.insert(Unkeyable::Docker);
        }
        let kind = if self.success() {
            Kind::Executable
        } else {
            Kind::Metadata
        };
        let resolved = dir
            .filter(|_| {
                self.success()
                    && self.arg(idx) == Some("\"\"")
                    && self
                        .arg(4)
                        .is_some_and(|flags| flags.split('|').any(|flag| flag == "AT_EMPTY_PATH"))
            })
            .and_then(|fd| fd_path(self.arg(fd)?));
        trace.access(Access {
            kind,
            path,
            resolved,
            presence: self.presence(),
        });
        Some(())
    }

    pub(super) fn write_context(
        trace: &mut Parsed,
        pid: u32,
        name: &str,
        args: &[&str],
        result: &str,
        sharing: Sharing,
    ) -> Option<()> {
        let call = Call { pid, args, result };
        match name {
            "clone" | "clone3" | "fork" | "vfork" => call.spawn(trace),
            "chdir" | "fchdir" if call.success() => {
                let arg = call.arg(0)?;
                let path = if name == "fchdir" {
                    if sharing.files {
                        return None;
                    }
                    Some(fd_path(arg)?)
                } else {
                    let path = PathBuf::from(fields::quoted(arg)?);
                    if path.is_absolute() {
                        Some(path)
                    } else {
                        trace.write_cwd(pid).map(|cwd| cwd.join(path))
                    }
                };
                trace.change_write_cwd(pid, path, sharing.cwd);
                Some(())
            }
            "chdir" | "fchdir" => Some(()),
            _ => None,
        }
    }

    fn chdir(&self, trace: &mut Parsed, dir: Option<usize>, idx: usize) -> Option<()> {
        let path = if dir.is_some() {
            fd_path(self.arg(idx)?)?
        } else {
            self.path(trace, dir, idx)?
        };
        let kind = if self.success() {
            // Input evidence cannot bind a relative read to a changed name.
            if trace.ordinary.is_none() && trace.live.len() > 1 {
                trace.incomplete();
            }
            if dir.is_some() {
                trace.cwd.insert(self.pid, path.clone());
            } else {
                trace.cwd.remove(&self.pid);
            }
            Kind::WorkingDirectory
        } else {
            Kind::Metadata
        };
        let resolved = (self.success() && dir.is_some()).then(|| path.clone());
        trace.access(Access {
            kind,
            path,
            resolved,
            presence: self.presence(),
        });
        Some(())
    }

    fn spawn(&self, trace: &mut Parsed) -> Option<()> {
        if self.success() {
            let flag = |name| self.args.iter().any(|arg| arg.contains(name));
            if flag("CLONE_UNTRACED") {
                return None;
            }
            let child: u32 = self.result.split_whitespace().next()?.parse().ok()?;
            trace.birth(
                self.pid,
                child,
                Sharing {
                    cwd: flag("CLONE_FS"),
                    files: flag("CLONE_FILES"),
                    threads: flag("CLONE_THREAD"),
                },
            )?;
        }
        Some(())
    }
}

fn fd_path(fd: &str) -> Option<PathBuf> {
    let path = PathBuf::from(fields::decode(fields::annotation(fd)?)?);
    (!path.as_os_str().as_encoded_bytes().ends_with(b" (deleted)") && path.is_absolute())
        .then_some(path)
}

fn pipe_identity(fd: &str) -> Option<u64> {
    let (number, object) = fd.trim().split_once('<')?;
    let _ = number.parse::<u32>().ok()?;
    pipe_name(object.strip_suffix('>')?)
}

/// The inode of an anonymous pipe in strace's descriptor annotation.
pub(super) fn pipe_name(object: &str) -> Option<u64> {
    object
        .strip_prefix("pipe:[")?
        .strip_suffix(']')?
        .parse()
        .ok()
}

fn descriptor_identity(fd: &str) -> Option<&str> {
    let (_, label) = fd.trim().split_once('<')?;
    label.strip_suffix('>')
}
