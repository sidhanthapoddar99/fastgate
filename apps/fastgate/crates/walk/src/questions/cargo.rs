//! File generations established by one recorded Cargo process.

use super::changes::{normal, spelled, writes_bytes};
use crate::Roots;
use fastgate_observe::{Act, Kernel, Question, QuestionLog};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

#[derive(Default)]
pub(super) struct Outputs(BTreeMap<PathBuf, Vec<Generation>>);

struct Generation {
    order: u64,
    producer: Option<u32>,
}

impl Outputs {
    pub(super) fn of(log: &QuestionLog, roots: &Roots) -> Self {
        let mut calls: Vec<_> = log.questions().iter().chain(log.outputs()).collect();
        calls.sort_by_key(|call| call.order);
        let mut outputs = Self::default();
        for calls in calls.chunk_by(|a, b| a.order == b.order) {
            outputs.observe(calls, roots);
        }
        outputs
    }

    fn observe(&mut self, calls: &[&Question], roots: &Roots) {
        match calls {
            [call] if call.outcome.is_ok() => self.single(call, roots),
            [from, to] if from.outcome.is_ok() && to.outcome.is_ok() => {
                self.transfer(from, to, roots);
            }
            _ => {}
        }
    }

    fn single(&mut self, call: &Question, roots: &Roots) {
        let Some(path) = scratch_path(call, roots) else {
            return;
        };
        match call.act {
            Act::Open
                if makes_bytes(call, &path) && call.flag("O_CREAT") && call.flag("O_EXCL") =>
            {
                self.record(path, call, Some(call.pid));
            }
            Act::Open if writes_bytes(call) && !self.owns(&path, call) => {
                self.record(path, call, None);
            }
            Act::Change
                if matches!(
                    call.call,
                    "unlink"
                        | "unlinkat"
                        | "rmdir"
                        | "mkdir"
                        | "mkdirat"
                        | "symlink"
                        | "symlinkat"
                        | "mknod"
                        | "mknodat"
                        | "truncate"
                        | "truncate64"
                        | "ftruncate"
                        | "ftruncate64"
                ) =>
            {
                self.record(path, call, None);
            }
            _ => {}
        }
    }

    fn transfer(&mut self, from: &Question, to: &Question, roots: &Roots) {
        let source = scratch_path(from, roots);
        let destination = scratch_path(to, roots);
        let rename = matches!(from.call, "rename" | "renameat" | "renameat2");
        let owned = rename
            && from.pid == to.pid
            && from.call == to.call
            && !from.flag("RENAME_EXCHANGE")
            && source
                .as_deref()
                .is_some_and(|source| self.owns(source, from));
        if let Some(source) = source {
            self.record(source, from, None);
        }
        if let Some(destination) = destination {
            self.record(destination, to, owned.then_some(to.pid));
        }
    }

    fn record(&mut self, path: PathBuf, call: &Question, producer: Option<u32>) {
        self.0.entry(path).or_default().push(Generation {
            order: call.order,
            producer,
        });
    }

    /// A process can establish that its own completed create or truncation preceded its read.
    /// Syscalls from other processes can overlap in the trace.
    pub(super) fn owns(&self, path: &Path, call: &Question) -> bool {
        let Some(owned) = self.latest(path, call.order) else {
            return false;
        };
        owned.producer == Some(call.pid)
            && !path.ancestors().skip(1).any(|parent| {
                self.latest(parent, call.order)
                    .is_some_and(|change| change.order > owned.order)
            })
    }

    fn latest(&self, path: &Path, order: u64) -> Option<&Generation> {
        self.0
            .get(path)?
            .iter()
            .rev()
            .find(|change| change.order < order)
    }
}

fn scratch_path(call: &Question, roots: &Roots) -> Option<PathBuf> {
    let path = normal(&spelled(call));
    (roots.in_artifacts(&path) && !path.components().any(|part| part == Component::ParentDir))
        .then_some(path)
}

pub(super) fn makes_bytes(call: &Question, path: &Path) -> bool {
    !call.flag("O_PATH")
        && (call.flag("O_TRUNC") || call.flag("O_CREAT") && call.flag("O_EXCL"))
        && matches!(&call.kernel, Some(Kernel::Path(actual)) if normal(actual) == path)
}
