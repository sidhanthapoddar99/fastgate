//! Exact recorded operands that traverse directories the Cargo lineage created.

use super::replay::Namespace;
use super::{plain, spelled};
use fastgate_answer::{Kind, Root, Stamp};
use fastgate_observe::{Act, Follow, Kernel, Outcome, Question, QuestionLog};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct WalkCall {
    pub(super) operand: PathBuf,
    order: u64,
    pid: u32,
    act: Act,
    syscall: &'static str,
    follow: Follow,
    flags: String,
    outcome: Outcome,
}

impl WalkCall {
    pub(super) fn read(call: &Question) -> Option<Self> {
        let operand = spelled(call);
        if !plain(&operand)
            || call.act == Act::Open
                && call.outcome.is_ok()
                && !matches!(&call.kernel, Some(Kernel::Path(actual)) if *actual == operand)
        {
            return None;
        }
        Some(Self {
            operand,
            order: call.order,
            pid: call.pid,
            act: call.act,
            syscall: call.call,
            follow: call.follow,
            flags: call.flags.clone(),
            outcome: call.outcome.clone(),
        })
    }
}

#[derive(Default)]
pub(super) struct Created {
    stamps: BTreeMap<PathBuf, Option<Stamp>>,
    walks: BTreeMap<WalkCall, Vec<PathBuf>>,
}

impl Created {
    pub(super) fn read(log: &QuestionLog, root: &Root, namespace: &Namespace) -> Self {
        let mut proof = Self::default();
        for call in log.questions().iter().chain(log.outputs()) {
            if !log.verified_cargo_call(call.order, call.pid) {
                continue;
            }
            let Some(walk) = WalkCall::read(call) else {
                continue;
            };
            if walk.operand == root.path()
                || !walk.operand.starts_with(root.path())
                || namespace.may_alias(&walk.operand)
            {
                continue;
            }
            let mut enters = Vec::new();
            for path in walk
                .operand
                .ancestors()
                .skip(1)
                .take_while(|dir| *dir != root.path())
            {
                if !namespace.owns_listing(path)
                    || namespace.directory_lifetime(log, path, (call.order, call.pid))
                        != Some(false)
                {
                    continue;
                }
                let stamp = proof
                    .stamps
                    .entry(path.to_owned())
                    .or_insert_with(|| directory(root, path));
                if stamp.is_some() {
                    enters.push(path.to_owned());
                }
            }
            if !enters.is_empty() {
                proof.walks.insert(walk, enters);
            }
        }
        proof
    }

    pub(super) fn stamp(&self, call: &Question, path: &Path) -> Option<Stamp> {
        let stamp = self.stamps.get(path).copied().flatten()?;
        let traversed = self.walks.get(&WalkCall::read(call)?)?;
        traversed
            .iter()
            .any(|directory| directory == path)
            .then_some(stamp)
    }
}

pub(super) fn directory(root: &Root, path: &Path) -> Option<Stamp> {
    let relative = path.strip_prefix(root.path()).ok()?;
    let stamp = root.stat(relative).ok()?;
    (stamp.kind() == Kind::Directory).then_some(stamp)
}
