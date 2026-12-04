//! Relates fingerprint path calls to descriptor activity in the closed trace.

use super::{Actor, Fingerprints, Interval, Io, Program, inside};
use crate::trace::Parsed;
use crate::trace::question::{Act, Base, Kernel, Outcome, Question, plain, start, target};
use std::path::{Path, PathBuf};

pub(in crate::trace::question) fn path(
    trace: &mut Parsed,
    question: &Question,
    result: &str,
    dirfd: Option<&str>,
) {
    let time = interval(trace);
    let Some(cargo) = trace
        .questions
        .as_mut()
        .and_then(|asked| asked.cargo.as_mut())
    else {
        return;
    };
    let actor = cargo.actor(question.pid);
    let Some(proof) = &mut cargo.fingerprints else {
        return;
    };
    if question.act == Act::Open
        && question.outcome.is_ok()
        && let Some(fd) = descriptor_number(result)
    {
        let spelled = target(question);
        proof.replace_fd(question.pid, fd, time);
        match &question.kernel {
            Some(Kernel::Path(path)) => {
                if &spelled != path {
                    proof.refuse(&spelled);
                }
                proof.open(question, &spelled, path.clone(), fd, actor, time);
            }
            _ => proof.refuse(&spelled),
        }
    } else if question.act == Act::Stat {
        proof.inspect_path(question, dirfd, actor, time);
    } else if question.act == Act::Exec && question.outcome.is_ok() {
        // Executing the old generation reads bytes outside Cargo's fingerprint protocol.
        // Exec gives no kernel filename, so an alternate directory spelling also refuses.
        proof.mutation(&target(question), question.call);
    } else if question.act == Act::Change
        && question.outcome.is_ok()
        && !question.is_advisory_lock()
        && !matches!(question.call, "rename" | "renameat" | "renameat2")
    {
        if matches!(question.call, "unlink" | "unlinkat")
            && question.flags.is_empty()
            && actor.is_some_and(|actor| actor.program == Program::Cargo)
            && let Some(file) = proof
                .files
                .get_mut(&target(question))
                .filter(|file| file.is_overwrite_candidate())
        {
            file.step(super::Event::Unlink((time.end, question.pid)), time);
            return;
        }
        if question.call == "utimensat"
            && question.path.as_os_str().is_empty()
            && let (Base::Descriptor(name), Some(fd), Some(actor)) =
                (&question.base, dirfd.and_then(descriptor_number), actor)
            && actor.program == Program::Cargo
            && proof.files.contains_key(name)
        {
            // Cargo sets the mtime on its newly written dep-info fingerprint using a
            // separately opened descriptor. Only that post-write descriptor can set it.
            proof.use_fd(
                question.pid,
                fd,
                Some(name),
                Some(actor),
                Io::Timestamp,
                time,
            );
            return;
        }
        // The link's source can be another spelling of a fingerprint with a different basename.
        // strace gives no kernel identity for that operand, and the link can hide later reads.
        if question.call == "linkat" && question.flag("AT_SYMLINK_FOLLOW") {
            proof.refuse_all();
        } else {
            proof.mutation(&target(question), question.call);
        }
    }
}

pub(in crate::trace::question) fn rename(
    trace: &mut Parsed,
    pid: u32,
    name: &str,
    args: &[&str],
    names: &[Option<PathBuf>],
) {
    if !matches!(name, "rename" | "renameat" | "renameat2") {
        return;
    }
    let time = interval(trace);
    let Some(cargo) = trace
        .questions
        .as_mut()
        .and_then(|asked| asked.cargo.as_mut())
    else {
        return;
    };
    let actor = cargo.actor(pid);
    let Some(proof) = &mut cargo.fingerprints else {
        return;
    };
    match names {
        [Some(source), Some(to)] => {
            let flags = name != "renameat2" || args.get(4) == Some(&"0");
            if flags && proof.rename(source, to, actor, pid, time) {
                return;
            }
            proof.mutation(source, name);
            proof.mutation(to, name);
        }
        _ => proof.refuse_all(),
    }
}

fn interval(trace: &Parsed) -> Interval {
    Interval {
        start: trace.call_start as u64,
        end: trace.at as u64,
    }
}

fn descriptor_number(text: &str) -> Option<i32> {
    text.split('<')
        .next()?
        .parse::<i32>()
        .ok()
        .filter(|fd| *fd >= 0)
}

/// Records descriptor transitions and byte events. The established question decoder still
/// owns all path calls and Cargo's unrelated advisory-lock proof.
pub(in crate::trace::question) fn descriptor(
    trace: &mut Parsed,
    pid: u32,
    name: &str,
    args: &[&str],
    result: &str,
) -> Option<bool> {
    let time = interval(trace);
    let handled = matches!(
        name,
        "read"
            | "readv"
            | "pread64"
            | "preadv"
            | "preadv2"
            | "lseek"
            | "_llseek"
            | "close"
            | "close_range"
            | "dup"
            | "dup2"
            | "dup3"
    );
    let Some(cargo) = trace
        .questions
        .as_mut()
        .and_then(|asked| asked.cargo.as_mut())
    else {
        return Some(false);
    };
    let actor = cargo.actor(pid);
    let Some(proof) = &mut cargo.fingerprints else {
        return Some(handled);
    };
    proof.descriptor(pid, name, args, result, actor, time)?;
    Some(handled)
}

impl Fingerprints {
    fn inspect_path(
        &mut self,
        question: &Question,
        dirfd: Option<&str>,
        actor: Option<Actor>,
        time: Interval,
    ) {
        let path = target(question);
        if self.inspect_marker(&path, actor, question.outcome.is_ok(), time) {
            return;
        }
        let Some(file) = self
            .files
            .get_mut(&path)
            .filter(|file| file.is_overwrite_candidate())
        else {
            return;
        };
        let verified = !question.is_access()
            && question.outcome.is_ok()
            && actor.is_some_and(|actor| actor.program == Program::Cargo);
        if verified
            && question.path.as_os_str().is_empty()
            && matches!(question.base, Base::Descriptor(_))
            && let Some(fd) = dirfd.and_then(descriptor_number)
        {
            self.use_fd(question.pid, fd, Some(&path), actor, Io::PathInspect, time);
        } else {
            file.metadata(
                (time.end, question.pid),
                verified && !question.path.as_os_str().is_empty(),
                time,
            );
        }
    }

    fn descriptor(
        &mut self,
        pid: u32,
        name: &str,
        args: &[&str],
        result: &str,
        actor: Option<Actor>,
        time: Interval,
    ) -> Option<()> {
        if self.descriptor_change(pid, name, args, result, time)? {
            return Some(());
        }
        let mut use_arg = |index: usize, action| {
            self.descriptor_use(pid, args.get(index).copied()?, actor, action, time)
        };
        match name {
            "fstat" | "fstat64" if Outcome::parse(result)?.is_ok() => use_arg(0, Io::Inspect)?,
            "read" | "readv" | "pread64" | "preadv" | "preadv2" | "lseek" | "_llseek"
                if Outcome::parse(result)?.is_ok() =>
            {
                use_arg(0, Io::Read)?
            }
            "write" | "writev" | "pwrite64" | "pwritev" | "pwritev2"
                if result.parse::<u64>().is_ok_and(|bytes| bytes > 0) =>
            {
                use_arg(0, Io::Write)?
            }
            "mmap" | "mmap2"
                if Outcome::parse(result)?.is_ok() && !args.get(3)?.contains("MAP_ANON") =>
            {
                use_arg(4, Io::Ambiguous)?;
            }
            "sendfile" | "sendfile64" | "splice" | "copy_file_range"
                if result.parse::<u64>().is_ok_and(|bytes| bytes > 0) =>
            {
                use_arg(0, Io::Ambiguous)?;
                use_arg(
                    if name.starts_with("sendfile") { 1 } else { 2 },
                    Io::Ambiguous,
                )?;
            }
            _ => {}
        }
        Some(())
    }

    fn descriptor_change(
        &mut self,
        pid: u32,
        name: &str,
        args: &[&str],
        result: &str,
        time: Interval,
    ) -> Option<bool> {
        match name {
            "close" => {
                if let Some(fd) = args.first().and_then(|arg| descriptor_number(arg)) {
                    self.replace_fd(pid, fd, time);
                }
            }
            "close_range" if Outcome::parse(result)?.is_ok() => {
                let upper = args.get(1)?.parse().unwrap_or(u32::MAX);
                self.clear_range(pid, args.first()?.parse().unwrap_or(0), upper);
                if args.get(2)?.contains("CLOSE_RANGE_UNSHARE") {
                    self.leave(pid);
                }
            }
            "dup" | "dup2" | "dup3" => {
                if let Some(fd) = descriptor_number(result) {
                    self.replace_fd(pid, fd, time);
                }
            }
            "fcntl" | "fcntl64" if matches!(args.get(1), Some(&"F_DUPFD" | &"F_DUPFD_CLOEXEC")) => {
                if let Some(fd) = descriptor_number(result) {
                    self.replace_fd(pid, fd, time);
                }
            }
            _ => return Some(false),
        }
        Some(true)
    }

    fn descriptor_use(
        &mut self,
        pid: u32,
        arg: &str,
        actor: Option<Actor>,
        action: Io,
        time: Interval,
    ) -> Option<()> {
        let fd = descriptor_number(arg)?;
        let (path, action) = match start::named(arg) {
            Some(Kernel::Path(path)) => (Some(path), action),
            Some(Kernel::Deleted(path)) => (Some(path), Io::Ambiguous),
            _ => (None, action),
        };
        self.use_fd(pid, fd, path.as_deref(), actor, action, time);
        Some(())
    }

    fn rename(
        &mut self,
        source: &Path,
        to: &Path,
        actor: Option<Actor>,
        pid: u32,
        time: Interval,
    ) -> bool {
        if source == to
            || !actor.is_some_and(|actor| actor.program == Program::Cargo)
            || inside(&self.roots, source).is_none()
            || inside(&self.roots, source) != inside(&self.roots, to)
        {
            return false;
        }
        let Some(file) = self.files.get_mut(to) else {
            return false;
        };
        let Some(created) = self
            .produced
            .remove(source)
            .filter(|created| created.written.is_some_and(|written| written < time.start))
        else {
            return false;
        };
        self.moved_sources.insert(source.to_owned(), to.to_owned());
        file.step(
            super::Event::Rename {
                source: created.open,
                rename: (time.end, pid),
            },
            time,
        );
        true
    }

    fn mutation(&mut self, path: &Path, name: &str) {
        if !plain(path) || name == "truncate" {
            self.refuse_all();
            return;
        }
        let moves = matches!(
            name,
            "rename" | "renameat" | "renameat2" | "rmdir" | "unlinkat"
        );
        let affects = |known: &Path| {
            known.starts_with(path)
                || path.file_name().is_some_and(|name| {
                    known.file_name() == Some(name)
                        || moves && known.ancestors().any(|dir| dir.file_name() == Some(name))
                })
        };
        self.produced.retain(|known, _| !affects(known));
        for destination in self
            .moved_sources
            .iter()
            .filter_map(|(source, to)| affects(source).then_some(to))
        {
            if let Some(file) = self.files.get_mut(destination) {
                file.refuse();
            }
        }
        for (known, file) in &mut self.files {
            if affects(known) {
                file.refuse();
            }
        }
    }

    fn refuse_all(&mut self) {
        self.produced.clear();
        for file in self.files.values_mut() {
            file.refuse();
        }
    }
}
