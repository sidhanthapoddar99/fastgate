//! Identify reads whose effect is covered again by a freshly checked Rust producer.

use fastgate_answer::Kind;
use fastgate_observe::{Act, Kernel, Question, QuestionLog};
use fastgate_reuse::{CutLabel, CutUnit};
use fastgate_tree::Ask;
use fastgate_walk::{Seen, Walked};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

pub(super) fn classify(log: &QuestionLog, walk: &Walked, unit: CutUnit) -> Vec<CutLabel> {
    let access = source_reads(log);
    let shape = walk.shape();
    shape
        .labels()
        .filter_map(|id| {
            let label = shape.label(id);
            let ask = shape.ask(id);
            if !ask.intersects(Ask::READ | Ask::STAT)
                || ask.intersects(Ask::EXEC | Ask::LINK | Ask::LIST)
                || !matches!(walk.seen(&label), Some(Seen::Present(p)) if p.stamp().kind() == Kind::File)
                || access.get(&walk.path(&label)?) != Some(&true)
            {
                return None;
            }
            Some(CutLabel { unit, ordinal: id.index() as u32 })
        })
        .collect()
}

fn source_reads(log: &QuestionLog) -> BTreeMap<PathBuf, bool> {
    let mut paths = BTreeMap::new();
    let calls = log
        .questions()
        .iter()
        .chain(log.outputs())
        .chain(log.projected_openings());
    for call in calls {
        let spelled = call.base.directory().join(&call.path);
        let actual = match &call.kernel {
            Some(Kernel::Path(path)) => Some(path.as_path()),
            _ => None,
        };
        let verified = trusted_read(log, call, &spelled, actual);
        for path in std::iter::once(spelled.as_path()).chain(actual) {
            if !eligible(path, log.root()) {
                continue;
            }
            paths
                .entry(path.to_owned())
                .and_modify(|all| *all &= verified)
                .or_insert(verified);
        }
    }
    paths
}

fn trusted_read(log: &QuestionLog, call: &Question, spelled: &Path, actual: Option<&Path>) -> bool {
    log.verified_cargo_call(call.order, call.pid)
        && call.outcome.is_ok()
        && match call.act {
            Act::Open => {
                actual == Some(spelled)
                    && ![
                        "O_WRONLY",
                        "O_RDWR",
                        "O_CREAT",
                        "O_TRUNC",
                        "O_PATH",
                        "O_TMPFILE",
                    ]
                    .iter()
                    .any(|flag| call.flag(flag))
            }
            Act::Stat => actual.is_none_or(|actual| actual == spelled),
            _ => false,
        }
}

fn eligible(path: &Path, root: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "rs")
        && path.strip_prefix(root).is_ok_and(|relative| {
            relative
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
        })
}
