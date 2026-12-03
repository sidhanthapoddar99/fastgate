//! Mutations from the same recorder stream, including attempts the kernel refused.

use super::{Parsed, Sharing, calls::Call, fields};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub struct WriteEvidence {
    pub paths: BTreeSet<PathBuf>,
    lookups: BTreeSet<PathBuf>,
    changed_names: BTreeSet<PathBuf>,
}

impl WriteEvidence {
    /// A lookup without a bound result can cross a name that no longer exists
    /// at retirement. Refuse such proof even when the mutating syscall failed.
    pub fn changed_lookup(&self) -> Option<&Path> {
        self.lookups
            .iter()
            .flat_map(|path| path.ancestors())
            .find(|name| self.changed_names.contains(*name))
    }

    fn lookup(&mut self, path: &Path, use_name: NameUse) {
        let spelling = path.as_os_str().as_encoded_bytes();
        let base = if matches!(use_name, NameUse::Follow)
            || spelling.ends_with(b"/")
            || spelling.ends_with(b"/.")
        {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        self.lookups.insert(base.to_owned());
    }
}

pub(super) fn record(
    trace: &mut Parsed,
    pid: u32,
    name: &str,
    args: &[&str],
    result: &str,
    sharing: Sharing,
) -> Option<()> {
    let call = Mutation {
        pid,
        args,
        shared_files: sharing.files,
    };
    match name {
        "open" => call.open(trace, None, 0, args.get(1)?, result),
        "openat" | "openat2" => call.open(trace, Some(0), 1, args.get(2)?, result),
        "creat" => call.open(trace, None, 0, "O_WRONLY|O_CREAT|O_TRUNC", result),
        "mkdir" | "mknod" => call.named(trace, None, 0, result, NameUse::Parent),
        "mkdirat" | "mknodat" => call.named(trace, Some(0), 1, result, NameUse::Parent),
        "truncate" => call.named(trace, None, 0, result, NameUse::Follow),
        "execve" | "execveat" => {
            if result == "0" {
                trace.shared_files.retire(pid);
            }
            Some(())
        }
        "chmod" | "chown" | "lchown" | "chown32" | "lchown32" | "utime" | "utimes" | "setxattr"
        | "lsetxattr" | "removexattr" | "lremovexattr" => {
            call.named(trace, None, 0, result, NameUse::Follow)
        }
        "fchmodat" | "fchmodat2" | "fchownat" | "utimensat" | "utimensat_time64" | "futimesat"
        | "setxattrat" | "removexattrat" => call.named(trace, Some(0), 1, result, NameUse::Follow),
        "ftruncate" | "ftruncate64" | "fallocate" | "fchmod" | "fchown" | "fchown32"
        | "fsetxattr" | "fremovexattr" => call.descriptor(trace, args.first()?),
        "link" => {
            call.named(trace, None, 0, result, NameUse::Parent)?;
            call.named(trace, None, 1, result, NameUse::Changed)
        }
        "rename" => {
            call.named(trace, None, 0, result, NameUse::Changed)?;
            call.named(trace, None, 1, result, NameUse::Changed)
        }
        "linkat" => {
            let source = if args.get(4)?.contains("AT_SYMLINK_FOLLOW") {
                NameUse::Follow
            } else {
                NameUse::Parent
            };
            call.named(trace, Some(0), 1, result, source)?;
            call.named(trace, Some(2), 3, result, NameUse::Changed)
        }
        "renameat" | "renameat2" => {
            call.named(trace, Some(0), 1, result, NameUse::Changed)?;
            call.named(trace, Some(2), 3, result, NameUse::Changed)
        }
        "rmdir" | "unlink" => call.named(trace, None, 0, result, NameUse::Changed),
        "unlinkat" => call.named(trace, Some(0), 1, result, NameUse::Changed),
        "symlink" => call.named(trace, None, 1, result, NameUse::Changed),
        "symlinkat" => call.named(trace, Some(1), 2, result, NameUse::Changed),
        "write" | "writev" | "pwrite64" | "pwritev" | "pwritev2" | "sendfile" | "sendfile64" => {
            call.data_descriptor(trace, args.first()?, result)
        }
        "copy_file_range" | "splice" => call.data_descriptor(trace, args.get(2)?, result),
        "mmap" | "mmap2"
            if args.get(2)?.contains("PROT_WRITE")
                && args.get(3)?.contains("MAP_SHARED")
                && !args.get(3)?.contains("MAP_ANON") =>
        {
            call.data_descriptor(trace, args.get(4)?, result)
        }
        "ioctl" => call.ioctl(trace),
        "bind" => call.bind(),
        "open_by_handle_at" | "pidfd_getfd" | "io_uring_setup" | "io_uring_enter"
        | "io_uring_register" | "io_submit" | "ptrace" | "process_vm_writev" | "mount"
        | "move_mount" | "unshare" | "setns" => (!succeeded(result)).then_some(()),
        "mmap" | "mmap2" | "stat" | "stat64" | "lstat" | "lstat64" | "access" | "readlink"
        | "statfs" | "statfs64" | "getxattr" | "lgetxattr" | "listxattr" | "llistxattr"
        | "newfstatat" | "fstatat64" | "statx" | "faccessat" | "faccessat2" | "readlinkat"
        | "fstat" | "fstat64" | "fstatfs" | "fstatfs64" | "fgetxattr" | "flistxattr"
        | "getdents" | "getdents64" | "read" | "readv" | "pread64" | "preadv" | "preadv2"
        | "exit" | "exit_group" | "wait4" | "waitid" | "waitpid" | "kill" | "tkill" | "tgkill"
        | "pidfd_send_signal" | "getcwd" | "pipe" | "pipe2" | "socket" | "socketpair"
        | "connect" | "accept" | "accept4" | "sendto" | "recvfrom" | "sendmsg" | "recvmsg"
        | "sendmmsg" | "recvmmsg" | "listen" | "shutdown" | "getsockname" | "getpeername"
        | "setsockopt" | "getsockopt" | "prctl" => Some(()),
        _ => Call::write_context(trace, pid, name, args, result, sharing),
    }
}

#[derive(Clone, Copy)]
enum NameUse {
    Follow,
    Parent,
    Changed,
}

struct Mutation<'a> {
    pid: u32,
    args: &'a [&'a str],
    shared_files: bool,
}

impl Mutation<'_> {
    fn open(
        &self,
        trace: &mut Parsed,
        dir: Option<usize>,
        index: usize,
        flags: &str,
        result: &str,
    ) -> Option<()> {
        if opens_for_writing(flags) {
            let path = self.resolve(trace, dir, index)?;
            if terminal_probe(&path, flags, result) {
                return Some(());
            }
            if !null_sink(&path) {
                let writes = trace.writes.as_mut()?;
                if !succeeded(result) {
                    writes.lookup(&path, NameUse::Follow);
                }
                writes.paths.insert(path);
            }
            if succeeded(result) {
                let resolved = self.bound_descriptor(result)?;
                if !null_sink(&resolved) {
                    record_path(trace, resolved)?;
                }
            }
        }
        Some(())
    }

    fn named(
        &self,
        trace: &mut Parsed,
        dir: Option<usize>,
        index: usize,
        result: &str,
        action: NameUse,
    ) -> Option<()> {
        let path = self.resolve(trace, dir, index)?;
        let writes = trace.writes.as_mut()?;
        if !matches!(*self.args.get(index)?, "NULL" | "\"\"") {
            writes.lookup(&path, action);
            if matches!(action, NameUse::Changed) && succeeded(result) {
                writes.changed_names.insert(path.clone());
            }
        }
        writes.paths.insert(path);
        Some(())
    }

    fn resolve(&self, trace: &Parsed, dir: Option<usize>, index: usize) -> Option<PathBuf> {
        let name = *self.args.get(index)?;
        if name == "NULL" || name == "\"\"" {
            return self.directory(trace, self.args.get(dir?)?);
        }
        let path = PathBuf::from(fields::quoted(name)?);
        if path.is_absolute() {
            return Some(path);
        }
        match dir {
            Some(fd) => Some(self.directory(trace, self.args.get(fd)?)?.join(path)),
            None => Some(trace.write_cwd(self.pid)?.join(path)),
        }
    }

    fn directory(&self, trace: &Parsed, fd: &str) -> Option<PathBuf> {
        if fd == "AT_FDCWD" || fd.starts_with("AT_FDCWD<") {
            trace.write_cwd(self.pid)?;
            descriptor_path(fd)
        } else {
            self.bound_descriptor(fd)
        }
    }

    fn bound_descriptor(&self, fd: &str) -> Option<PathBuf> {
        if self.shared_files {
            return None;
        }
        descriptor_path(fd)
    }

    fn data_descriptor(&self, trace: &mut Parsed, fd: &str, result: &str) -> Option<()> {
        if self.shared_files {
            return None;
        }
        if let Some(path) = descriptor_path(fd) {
            if path != Path::new("/dev/null") {
                return record_path(trace, path);
            }
        } else if succeeded(result)
            && !eventfd(fd)
            && !fd.contains("<pipe:[")
            && !fd.contains("<UNIX")
            && !fd.contains("<TCP")
            && !fd.contains("<UDP")
        {
            return None;
        }
        Some(())
    }

    fn ioctl(&self, trace: &mut Parsed) -> Option<()> {
        match *self.args.get(1)? {
            "FICLONE"
            | "FICLONERANGE"
            | "BTRFS_IOC_CLONE"
            | "BTRFS_IOC_CLONE_RANGE"
            | "BTRFS_IOC_CLONE or FICLONE"
            | "BTRFS_IOC_CLONE_RANGE or FICLONERANGE" => self.descriptor(trace, self.args.first()?),
            "TCGETS" | "TCGETS2" | "TIOCGWINSZ" | "TIOCGPGRP" | "FIONREAD" | "FIONBIO"
            | "FIOCLEX" | "FIONCLEX" => Some(()),
            _ => None,
        }
    }

    fn bind(&self) -> Option<()> {
        let address = self.args.get(1)?;
        (address.starts_with("{sa_family=AF_INET, ")
            || address.starts_with("{sa_family=AF_INET6, ")
            || address.starts_with("{sa_family=AF_NETLINK, ")
            || address.starts_with("{sa_family=AF_UNIX, sun_path=@\"")
            || *address == "{sa_family=AF_UNIX}")
            .then_some(())
    }

    fn descriptor(&self, trace: &mut Parsed, fd: &str) -> Option<()> {
        record_path(trace, self.bound_descriptor(fd)?)
    }
}

/// Whether an open with these flags can create the file it names or change its bytes.
pub(super) fn opens_for_writing(flags: &str) -> bool {
    !flags.split('|').any(|flag| flag == "O_PATH")
        && ["O_WRONLY", "O_RDWR", "O_CREAT", "O_TRUNC", "O_TMPFILE"]
            .iter()
            .any(|flag| flags.contains(flag))
}

/// Bash probes for a controlling terminal. A denied, non-creating probe changes no file and no
/// terminal.
pub(super) fn terminal_probe(path: &Path, flags: &str, result: &str) -> bool {
    path == Path::new("/dev/tty")
        && matches!(flags, "O_RDWR|O_NONBLOCK" | "O_RDWR|O_NONBLOCK|O_CLOEXEC")
        && (result.starts_with("-1 EACCES ") || result.starts_with("-1 ENXIO "))
}

/// Output sent to the null device changes no file.
pub(super) fn null_sink(path: &Path) -> bool {
    path == Path::new("/dev/null")
}

// strace -yy describes eventfd counters with fdinfo fields on newer builds.
// An eventfd is a kernel counter and has no pathname to mutate.
fn eventfd(fd: &str) -> bool {
    fd.split_once('<').is_some_and(|(number, annotation)| {
        number.parse::<u32>().is_ok()
            && (annotation == "anon_inode:[eventfd]>"
                || (annotation.starts_with("{eventfd-count=")
                    && annotation.contains(", eventfd-id=")
                    && annotation.ends_with("}>")))
    })
}

fn succeeded(result: &str) -> bool {
    !result.starts_with(['-', '?'])
}

fn descriptor_path(fd: &str) -> Option<PathBuf> {
    let path = fields::decode(fields::annotation(fd)?)?;
    (!path.ends_with(" (deleted)")).then(|| PathBuf::from(path))
}

fn record_path(trace: &mut Parsed, path: PathBuf) -> Option<()> {
    trace.writes.as_mut()?.paths.insert(path);
    Some(())
}
