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
//! Successful readlink replies on known self aliases are covered by the launch and the calls
//! that created those aliases. Own process counters are projected only for known operations.
//! Other pseudo-files stay in the log for the walk to answer or refuse. Another process's proc
//! directory is foreign, including a forked child of this run.
//!
//! `/dev/fd` and `/dev/stdin`, `/dev/stdout` and `/dev/stderr` are links into `/proc/self/fd`, so
//! a path through one is placed as the same path through `/proc/self/fd`. Reading one of those
//! links in `/dev` itself is kept as asked, because it is the same for every process.

mod own;

use super::{Act, Base, Follow, Kernel, Outcome, Question, cwd};
use crate::trace::{Parsed, calls};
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

const FOREIGN: &str = "a path in the /proc directory of another process";
const UNPLACED: &str = "a /proc link the log cannot place";
const DEV_FD: &str = "/dev/fd";
const PROC_SELF_FD: &str = "/proc/self/fd";

pub(super) fn map(trace: &mut Parsed, question: &mut Question) -> Mapped {
    let named = question.base.directory().join(&question.path);
    let named = through_dev(&named, question.follow).unwrap_or(named);
    let parts: Vec<Component<'_>> = named.components().collect();
    let [Component::RootDir, Component::Normal(mount), rest @ ..] = parts.as_slice() else {
        return Mapped::Kept;
    };
    if *mount != "proc" && *mount != "sys" {
        return Mapped::Kept;
    }
    if !super::plain(&named) {
        return Mapped::Refused(UNPLACED);
    }
    if *mount == "sys" {
        return own::host_access(question);
    }
    match owner(trace, question.pid, rest) {
        Owner::Process(pid, tail) => {
            if alias(tail) {
                return entry(trace, question, pid, tail);
            }
            own::process_access(trace, question, tail)
        }
        Owner::Other => own::host_access(question),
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
        "fd" => PROC_SELF_FD,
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
        Some("self") => trace.thread_groups.group(caller).unwrap_or(caller),
        Some("thread-self") => caller,
        Some(text) => match process_number(text) {
            Some(pid) => pid,
            None => return Owner::Other,
        },
        None => return Owner::Other,
    };
    if !same_process(trace, caller, pid) {
        return Owner::Foreign;
    }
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
    if same_process(trace, caller, pid) {
        Owner::Process(pid, rest)
    } else {
        Owner::Foreign
    }
}

fn same_process(trace: &Parsed, caller: u32, pid: u32) -> bool {
    let group = |member| trace.thread_groups.group(member).unwrap_or(member);
    pid == caller || (trace.live.contains(&pid) && group(pid) == group(caller))
}

fn process_number(text: &str) -> Option<u32> {
    (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

fn alias(tail: &[Component]) -> bool {
    match tail {
        [Component::Normal(name), rest @ ..] => {
            matches!(name.to_str(), Some("root" | "cwd" | "exe"))
                || (*name == "fd" && !rest.is_empty())
        }
        _ => false,
    }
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
        (Some("exe"), []) => opened(trace, question, false),
        (Some("fd"), [Component::Normal(number)])
            if number.to_str().and_then(process_number).is_some() =>
        {
            opened(trace, question, true)
        }
        (Some("fd"), []) => Mapped::Kept,
        (Some("exe" | "fd" | "map_files" | "ns"), _) => Mapped::Refused(UNPLACED),
        _ => Mapped::Kept,
    }
}

/// A path that continues through a link to a directory: it starts there instead.
fn through(question: &mut Question, base: Base, start: &Path, rest: &[Component]) -> Mapped {
    if rest.is_empty() && question.follow == Follow::NoFollow {
        return alias_reply(question);
    }
    let mut path = start.to_path_buf();
    path.extend(rest);
    question.base = base;
    question.path = path;
    Mapped::Kept
}

/// A path that ends at a link to an open file: it names what the returned descriptor names.
/// A file with no name left cannot be answered after the process tree retires.
fn opened(trace: &mut Parsed, question: &mut Question, descriptor: bool) -> Mapped {
    if question.follow == Follow::NoFollow {
        return alias_reply(question);
    }
    match &question.kernel {
        Some(Kernel::Path(path)) => {
            question.path = PathBuf::from(path);
            question.base = Base::Root;
            Mapped::Kept
        }
        Some(Kernel::Object(_)) if descriptor && question.flag("O_WRONLY") => Mapped::Nothing,
        Some(Kernel::Object(name)) if descriptor && reads_own_pipe(trace, question, name) => {
            pipe_alias(trace, question)
        }
        Some(Kernel::Object(_) | Kernel::Deleted(_) | Kernel::FileSystem { .. }) | None => {
            Mapped::Refused(UNPLACED)
        }
    }
}

fn pipe_alias(trace: &mut Parsed, question: &Question) -> Mapped {
    let spelled = super::target(question);
    if !spelled.starts_with("/dev") {
        return Mapped::Nothing;
    }
    let link = Path::new(DEV_FD);
    // The trace refuses mount namespace changes. Bind the link on the shared namespace before
    // leaving out the anonymous pipe itself. Do not assume the separate /dev/std* spellings.
    if !spelled.starts_with(link)
        || !std::fs::read_link(link).is_ok_and(|target| target.as_os_str() == PROC_SELF_FD)
    {
        return Mapped::Refused(UNPLACED);
    }
    let Some(asked) = trace.questions.as_mut() else {
        return Mapped::Refused(UNPLACED);
    };
    asked.push(Question {
        order: question.order,
        pid: question.pid,
        call: "readlink",
        act: Act::ReadLink,
        base: Base::Root,
        path: link.to_owned(),
        follow: Follow::NoFollow,
        flags: String::new(),
        outcome: Outcome::Ok,
        kernel: None,
    });
    Mapped::Nothing
}

/// A pipe created in this trace may be inherited by a child and reopened for reading.
fn reads_own_pipe(trace: &Parsed, question: &Question, name: &str) -> bool {
    question.act == Act::Open
        && question.outcome.is_ok()
        && question.flag("O_RDONLY")
        && question
            .flags
            .split('|')
            .all(|flag| matches!(flag, "O_RDONLY" | "O_CLOEXEC" | "O_NONBLOCK"))
        && calls::pipe_name(name).is_some_and(|id| trace.pipes.contains(&id))
}

fn alias_reply(question: &Question) -> Mapped {
    if question.act == Act::ReadLink && question.outcome.is_ok() {
        Mapped::Nothing
    } else {
        Mapped::Refused(UNPLACED)
    }
}

/// The working directory of `pid` when `caller` asked through its `/proc` link.
fn working_directory(trace: &mut Parsed, caller: u32, pid: u32) -> Option<PathBuf> {
    if pid != caller && cwd::changing(trace, pid) {
        return None;
    }
    cwd::current(trace, pid)
}
