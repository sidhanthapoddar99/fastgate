//! Mutations from the same recorder stream, including attempts the kernel refused.

use super::{Parsed, fields};
use std::path::{Path, PathBuf};

pub(super) fn record(
    trace: &mut Parsed,
    pid: u32,
    name: &str,
    args: &[&str],
    result: &str,
) -> Option<()> {
    let call = Mutation { pid, args };
    match name {
        "open" => call.open(trace, None, 0, 1, result),
        "openat" | "openat2" => call.open(trace, Some(0), 1, 2, result),
        "mkdir" | "rmdir" | "unlink" | "creat" | "truncate" | "mknod" | "chmod" | "chown"
        | "lchown" | "chown32" | "lchown32" | "utime" | "utimes" | "setxattr" | "lsetxattr"
        | "removexattr" | "lremovexattr" => call.path(trace, None, 0),
        "mkdirat" | "unlinkat" | "mknodat" | "fchmodat" | "fchmodat2" | "fchownat"
        | "utimensat" | "utimensat_time64" | "futimesat" | "setxattrat" | "removexattrat" => {
            call.path(trace, Some(0), 1)
        }
        "ftruncate" | "ftruncate64" | "fallocate" | "fchmod" | "fchown" | "fchown32"
        | "fsetxattr" | "fremovexattr" => call.descriptor(trace, args.first()?),
        "rename" | "link" => {
            call.path(trace, None, 0)?;
            call.path(trace, None, 1)
        }
        "renameat" | "renameat2" | "linkat" => {
            call.path(trace, Some(0), 1)?;
            call.path(trace, Some(2), 3)
        }
        "symlink" => call.path(trace, None, 1),
        "symlinkat" => call.path(trace, Some(1), 2),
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
        "open_by_handle_at" | "pidfd_getfd" | "io_uring_setup" | "io_uring_enter" | "io_submit"
        | "ptrace" | "process_vm_writev" | "mount" | "move_mount" | "unshare" | "setns"
            if succeeded(result) =>
        {
            None
        }
        _ => Some(()),
    }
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
        if ["O_WRONLY", "O_RDWR", "O_CREAT", "O_TRUNC", "O_TMPFILE"]
            .iter()
            .any(|flag| self.args.get(flags).is_some_and(|args| args.contains(flag)))
        {
            let path = self.resolve(trace, dir, index)?;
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

    fn resolve(&self, trace: &Parsed, dir: Option<usize>, index: usize) -> Option<PathBuf> {
        let name = *self.args.get(index)?;
        if name == "NULL" || name == "\"\"" {
            return descriptor_path(self.args.get(dir?)?);
        }
        let path = PathBuf::from(fields::quoted(name)?);
        if path.is_absolute() {
            return Some(path);
        }
        let base = match dir {
            Some(fd) => descriptor_path(self.args.get(fd)?)?,
            None => trace.cwd.get(&self.pid)?.clone(),
        };
        Some(base.join(path))
    }

    fn data_descriptor(&self, trace: &mut Parsed, fd: &str, result: &str) -> Option<()> {
        if let Some(path) = descriptor_path(fd) {
            if path != Path::new("/dev/null") {
                return record_path(trace, path);
            }
        } else if succeeded(result)
            && !fd.contains("<pipe:[")
            && !fd.contains("<UNIX")
            && !fd.contains("<TCP")
            && !fd.contains("<UDP")
        {
            return None;
        }
        Some(())
    }

    fn descriptor(&self, trace: &mut Parsed, fd: &str) -> Option<()> {
        record_path(trace, descriptor_path(fd)?)
    }
}

fn succeeded(result: &str) -> bool {
    !result.starts_with(['-', '?'])
}

fn descriptor_path(fd: &str) -> Option<PathBuf> {
    let path = fields::decode(fields::annotation(fd)?)?;
    (!path.ends_with(" (deleted)")).then(|| PathBuf::from(path))
}

fn record_path(trace: &mut Parsed, path: PathBuf) -> Option<()> {
    trace.writes.as_mut()?.insert(path);
    Some(())
}
