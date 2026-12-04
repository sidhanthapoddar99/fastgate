//! Evidence about outputs and directory traversals from a recorded Cargo build.

mod lookup;
mod output_touches;
mod overwrite;
mod replacement;
mod replay;
mod traversal;
mod written;

use fastgate_answer::{Kind, Refused, Root, Stamp};
use fastgate_observe::{Act, Follow, Kernel, Question, QuestionLog};
use replay::{Entry, Generation, OpenOrder, Replay};
use rustix::io::Errno;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

#[derive(Default)]
pub struct CargoGeneratedOpens {
    opens: BTreeMap<u64, Open>,
    created_paths: lookup::Replayed,
    created_dirs: traversal::Created,
    written_dirs: written::Written,
    replaced: BTreeMap<PathBuf, output_touches::Binding>,
}

/// A compiler replacement authenticated against a rebuilt Cargo unit by the native adapter.
#[derive(Clone, Debug)]
pub struct CargoReplacementEvidence {
    pub source: PathBuf,
    pub destination: PathBuf,
    pub directory_created: (u64, u32),
    pub created: (u64, u32),
    pub unlinked: Option<(u64, u32)>,
    pub renamed: (u64, u32),
    pub directory_removed: (u64, u32),
    pub retired: Stamp,
    /// Additional authenticated questions on the destination, keyed by order and PID.
    pub calls: Vec<(u64, u32)>,
}

/// An authenticated in-place rewrite of a rebuilt unit's named output.
#[derive(Clone, Debug)]
pub struct CargoOverwriteEvidence {
    pub path: PathBuf,
    pub opened: (u64, u32),
    pub unlinked: Option<(u64, u32)>,
    pub retired: Stamp,
    /// Additional authenticated questions on the output, keyed by order and PID.
    pub calls: Vec<(u64, u32)>,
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
        Self::read_with_replacements(log, artifact_root, &[])
    }

    /// Classifies generated opens with authenticated compiler replacements for this log.
    pub fn read_with_replacements(
        log: &QuestionLog,
        artifact_root: &Path,
        replacements: &[CargoReplacementEvidence],
    ) -> Self {
        Self::read_with_evidence(log, artifact_root, replacements, &[])
    }

    /// Classifies exact compiler replacements and in-place rewrites in one log.
    pub fn read_with_evidence(
        log: &QuestionLog,
        artifact_root: &Path,
        replacements: &[CargoReplacementEvidence],
        overwrites: &[CargoOverwriteEvidence],
    ) -> Self {
        let Ok(root) = Root::pin(artifact_root) else {
            return Self::default();
        };
        let ambiguous = ambiguous_outputs(replacements, overwrites);
        let Some((replay, namespace, candidates)) =
            Replay::read(log, &root, replacements, &ambiguous)
        else {
            return Self::default();
        };
        let creates = lookup::Creates::read(log);
        let created_paths = lookup::replayed(log, &root, &replay, &namespace, &creates);
        let written_dirs = written::Written::read(log, &root, &replay, &namespace);
        let created_dirs = traversal::Created::read(log, &root, &namespace);
        let mut opens = BTreeMap::new();
        let mut replaced = overwrite::read(log, &root, &namespace, overwrites, &ambiguous);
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
            if let Some(binding) = stamp.and_then(|stamp| candidates.binding(path, file, stamp)) {
                replaced.insert(path.to_owned(), binding);
            }
            for prior in &file.earlier {
                remember(log, &namespace, &mut opens, &prior.path, &prior.opens, None);
            }
        }
        Self {
            opens,
            created_paths,
            created_dirs,
            written_dirs,
            replaced,
        }
    }

    /// Whether this recorded open named a regular file proved as an output of the run.
    pub fn proves(&self, call: &Question) -> bool {
        self.witness(call).is_some()
            || call.act == Act::Open && call.outcome.is_ok() && self.replayed_lookup(call)
            || !self.replaced.is_empty()
                && file_open(call).is_some_and(|path| {
                    self.replaced
                        .get(path)
                        .is_some_and(|proof| proof.proves_open(call))
                })
    }

    pub(crate) fn replayed_lookup(&self, call: &Question) -> bool {
        self.created_paths.contains(call)
    }

    pub(crate) fn has_no_replacements(&self) -> bool {
        self.replaced.is_empty()
    }

    pub(crate) fn replacement_call(&self, call: &Question, path: &Path) -> bool {
        self.replaced
            .get(path)
            .is_some_and(|proof| proof.admits(call))
    }

    pub(crate) fn replaced_path(&self, path: &Path) -> bool {
        self.replaced.contains_key(path)
    }

    pub(crate) fn replacement_stamp(&self, call: &Question, path: &Path) -> Option<Stamp> {
        self.replaced.get(path)?.stamp(call)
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

fn ambiguous_outputs<'a>(
    replacements: &'a [CargoReplacementEvidence],
    overwrites: &'a [CargoOverwriteEvidence],
) -> BTreeSet<&'a Path> {
    let mut seen = BTreeSet::new();
    replacements
        .iter()
        .map(|proof| proof.destination.as_path())
        .chain(overwrites.iter().map(|proof| proof.path.as_path()))
        .filter(|path| !seen.insert(*path))
        .collect()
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
            (stamp.kind() == Kind::File
                && stamp.links() == 1
                && file
                    .replacement
                    .as_deref()
                    .is_none_or(|before| *before == stamp))
            .then_some((file, Some(stamp)))
        }
        Entry::Removed(file, _) if file.replacement.is_none() && absent(root, path) => {
            Some((file, None))
        }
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
