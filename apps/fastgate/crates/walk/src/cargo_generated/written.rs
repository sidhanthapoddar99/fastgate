//! Evidence for a directory whose entries the verified Cargo lineage changes.

use super::replay::{Entry, Namespace, Replay};
use super::traversal::{WalkCall, directory};
use super::{directory_kind_probe, file_open, plain, spelled};
use fastgate_answer::{Root, Stamp};
use fastgate_observe::{Act, Question, QuestionLog};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct Written {
    dirs: BTreeMap<PathBuf, Stamp>,
    calls: BTreeSet<WalkCall>,
}

impl Written {
    pub(super) fn read(
        log: &QuestionLog,
        root: &Root,
        replay: &Replay,
        namespace: &Namespace,
    ) -> Self {
        let trace = || log.questions().iter().chain(log.outputs());
        let modified: BTreeSet<_> = trace()
            .filter(|call| call.act == Act::Change && call.outcome.is_ok() && !mkdir(call))
            .map(spelled)
            .collect();
        let generated: BTreeSet<_> = replay
            .0
            .values()
            .filter_map(|entry| match entry {
                Entry::File(file) | Entry::Removed(file, _) => Some((file.identity, file.creator)),
                _ => None,
            })
            .collect();
        let dirs = trace()
            .filter(|call| log.verified_cargo_call(call.order, call.pid))
            .filter_map(|call| written_parent(call, &generated, root, namespace))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter(|path| namespace.directory_creation(path).is_none())
            .filter(|path| namespace.stable_written_directory(log, path))
            .filter(|path| !path.ancestors().any(|dir| modified.contains(dir)))
            .filter_map(|path| directory(root, &path).map(|stamp| (path, stamp)))
            .collect();
        let calls = walk_calls(log, &dirs);
        Self { dirs, calls }
    }

    pub(super) fn stamp(&self, call: &Question, path: &Path) -> Option<Stamp> {
        let stamp = self.dirs.get(path)?;
        let walk = WalkCall::read(call)?;
        let supported =
            walk.operand.starts_with(path) && (walk.operand != path || direct_query(call));
        (supported && self.calls.contains(&walk)).then_some(*stamp)
    }
}

fn written_parent(
    call: &Question,
    generated: &BTreeSet<(u64, u32)>,
    root: &Root,
    namespace: &Namespace,
) -> Option<PathBuf> {
    let path = if call.act == Act::Open {
        let path = file_open(call)?;
        if !call.flag("O_CREAT")
            || !(call.flag("O_EXCL") || generated.contains(&(call.order, call.pid)))
        {
            return None;
        }
        path.to_owned()
    } else if entry_change(call) {
        spelled(call)
    } else {
        return None;
    };
    if !plain(&path) || namespace.may_alias(&path) {
        return None;
    }
    let parent = path.parent()?;
    parent.starts_with(root.path()).then(|| parent.to_owned())
}

fn entry_change(call: &Question) -> bool {
    call.act == Act::Change
        && call.outcome.is_ok()
        && (mkdir(call) || matches!(call.call, "rmdir" | "unlink" | "unlinkat"))
}

fn mkdir(call: &Question) -> bool {
    matches!(call.call, "mkdir" | "mkdirat")
}

fn walk_calls(log: &QuestionLog, dirs: &BTreeMap<PathBuf, Stamp>) -> BTreeSet<WalkCall> {
    if dirs.is_empty() {
        return BTreeSet::new();
    }
    log.questions()
        .iter()
        .chain(log.outputs())
        .filter(|call| log.verified_cargo_call(call.order, call.pid))
        .filter_map(WalkCall::read)
        .filter(|call| call.operand.ancestors().any(|dir| dirs.contains_key(dir)))
        .collect()
}

fn direct_query(call: &Question) -> bool {
    if !call.outcome.is_ok() {
        return directory_kind_probe(call);
    }
    match call.act {
        Act::Stat => !call.is_access(),
        Act::Open => !["O_CREAT", "O_TMPFILE", "O_WRONLY", "O_RDWR"]
            .into_iter()
            .any(|flag| call.flag(flag)),
        _ => false,
    }
}
