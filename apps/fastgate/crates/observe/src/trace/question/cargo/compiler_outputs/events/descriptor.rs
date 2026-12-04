//! Content and statx events on the exact source descriptor and final path.

use super::super::{DirectoryLife, Inode};
use super::{Actor, CompilerOutputs, Interval, fd, time};
use crate::trace::question::{Kernel, Outcome, start};
use crate::trace::{Parsed, fields};
use std::path::PathBuf;

pub(in crate::trace::question) fn descriptor(
    trace: &mut Parsed,
    pid: u32,
    name: &str,
    args: &[&str],
    result: &str,
) {
    let time = time(trace);
    let Some(cargo) = trace
        .questions
        .as_mut()
        .and_then(|asked| asked.cargo.as_mut())
    else {
        return;
    };
    let actor = cargo.actor(pid);
    let Some(outputs) = &mut cargo.compiler_outputs else {
        return;
    };
    let event = Request {
        pid,
        args,
        result,
        actor,
        time,
    };
    if name == "statx" {
        event.statx(outputs);
    } else if !event.descriptor_change(outputs, name) {
        event.bytes(outputs, name);
    }
}

struct Request<'a> {
    pid: u32,
    args: &'a [&'a str],
    result: &'a str,
    actor: Option<Actor>,
    time: Interval,
}

#[derive(Clone, Copy)]
enum Access {
    Read { positive: bool },
    Write,
    Unclear,
    Stat(Inode),
}

impl Request<'_> {
    fn descriptor_change(&self, outputs: &mut CompilerOutputs, name: &str) -> bool {
        match name {
            "close" => {
                if let Some(number) = self.args.first().and_then(|arg| fd(arg)) {
                    outputs.replace_fd(self.pid, number, self.time);
                }
            }
            "close_range" if self.ok() => self.close_range(outputs),
            "dup" | "dup2" | "dup3" => self.replaced(outputs),
            "fcntl" | "fcntl64"
                if matches!(self.args.get(1), Some(&"F_DUPFD" | &"F_DUPFD_CLOEXEC")) =>
            {
                self.replaced(outputs);
            }
            _ => return false,
        }
        true
    }

    fn close_range(&self, outputs: &mut CompilerOutputs) {
        let first = self
            .args
            .first()
            .and_then(|arg| arg.parse().ok())
            .unwrap_or(0);
        let last = self
            .args
            .get(1)
            .and_then(|arg| arg.parse().ok())
            .unwrap_or(u32::MAX);
        for path in outputs.descriptors.clear_range(self.pid, first, last) {
            outputs.refuse(&path);
        }
        if self
            .args
            .get(2)
            .is_some_and(|arg| arg.contains("CLOSE_RANGE_UNSHARE"))
        {
            outputs.leave(self.pid);
        }
    }

    fn replaced(&self, outputs: &mut CompilerOutputs) {
        if let Some(number) = fd(self.result) {
            outputs.replace_fd(self.pid, number, self.time);
        }
    }

    fn ok(&self) -> bool {
        Outcome::parse(self.result).is_some_and(|result| result.is_ok())
    }

    fn bytes(&self, outputs: &mut CompilerOutputs, name: &str) {
        let positive = || self.result.parse::<u64>().is_ok_and(|count| count > 0);
        let mut used = |index, access| self.used(outputs, index, access);
        match name {
            "read" | "readv" | "pread64" | "preadv" | "preadv2" if self.ok() => used(
                0,
                Access::Read {
                    positive: self.result.parse::<u64>() != Ok(0),
                },
            ),
            "write" | "writev" | "pwrite64" | "pwritev" | "pwritev2" if positive() => {
                used(0, Access::Write)
            }
            "sendfile" | "sendfile64" | "splice" | "copy_file_range" if positive() => {
                used(0, Access::Unclear);
                used(
                    if name.starts_with("sendfile") { 1 } else { 2 },
                    Access::Unclear,
                );
            }
            "mmap" | "mmap2"
                if self.ok()
                    && let Some(flags) = self.args.get(3)
                    && !flags.contains("MAP_ANON") =>
            {
                used(
                    4,
                    if flags.contains("MAP_SHARED") {
                        Access::Unclear
                    } else {
                        // A mapped file may have supplied data without a read syscall.
                        Access::Read { positive: true }
                    },
                );
            }
            _ => {}
        }
    }

    fn statx(&self, outputs: &mut CompilerOutputs) {
        if let [_, path, flags, _, result] = self.args
            && self.ok()
            && fields::quoted(path).is_some_and(|path| path.is_empty())
            && flags.split('|').any(|flag| flag == "AT_EMPTY_PATH")
            && let Some(stat) = Inode::decode(result)
        {
            self.used(outputs, 0, Access::Stat(stat));
        }
    }

    fn used(&self, outputs: &mut CompilerOutputs, index: usize, action: Access) {
        let Some(arg) = self.args.get(index) else {
            return;
        };
        let Some(number) = fd(arg) else {
            return;
        };
        let path = match start::named(arg) {
            Some(Kernel::Path(path)) => path,
            Some(Kernel::Deleted(path)) => {
                outputs.refuse(&path);
                return;
            }
            _ => {
                if let Some(open) = outputs.descriptors.get(self.pid, number) {
                    let path = open.path.clone();
                    outputs.refuse(&path);
                }
                return;
            }
        };
        if outputs.names.contains_key(&path) {
            match action {
                Access::Read { positive } => {
                    outputs
                        .names
                        .get_mut(&path)
                        .unwrap()
                        .read(positive, self.time);
                }
                Access::Stat(_) => {} // The exact destination path question handles this.
                Access::Write => self.overwrite(outputs, &path, number),
                Access::Unclear => outputs.refuse(&path),
            }
        } else if outputs.temporary(&path).is_some() {
            self.source(outputs, path, number, action);
        }
    }

    fn overwrite(&self, outputs: &mut CompilerOutputs, path: &std::path::Path, fd: i32) {
        let writer = outputs.descriptors.get(self.pid, fd).and_then(|open| {
            if open.kind != super::Kind::Truncate
                || open.path != path
                || open.call.1 != self.pid
                || Some(open.actor) != self.actor
                || open.end >= self.time.start
            {
                return None;
            }
            open.end = self.time.end;
            Some(open.call)
        });
        if let Some(open) = writer {
            outputs.names.get_mut(path).unwrap().write(open, self.time);
        } else {
            outputs.refuse(path);
        }
    }

    fn source(&self, outputs: &mut CompilerOutputs, path: PathBuf, fd: i32, action: Access) {
        let Some(parent) = path.parent() else {
            return;
        };
        let open = outputs.descriptors.get(self.pid, fd).map(|open| {
            let last = open.end;
            open.end = last.max(self.time.end);
            (open.clone(), last)
        });
        let Some((open, last)) = open else {
            outputs.refuse(&path);
            return;
        };
        let Some(dir) = outputs.temporary.get_mut(parent) else {
            return;
        };
        if open.path != path
            || Some(open.actor) != self.actor
            || self.pid != open.call.1
            || last >= self.time.start
            || !dir.check(self.actor, self.time)
        {
            dir.phase = DirectoryLife::Refused;
            return;
        }
        let call = (self.time.end, self.pid);
        match action {
            Access::Write => dir.written(call, open.call),
            Access::Stat(sample) => dir.sampled(call, open.call, sample),
            Access::Read { positive } => dir.read(open.call, positive),
            Access::Unclear => dir.phase = DirectoryLife::Refused,
        }
    }
}
