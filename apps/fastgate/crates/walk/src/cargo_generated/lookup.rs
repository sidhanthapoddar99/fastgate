//! Lookups of names the verified Cargo lineage made during the recorded build.

use super::replay::{Entry, Generation, Namespace, Replay};
use super::traversal::directory;
use super::{absent, directory_kind_probe, file_open, plain, retired, retired_moves, spelled};
use fastgate_answer::{Kind, Root};
use fastgate_observe::{Act, Kernel, Question, QuestionLog};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

type Creation = (u64, u32);
type Lookup = (u64, u32, Act, ResultKind, PathBuf);

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum ResultKind {
    Succeeded,
    Missing,
    DirectoryKind,
}

#[derive(Default)]
pub(super) struct Replayed(BTreeSet<Lookup>);

impl Replayed {
    pub(super) fn contains(&self, call: &Question) -> bool {
        lookup(call).is_some_and(|key| self.0.contains(&key))
    }
}

pub(super) fn replayed(
    log: &QuestionLog,
    root: &Root,
    replay: &Replay,
    namespace: &Namespace,
    creates: &Creates<'_>,
) -> Replayed {
    let files = files(log, root, replay, namespace, creates);
    Replayed(
        log.questions()
            .iter()
            .filter(|call| {
                omitted(log, call, root, replay, namespace, creates)
                    || within_lifetime(log, call, root, namespace, &files)
            })
            .filter_map(lookup)
            .collect(),
    )
}

#[derive(Default)]
pub(super) struct Creates<'a> {
    exclusive: BTreeMap<&'a Path, Creation>,
    unverified: BTreeSet<&'a Path>,
}

impl<'a> Creates<'a> {
    pub(super) fn read(log: &'a QuestionLog) -> Self {
        let mut creates = Self::default();
        for call in log.questions().iter().chain(log.outputs()) {
            if call.act != Act::Open
                || !call.outcome.is_ok()
                || !call.flag("O_CREAT")
                || call.flag("O_PATH")
                || call.flag("O_TMPFILE")
            {
                continue;
            }
            if let Some(Kernel::Path(path)) = &call.kernel
                && !log.verified_cargo_call(call.order, call.pid)
            {
                creates.unverified.insert(path);
            }
            if call.flag("O_EXCL")
                && let Some(path) = file_open(call)
            {
                creates.exclusive.insert(path, (call.order, call.pid));
            }
        }
        creates
    }

    pub(super) fn owns(
        &self,
        log: &QuestionLog,
        namespace: &Namespace,
        path: &Path,
        file: &Generation,
        entry: &Entry,
    ) -> bool {
        let origin = (file.identity, file.creator);
        let original = file.earlier.first().map_or(path, |prior| &prior.path);
        log.verified_cargo_call(origin.0, origin.1)
            && (file.exclusive
                || original.parent().is_some_and(|parent| {
                    namespace.directory_lifetime(log, parent, origin).is_some()
                }))
            && (!self.unverified.contains(original)
                || self.exclusive.get(original) == Some(&origin))
            && file
                .earlier
                .iter()
                .all(|prior| log.verified_cargo_call(prior.at.0, prior.at.1))
            && (file.earlier.is_empty() || !self.unverified.contains(path))
            && file
                .earlier
                .iter()
                .skip(1)
                .all(|prior| !self.unverified.contains(prior.path.as_path()))
            && !matches!(entry, Entry::Removed(_, (order, pid)) if !log.verified_cargo_call(*order, *pid))
    }
}

fn lookup(call: &Question) -> Option<Lookup> {
    let result = if call.outcome.is_ok() {
        ResultKind::Succeeded
    } else if directory_kind_probe(call) {
        ResultKind::DirectoryKind
    } else if eligible(call) {
        ResultKind::Missing
    } else {
        return None;
    };
    Some((call.order, call.pid, call.act, result, spelled(call)))
}

struct Lifetime {
    made: u64,
    gone: Option<u64>,
}

impl Lifetime {
    fn covers(&self, call: &Question) -> bool {
        let order = call.order;
        match call.act {
            Act::Stat => self.contains_order(order),
            Act::ReadLink => directory_kind_probe(call) && self.contains_order(order),
            Act::Change => match call.call {
                "rename" | "renameat" | "renameat2" => {
                    self.made == order || self.gone == Some(order)
                }
                "unlink" | "unlinkat" => self.gone == Some(order),
                _ => false,
            },
            _ => false,
        }
    }

    fn contains_order(&self, order: u64) -> bool {
        self.made < order && self.gone.is_none_or(|gone| order < gone)
    }
}

fn files<'a>(
    log: &QuestionLog,
    root: &Root,
    replay: &'a Replay,
    namespace: &Namespace,
    creates: &Creates<'_>,
) -> BTreeMap<&'a Path, Lifetime> {
    let mut files = BTreeMap::new();
    for (path, entry) in &replay.0 {
        let Some((file, _)) = retired(root, path, entry) else {
            continue;
        };
        if !retired_moves(root, replay, file) || !creates.owns(log, namespace, path, file, entry) {
            continue;
        }
        let mut made = file.identity;
        for prior in &file.earlier {
            files.insert(
                prior.path.as_path(),
                Lifetime {
                    made,
                    gone: Some(prior.at.0),
                },
            );
            made = prior.at.0;
        }
        let gone = match entry {
            Entry::Removed(_, (order, _)) => Some(*order),
            _ => None,
        };
        files.insert(path.as_path(), Lifetime { made, gone });
    }
    files
}

fn within_lifetime(
    log: &QuestionLog,
    call: &Question,
    root: &Root,
    namespace: &Namespace,
    files: &BTreeMap<&Path, Lifetime>,
) -> bool {
    let kind_probe = directory_kind_probe(call);
    if !(call.outcome.is_ok() || kind_probe) || !log.verified_cargo_call(call.order, call.pid) {
        return false;
    }
    let path = spelled(call);
    let Ok(relative) = path.strip_prefix(root.path()) else {
        return false;
    };
    if !plain(&path) || relative.as_os_str().is_empty() {
        return false;
    }
    if (call.outcome.is_ok() || kind_probe && call.act == Act::ReadLink)
        && files
            .get(path.as_path())
            .is_some_and(|life| life.covers(call))
    {
        return namespace.direct_ancestors(log, &path, (call.order, call.pid));
    }
    if !(kind_probe || directory_query(call, &path))
        || call.act == Act::List && !namespace.owns_listing(&path)
    {
        return false;
    }
    match namespace.directory_lifetime(log, &path, (call.order, call.pid)) {
        Some(true) => absent(root, &path),
        Some(false) => root
            .stat(relative)
            .is_ok_and(|stamp| stamp.kind() == Kind::Directory),
        None => false,
    }
}

fn directory_query(call: &Question, path: &Path) -> bool {
    match call.act {
        Act::Stat | Act::List => true,
        Act::Open => {
            !call.flag("O_CREAT")
                && !call.flag("O_TMPFILE")
                && matches!(&call.kernel, Some(Kernel::Path(actual)) if actual == path)
        }
        _ => false,
    }
}

fn eligible(call: &Question) -> bool {
    call.outcome.errno() == Some("ENOENT") && !call.path.as_os_str().is_empty()
}

fn omitted(
    log: &QuestionLog,
    call: &Question,
    root: &Root,
    replay: &Replay,
    namespace: &Namespace,
    creates: &Creates<'_>,
) -> bool {
    if !eligible(call) || !log.verified_cargo_call(call.order, call.pid) {
        return false;
    }
    let path = spelled(call);
    let Ok(relative) = path.strip_prefix(root.path()) else {
        return false;
    };
    if !plain(&path) || relative.as_os_str().is_empty() {
        return false;
    }
    if remains_absent(log, root, namespace, &path, call) {
        return true;
    }
    let Some((created, kind)) = namespace
        .directory_creation(&path)
        .map(|creation| (creation, Kind::Directory))
        .or_else(|| {
            file_creation(log, root, replay, namespace, creates, &path)
                .map(|creation| (creation, Kind::File))
        })
    else {
        return false;
    };
    namespace.proves_creation(log, root.path(), &path, call, created)
        && root
            .stat(relative)
            .is_ok_and(|stamp| stamp.kind() == kind && (kind != Kind::File || stamp.links() == 1))
}

fn remains_absent(
    log: &QuestionLog,
    root: &Root,
    namespace: &Namespace,
    path: &Path,
    call: &Question,
) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    namespace.unchanged_file_name(path)
        && !namespace.may_alias(path)
        && namespace.owns_listing(parent)
        && match namespace.directory_lifetime(log, parent, (call.order, call.pid)) {
            Some(true) => absent(root, parent),
            Some(false) => directory(root, parent).is_some(),
            None => false,
        }
        && absent(root, path)
}

fn file_creation(
    log: &QuestionLog,
    root: &Root,
    replay: &Replay,
    namespace: &Namespace,
    creates: &Creates<'_>,
    path: &Path,
) -> Option<Creation> {
    if let Some(&created) = creates.exclusive.get(path)
        && namespace.unchanged_file_name(path)
    {
        return Some(created);
    }
    let Entry::File(file) = replay.0.get(path)? else {
        return None;
    };
    if !log.verified_cargo_call(file.identity, file.creator) || !retired_moves(root, replay, file) {
        return None;
    }
    // Return order cannot identify the creator of a nonexclusive open with a foreign competitor.
    let original = file
        .earlier
        .first()
        .map_or(path, |prior| prior.path.as_path());
    let origin = (file.identity, file.creator);
    if creates.unverified.contains(original) && creates.exclusive.get(original) != Some(&origin) {
        return None;
    }

    let Some(last) = file.earlier.last() else {
        return Some(origin);
    };
    (!creates.unverified.contains(path)
        && file
            .earlier
            .iter()
            .all(|move_| log.verified_cargo_call(move_.at.0, move_.at.1))
        && file
            .earlier
            .iter()
            .skip(1)
            .all(|prior| !creates.unverified.contains(prior.path.as_path())))
    .then_some(last.at)
}
