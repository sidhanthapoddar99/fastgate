//! Mutations from the same recorder stream, including attempts the kernel refused.

use super::{Parsed, calls::Call, fields};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub struct WriteEvidence {
    pub paths: BTreeSet<PathBuf>,
    named_metadata: BTreeSet<PathBuf>,
    changed_names: BTreeSet<PathBuf>,
}

impl WriteEvidence {
    pub fn unstable_metadata_path(&self) -> Option<&Path> {
        self.named_metadata
            .iter()
            .map(PathBuf::as_path)
            .find(|path| {
                path.ancestors()
                    .any(|name| self.changed_names.contains(name))
            })
    }
}

pub(super) fn record(
    trace: &mut Parsed,
    pid: u32,
    name: &str,
    args: &[&str],
    result: &str,
    shared_cwd: bool,
) -> Option<()> {
    let call = Mutation { pid, args };
    match name {
        "open" => call.open(trace, None, 0, 1, result),
        "openat" | "openat2" => call.open(trace, Some(0), 1, 2, result),
        "mkdir" | "creat" | "truncate" | "mknod" => call.path(trace, None, 0),
        "mkdirat" | "mknodat" => call.path(trace, Some(0), 1),
        "chmod" | "chown" | "lchown" | "chown32" | "lchown32" | "utime" | "utimes" | "setxattr"
        | "lsetxattr" | "removexattr" | "lremovexattr" => {
            call.named(trace, None, 0, result, NameUse::Metadata)
        }
        "fchmodat" | "fchmodat2" | "fchownat" | "utimensat" | "utimensat_time64" | "futimesat"
        | "setxattrat" | "removexattrat" => {
            call.named(trace, Some(0), 1, result, NameUse::Metadata)
        }
        "ftruncate" | "ftruncate64" | "fallocate" | "fchmod" | "fchown" | "fchown32"
        | "fsetxattr" | "fremovexattr" => call.descriptor(trace, args.first()?),
        "rename" | "link" => {
            call.named(trace, None, 0, result, NameUse::Changed)?;
            call.named(trace, None, 1, result, NameUse::Changed)
        }
        "renameat" | "renameat2" | "linkat" => {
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
        | "execve" | "execveat" | "exit" | "exit_group" | "wait4" | "waitid" | "waitpid"
        | "kill" | "tkill" | "tgkill" | "pidfd_send_signal" | "getcwd" | "pipe" | "pipe2"
        | "socket" | "socketpair" | "connect" | "accept" | "accept4" | "sendto" | "recvfrom"
        | "sendmsg" | "recvmsg" | "sendmmsg" | "recvmmsg" | "listen" | "shutdown"
        | "getsockname" | "getpeername" | "setsockopt" | "getsockopt" | "prctl" => Some(()),
        _ => Call::write_context(trace, pid, name, args, result, shared_cwd),
    }
}

enum NameUse {
    Changed,
    Metadata,
}

struct Mutation<'a> {
    pid: u32,
    args: &'a [&'a str],
}

impl Mutation<'_> {
    fn open(
        &self,
        trace: &mut Parsed,
        dir: Option<usize>,
        index: usize,
        flags: usize,
        result: &str,
    ) -> Option<()> {
        let flags = *self.args.get(flags)?;
        if ["O_WRONLY", "O_RDWR", "O_CREAT", "O_TRUNC", "O_TMPFILE"]
            .iter()
            .any(|flag| flags.contains(flag))
        {
            let path = self.resolve(trace, dir, index)?;
            // Bash probes for a controlling terminal. A denied, non-creating
            // probe changes no file and no terminal.
            if path == Path::new("/dev/tty")
                && matches!(flags, "O_RDWR|O_NONBLOCK" | "O_RDWR|O_NONBLOCK|O_CLOEXEC")
                && (result.starts_with("-1 EACCES ") || result.starts_with("-1 ENXIO "))
            {
                return Some(());
            }
            // Ordinary output redirection to the null sink does not mutate the device.
            if path != Path::new("/dev/null") {
                record_path(trace, path)?;
            }
            if succeeded(result) {
                let resolved = descriptor_path(result)?;
                if resolved != Path::new("/dev/null") {
                    record_path(trace, resolved)?;
                }
            }
        }
        Some(())
    }

    fn path(&self, trace: &mut Parsed, dir: Option<usize>, index: usize) -> Option<()> {
        record_path(trace, self.resolve(trace, dir, index)?)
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
        if succeeded(result) && !matches!(*self.args.get(index)?, "NULL" | "\"\"") {
            match action {
                NameUse::Changed => writes.changed_names.insert(path.clone()),
                NameUse::Metadata => writes.named_metadata.insert(path.clone()),
            };
        }
        writes.paths.insert(path);
        Some(())
    }

    fn resolve(&self, trace: &Parsed, dir: Option<usize>, index: usize) -> Option<PathBuf> {
        let name = *self.args.get(index)?;
        if name == "NULL" || name == "\"\"" {
            return descriptor_path(self.args.get(dir?)?);
        }
        let path = PathBuf::from(fields::quoted(name)?);
        if path.is_absolute() {
            return Some(path);
        }
        match dir {
            Some(fd) => {
                let fd = *self.args.get(fd)?;
                if fd == "AT_FDCWD" || fd.starts_with("AT_FDCWD<") {
                    trace.write_cwd(self.pid)?;
                }
                Some(descriptor_path(fd)?.join(path))
            }
            None => Some(trace.write_cwd(self.pid)?.join(path)),
        }
    }

    fn data_descriptor(&self, trace: &mut Parsed, fd: &str, result: &str) -> Option<()> {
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
        record_path(trace, descriptor_path(fd)?)
    }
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
