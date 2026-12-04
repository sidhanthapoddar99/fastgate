//! Evidence about outputs and directory traversals from a recorded Cargo build.

mod lookup;
mod replay;
mod traversal;
mod written;

use fastgate_answer::{Kind, Refused, Root, Stamp};
use fastgate_observe::{Act, Follow, Kernel, Question, QuestionLog};
use replay::{Entry, Generation, OpenOrder, Replay};
use rustix::io::Errno;
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

#[derive(Default)]
pub struct CargoGeneratedOpens {
    opens: BTreeMap<u64, Open>,
    created_paths: lookup::Replayed,
    created_dirs: traversal::Created,
    written_dirs: written::Written,
}

struct Open {
    pid: u32,
    path: PathBuf,
    stamp: Option<Stamp>,
}

impl CargoGeneratedOpens {
    /// Classifies opens from a complete, closed recording and a verified Cargo build directory.
    /// An unverifiable generation supplies no exception to the ordinary open checks.
    pub fn read(log: &QuestionLog, artifact_root: &Path) -> Self {
        let Ok(root) = Root::pin(artifact_root) else {
            return Self::default();
        };
        let Some((replay, namespace)) = Replay::read(log, &root) else {
            return Self::default();
        };
        let creates = lookup::Creates::read(log);
        let created_paths = lookup::replayed(log, &root, &replay, &namespace, &creates);
        let written_dirs = written::Written::read(log, &root, &replay, &namespace);
        let created_dirs = traversal::Created::read(log, &root, &namespace);
        let mut opens = BTreeMap::new();
        for (path, entry) in &replay.0 {
            let Some((file, stamp)) = retired(&root, path, entry) else {
                continue;
            };
            if !retired_moves(&root, &replay, file)
                || !creates.owns(log, &namespace, path, file, entry)
            {
                continue;
            }
            remember(log, &namespace, &mut opens, path, &file.opens, stamp);
            for prior in &file.earlier {
                remember(log, &namespace, &mut opens, &prior.path, &prior.opens, None);
            }
        }
        Self {
            opens,
            created_paths,
            created_dirs,
            written_dirs,
        }
    }

    /// Whether this recorded open named a regular generation made within the run.
    pub fn proves(&self, call: &Question) -> bool {
        self.witness(call).is_some()
            || call.act == Act::Open && call.outcome.is_ok() && self.replayed_lookup(call)
    }

    pub(crate) fn replayed_lookup(&self, call: &Question) -> bool {
        self.created_paths.contains(call)
    }

    /// The retired identity of an exact directory written by the verified Cargo lineage.
    pub(crate) fn written_directory(&self, call: &Question, path: &Path) -> Option<Stamp> {
        self.written_dirs.stamp(call, path)
    }

    /// The retired stamp of a generated directory traversed by this exact recorded call.
    pub(crate) fn created_directory(&self, call: &Question, path: &Path) -> Option<Stamp> {
        self.created_dirs.stamp(call, path)
    }

    pub(crate) fn witness(&self, call: &Question) -> Option<Option<Stamp>> {
        let path = file_open(call)?;
        let proof = self.opens.get(&call.order)?;
        (proof.path == path && proof.pid == call.pid).then_some(proof.stamp)
    }
}

/// These failed calls can be reproduced by proving the exact name is a directory.
pub(crate) fn directory_kind_probe(call: &Question) -> bool {
    call.follow == Follow::NoFollow
        && !call.path.as_os_str().is_empty()
        && matches!(
            (call.act, call.call, call.outcome.errno()),
            (Act::ReadLink, "readlink" | "readlinkat", Some("EINVAL"))
                | (Act::Change, "mkdir" | "mkdirat", Some("EEXIST"))
        )
}

fn retired<'a>(
    root: &Root,
    path: &Path,
    entry: &'a Entry,
) -> Option<(&'a Generation, Option<Stamp>)> {
    match entry {
        Entry::File(file) => {
            let name = path.strip_prefix(root.path()).ok()?;
            let stamp = root.stat(name).ok()?;
            (stamp.kind() == Kind::File && stamp.links() == 1).then_some((file, Some(stamp)))
        }
        Entry::Removed(file, _) if absent(root, path) => Some((file, None)),
        _ => None,
    }
}

fn retired_moves(root: &Root, replay: &Replay, file: &Generation) -> bool {
    file.earlier.iter().all(|prior| {
        matches!(replay.0.get(&prior.path), Some(Entry::Vacated(id)) if *id == file.identity)
            && absent(root, &prior.path)
    })
}

fn absent(root: &Root, path: &Path) -> bool {
    path.strip_prefix(root.path())
        .is_ok_and(|name| root.stat(name) == Err(Refused::Errno(Errno::NOENT)))
}

fn remember(
    log: &QuestionLog,
    namespace: &replay::Namespace,
    opens: &mut BTreeMap<u64, Open>,
    path: &Path,
    calls: &[OpenOrder],
    stamp: Option<Stamp>,
) {
    for &(order, pid) in calls {
        if !log.verified_cargo_call(order, pid)
            || !namespace.direct_ancestors(log, path, (order, pid))
        {
            continue;
        }
        opens.insert(
            order,
            Open {
                path: path.to_owned(),
                pid,
                stamp,
            },
        );
    }
}

fn file_open(call: &Question) -> Option<&Path> {
    if call.act != Act::Open
        || !call.outcome.is_ok()
        || ["O_PATH", "O_DIRECTORY", "O_TMPFILE"]
            .iter()
            .any(|flag| call.flag(flag))
    {
        return None;
    }
    let Some(Kernel::Path(path)) = &call.kernel else {
        return None;
    };
    (spelled(call) == *path && plain(path)).then_some(path)
}

fn spelled(call: &Question) -> PathBuf {
    call.base
        .directory()
        .join(&call.path)
        .components()
        .collect()
}

fn plain(path: &Path) -> bool {
    path.is_absolute()
        && !path.components().any(|part| part == Component::ParentDir)
        && !fastgate_tree::forbidden(path)
}

#[cfg(test)]
mod tests;
