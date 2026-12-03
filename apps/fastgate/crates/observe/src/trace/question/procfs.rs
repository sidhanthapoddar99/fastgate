//! A process's own `/proc` directory holds links that lead back into the file tree: `root`, `cwd`,
//! `exe` and each `fd/<n>`. The walk runs after the tree retired, in fastgate's own process, so it
//! cannot follow them as the traced process did. A question through one is mapped to where the
//! link led when the call ran, or it refuses the log. It is never left out while it still asks
//! something of the file tree.
//!
//! - `root` leads to `/`, because a traced process cannot change its root: `chroot`,
//!   `pivot_root` and every namespace call refuse the log.
//! - `cwd` leads to that process's working directory, from the log's own record.
//! - `exe` and `fd/<n>` lead to an open file. An open through one returns a descriptor, and the
//!   kernel's name for it is where it led. A call that returns none cannot be placed.
//!
//! Reading one of these links itself, with `readlink`, `lstat` or `O_NOFOLLOW`, asks nothing of
//! the file tree: its answer is fixed by the exec, the open or the working directory change the
//! log already holds. Such a call is left out, as a call on a descriptor the tree made is. The
//! rest of a traced process's `/proc` directory, such as `maps` or `cgroup`, is the process's own
//! state and stays in the log as asked. A path in the `/proc` directory of a process outside the
//! traced tree refuses the log.
//!
//! `/dev/fd` and `/dev/stdin`, `/dev/stdout` and `/dev/stderr` are links into `/proc/self/fd`, so
//! a path through one is placed as the same path through `/proc/self/fd`. Reading one of those
//! links in `/dev` itself is kept as asked, because it is the same for every process.

use super::{Base, Follow, Kernel, Question, cwd};
use crate::trace::Parsed;
use std::path::{Component, Path, PathBuf};

/// What a question becomes once its `/proc` links are followed.
pub(super) enum Mapped {
    /// It stays in the log, at the path it names now.
    Kept,
    /// It asks nothing of the file tree.
    Nothing,
    /// It cannot be placed, so the log is refused for this reason.
    Refused(&'static str),
}

const FOREIGN: &str = "a path in the /proc directory of a process outside the traced tree";
const UNPLACED: &str = "a /proc link the log cannot place";

pub(super) fn map(trace: &mut Parsed, question: &mut Question) -> Mapped {
    let named = question.base.directory().join(&question.path);
    let named = through_dev(&named, question.follow).unwrap_or(named);
    let parts: Vec<Component<'_>> = named.components().collect();
    let [Component::RootDir, Component::Normal(proc), rest @ ..] = parts.as_slice() else {
        return Mapped::Kept;
    };
    if *proc != "proc" {
        return Mapped::Kept;
    }
    match owner(trace, question.pid, rest) {
        Owner::Process(pid, tail) => entry(trace, question, pid, tail),
        Owner::Other => Mapped::Kept,
        Owner::Foreign => Mapped::Refused(FOREIGN),
    }
}

/// The path through `/proc/self/fd` that a path through a `/dev` link to it names.
fn through_dev(named: &Path, follow: Follow) -> Option<PathBuf> {
    let mut rest = named.strip_prefix("/dev").ok()?.components();
    let Some(Component::Normal(link)) = rest.next() else {
        return None;
    };
    if rest.as_path().as_os_str().is_empty() && follow == Follow::NoFollow {
        return None;
    }
    let target = match link.to_str()? {
        "fd" => "/proc/self/fd",
        "stdin" => "/proc/self/fd/0",
        "stdout" => "/proc/self/fd/1",
        "stderr" => "/proc/self/fd/2",
        _ => return None,
    };
    Some(Path::new(target).join(rest.as_path()))
}

/// Whose `/proc` directory a path below `/proc` is in.
enum Owner<'a> {
    /// A live traced process, and the components below its directory.
    Process(u32, &'a [Component<'a>]),
    /// No process's, such as `/proc/sys` or `/proc/cpuinfo`.
    Other,
    /// A process outside the traced tree, or a spelling the log cannot place.
    Foreign,
}

fn owner<'a>(trace: &Parsed, caller: u32, parts: &'a [Component<'a>]) -> Owner<'a> {
    let Some((first, rest)) = parts.split_first() else {
        return Owner::Other;
    };
    let Component::Normal(name) = first else {
        return Owner::Foreign;
    };
    let pid = match name.to_str() {
        Some("self" | "thread-self") => caller,
        Some(text) => match process_number(text) {
            Some(pid) => pid,
            None => return Owner::Other,
        },
        None => return Owner::Other,
    };
    let (pid, rest) = match rest {
        [
            Component::Normal(task),
            Component::Normal(thread),
            tail @ ..,
        ] if *task == "task" => match thread.to_str().and_then(process_number) {
            Some(thread) => (thread, tail),
            None => return Owner::Foreign,
        },
        _ => (pid, rest),
    };
    if pid == caller || trace.live.contains(&pid) {
        Owner::Process(pid, rest)
    } else {
        Owner::Foreign
    }
}

fn process_number(text: &str) -> Option<u32> {
    (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

fn entry(trace: &mut Parsed, question: &mut Question, pid: u32, tail: &[Component]) -> Mapped {
    let Some((first, rest)) = tail.split_first() else {
        return Mapped::Kept;
    };
    let Component::Normal(name) = first else {
        return Mapped::Refused(UNPLACED);
    };
    match (name.to_str(), rest) {
        (Some("root"), _) => through(question, Base::Root, Path::new("/"), rest),
        (Some("cwd"), _) => match working_directory(trace, question.pid, pid) {
            Some(directory) => through(question, Base::Cwd(directory), Path::new(""), rest),
            None => Mapped::Refused(UNPLACED),
        },
        (Some("exe"), []) => opened(question, false),
        (Some("fd"), [Component::Normal(number)])
            if number.to_str().and_then(process_number).is_some() =>
        {
            opened(question, true)
        }
        (Some("fd"), []) => Mapped::Kept,
        (Some("exe" | "fd" | "map_files" | "ns"), _) => Mapped::Refused(UNPLACED),
        _ => Mapped::Kept,
    }
}

/// A path that continues through a link to a directory: it starts there instead.
fn through(question: &mut Question, base: Base, start: &Path, rest: &[Component]) -> Mapped {
    if rest.is_empty() && question.follow == Follow::NoFollow {
        return Mapped::Nothing;
    }
    let mut path = start.to_path_buf();
    path.extend(rest);
    question.base = base;
    question.path = path;
    Mapped::Kept
}

/// A path that ends at a link to an open file: it names what the returned descriptor names. A
/// descriptor's file with no name left was opened by an earlier call of the tree, so reopening
/// it asks nothing new; an executable with none left cannot be placed.
fn opened(question: &mut Question, descriptor: bool) -> Mapped {
    if question.follow == Follow::NoFollow {
        return Mapped::Nothing;
    }
    match &question.kernel {
        Some(Kernel::Path(path)) => {
            question.path = PathBuf::from(path);
            question.base = Base::Root;
            Mapped::Kept
        }
        Some(Kernel::Object(_)) => Mapped::Nothing,
        Some(Kernel::Deleted(_)) if descriptor => Mapped::Nothing,
        Some(Kernel::Deleted(_)) | None => Mapped::Refused(UNPLACED),
    }
}

/// The working directory of `pid` when `caller` asked through its `/proc` link.
fn working_directory(trace: &mut Parsed, caller: u32, pid: u32) -> Option<PathBuf> {
    if pid != caller && cwd::changing(trace, pid) {
        return None;
    }
    cwd::current(trace, pid)
}
