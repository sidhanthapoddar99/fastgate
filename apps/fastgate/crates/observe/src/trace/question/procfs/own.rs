//! Non-file process counters and the operations that read them.

use super::Mapped;
use crate::trace::question::{Act, Base, Kernel, Question};
use crate::trace::{Parsed, writes};
use std::path::{Component, Path};

pub(super) fn host_access(question: &Question) -> Mapped {
    if writable(question) {
        Mapped::Refused("a write to a pseudo-file")
    } else {
        Mapped::Kept
    }
}

pub(super) fn process_access(
    trace: &mut Parsed,
    question: &mut Question,
    tail: &[Component],
) -> Mapped {
    if writable(question) {
        return Mapped::Refused("a write to a pseudo-file");
    }
    let [Component::Normal(file)] = tail else {
        return Mapped::Kept;
    };
    if question.act == Act::Stat {
        super::super::launch::proc_metadata(trace, question.pid);
    }
    if matches!(
        file.to_str(),
        Some("cgroup" | "status" | "limits" | "personality" | "mountinfo" | "timerslack_ns")
    ) {
        return measured(trace, question, file);
    }
    let allowed = match file.to_str() {
        // The counters, ranges and backed mappings are already covered by the running image and
        // its earlier opens. A successful open still needs the kernel's own path to this file.
        Some("maps" | "statm") => matches!(question.act, Act::Open | Act::Stat),
        // Descriptor numbers and their listing are local to one closed process tree.
        Some("fd") => matches!(question.act, Act::Open | Act::Stat | Act::List),
        _ => false,
    };
    if !allowed || !question.outcome.is_ok() {
        return Mapped::Kept;
    }
    if question.act == Act::Open
        && !matches!(&question.kernel, Some(Kernel::Path(path)) if owned_path(trace, question.pid, path, file))
    {
        return Mapped::Refused("an own-process file opened a different object");
    }
    Mapped::Nothing
}

fn measured(trace: &Parsed, question: &mut Question, file: &std::ffi::OsStr) -> Mapped {
    let op = question.act;
    if question.outcome.is_ok() && matches!(op, Act::Open) {
        if !matches!(&question.kernel, Some(Kernel::Path(path)) if owned_path(trace, question.pid, path, file))
        {
            return Mapped::Refused("an own-process file opened a different object");
        }
        question.base = Base::Root;
        question.path = Path::new("/proc/self").join(file);
        question.kernel = Some(Kernel::Path(question.path.clone()));
    } else if question.outcome.is_ok() && op == Act::Stat && file == "cgroup" {
        // An AT_EMPTY_PATH stat names the already verified proc file, not its parent's dirfd.
        if question.path.as_os_str().is_empty()
            && owned_path(trace, question.pid, question.base.directory(), file)
        {
            question.base = Base::Root;
            question.path = Path::new("/proc/self").join(file);
        }
    }
    Mapped::Kept
}

fn owned_path(trace: &Parsed, caller: u32, path: &Path, file: &std::ffi::OsStr) -> bool {
    let Ok(below) = path.strip_prefix("/proc") else {
        return false;
    };
    let parts: Vec<_> = below.components().collect();
    match super::owner(trace, caller, &parts) {
        super::Owner::Process(_, [Component::Normal(name)]) => *name == file,
        _ => false,
    }
}

fn writable(question: &Question) -> bool {
    (question.act == Act::Open && writes::opens_for_writing(&question.flags))
        || question.act == Act::Change
}
