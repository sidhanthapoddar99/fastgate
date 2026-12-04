//! Match a rebuilt output's authenticated events to the exact questions in the closed log.

use super::replay::{OpenOrder, removes_directory};
use super::{directory_kind_probe, file_open, plain, spelled};
use fastgate_answer::{Kind, Root, Stamp};
use fastgate_observe::{Act, Base, CargoProgram, Kernel, Question, QuestionLog};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Clone, Copy)]
pub(super) enum Write {
    Rename(OpenOrder),
    Truncate(OpenOrder),
    Recreate(OpenOrder),
}

impl Write {
    fn call(self) -> OpenOrder {
        match self {
            Self::Rename(call) | Self::Truncate(call) | Self::Recreate(call) => call,
        }
    }

    fn matches(self, question: &Question) -> bool {
        question.outcome.is_ok()
            && match self {
                Self::Rename(_) => {
                    question.act == Act::Change
                        && matches!(question.call, "rename" | "renameat" | "renameat2")
                }
                Self::Truncate(_) => write_open(question) && question.flag("O_TRUNC"),
                Self::Recreate(_) => write_open(question) && question.flag("O_CREAT"),
            }
    }
}

pub(super) struct Events {
    write: Write,
    unlink: Option<OpenOrder>,
    allowed: BTreeSet<OpenOrder>,
    matched: BTreeSet<OpenOrder>,
    valid: bool,
}

pub(super) fn scan<'a, T>(
    log: &QuestionLog,
    trace: impl IntoIterator<Item = &'a Question>,
    candidates: &mut BTreeMap<&Path, (T, Events)>,
) {
    if candidates.is_empty() {
        return;
    }
    for call in trace {
        let path = spelled(call);
        let alias = match &call.kernel {
            Some(Kernel::Path(actual) | Kernel::Deleted(actual)) if *actual != path => Some(actual),
            _ => None,
        };
        if let Some((_, events)) = candidates.get_mut(path.as_path()) {
            events.inspect(log, call, alias.is_none());
        }
        if let Some(actual) = alias
            && let Some((_, events)) = candidates.get_mut(actual.as_path())
        {
            events.valid = false;
        }
    }
}

impl Events {
    pub(super) fn new(write: Write, unlink: Option<OpenOrder>, calls: &[OpenOrder]) -> Self {
        let mut allowed: BTreeSet<_> = calls.iter().copied().collect();
        allowed.insert(write.call());
        allowed.extend(unlink);
        Self {
            write,
            unlink,
            allowed,
            matched: BTreeSet::new(),
            valid: true,
        }
    }

    fn inspect(&mut self, log: &QuestionLog, call: &Question, exact: bool) {
        let key = (call.order, call.pid);
        let approved = exact && self.allowed.contains(&key) && self.permits(log, call, key);
        self.valid &= approved && self.matched.insert(key);
    }

    pub(super) fn binding(&self, stamp: Stamp) -> Option<Binding> {
        self.complete().then(|| Binding {
            writer: self.write,
            calls: self.allowed.clone(),
            stamp,
        })
    }

    pub(super) fn complete(&self) -> bool {
        self.valid && self.matched == self.allowed
    }

    fn permits(&self, log: &QuestionLog, call: &Question, key: OpenOrder) -> bool {
        let verified = log.verified_cargo_call(key.0, key.1);
        if key == self.write.call() {
            return verified && self.write.matches(call);
        }
        if self.unlink == Some(key) {
            return verified
                && call.outcome.is_ok()
                && call.act == Act::Change
                && matches!(call.call, "unlink" | "unlinkat")
                && !removes_directory(call);
        }
        let after = call.order > self.write.call().0;
        match call.act {
            Act::Stat => verified && !call.is_access() && call.outcome.is_ok(),
            Act::ReadLink => verified && directory_kind_probe(call),
            Act::Open if after => file_open(call).is_some() && (!writable(call) || verified),
            Act::Change if after => cargo_timestamp(log, call, key),
            _ => false,
        }
    }
}

pub(super) struct Binding {
    writer: Write,
    calls: BTreeSet<OpenOrder>,
    stamp: Stamp,
}

impl Binding {
    pub(super) fn stamp(&self, call: &Question) -> Option<Stamp> {
        ((call.order, call.pid) == self.writer.call() && self.writer.matches(call))
            .then_some(self.stamp)
    }

    pub(super) fn admits(&self, call: &Question) -> bool {
        self.calls.contains(&(call.order, call.pid))
    }

    pub(super) fn proves_open(&self, call: &Question) -> bool {
        self.admits(call) && file_open(call).is_some()
    }
}

pub(super) fn matches_stamp(root: &Root, path: &Path, retired: Stamp) -> bool {
    plain(path)
        && retired.kind() == Kind::File
        && retired.links() == 1
        && path
            .strip_prefix(root.path())
            .is_ok_and(|relative| root.stat(relative) == Ok(retired))
}

fn writable(question: &Question) -> bool {
    ["O_RDWR", "O_WRONLY", "O_TRUNC", "O_CREAT", "O_APPEND"]
        .into_iter()
        .any(|flag| question.flag(flag))
}

fn write_open(question: &Question) -> bool {
    file_open(question).is_some() && (question.flag("O_WRONLY") || question.flag("O_RDWR"))
}

fn cargo_timestamp(log: &QuestionLog, question: &Question, key: OpenOrder) -> bool {
    question.call == "utimensat"
        && question.outcome.is_ok()
        && question.path.as_os_str().is_empty()
        && matches!(&question.base, Base::Descriptor(path) if path == &spelled(question))
        && log
            .cargo_program_calls()
            .binary_search_by_key(&key, |call| (call.order, call.pid))
            .is_ok_and(|index| log.cargo_program_calls()[index].program == CargoProgram::Cargo)
}
