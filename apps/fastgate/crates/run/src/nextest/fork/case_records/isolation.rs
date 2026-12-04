//! Refuse observations that may have consumed another case's output.

use super::CaseRecord;
use crate::case::CaseId;
use fastgate_observe::{Act, Kernel, Question, QuestionLog, forbidden};
use rustix::fs::{self, FileType, Mode, OFlags, ResolveFlags};
use rustix::io::Errno;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_MUTATION_PATHS: usize = 4096;
const MAX_SUITE_MUTATIONS: usize = 65_536;

pub(super) struct Mutations {
    names: BTreeSet<PathBuf>,
    retired_name: bool,
}

impl Mutations {
    /// A passing case may be absent from a later run, so no peer may depend on its writes.
    pub(super) fn no_shared_writes(&self) -> bool {
        self.names.is_empty() && !self.retired_name
    }

    pub(super) fn from_log(log: &QuestionLog, budget: &mut usize) -> Option<Self> {
        let mut paths = BTreeSet::new();
        let mut retired_name = false;
        for question in log
            .questions()
            .iter()
            .chain(log.outputs())
            .chain(log.projected_openings())
            .filter(|q| mutation(q))
        {
            // An anonymous inode changes no name until a later link gives it one.
            if question.act == Act::Open && question.flag("O_TMPFILE") {
                continue;
            }
            retired_name |= matches!(
                question.call,
                "rename" | "renameat" | "renameat2" | "rmdir" | "unlink" | "unlinkat"
            );
            let kernel = match &question.kernel {
                Some(Kernel::Path(path) | Kernel::Deleted(path)) => Some(path.as_path()),
                Some(Kernel::Object(_)) if question.act == Act::Open => continue,
                _ => None,
            };
            let named = question.base.directory().join(&question.path);
            let spelling = plain(&named)?;
            if spelling == Path::new("/dev/null") && kernel == Some(spelling.as_path()) {
                continue;
            }
            paths.insert(spelling);
            if let Some(kernel) = kernel {
                paths.insert(plain(kernel)?);
            }
            if paths.len() > MAX_MUTATION_PATHS {
                return None;
            }
        }
        let bytes = paths
            .iter()
            .map(|path| path.as_os_str().len() + size_of::<PathBuf>())
            .sum();
        *budget = budget.checked_sub(bytes)?;
        Some(Self {
            names: paths,
            retired_name,
        })
    }
}

fn mutation(q: &Question) -> bool {
    q.outcome.is_ok()
        && (q.act == Act::Change
            || (q.act == Act::Open
                && ["O_WRONLY", "O_RDWR", "O_CREAT", "O_TRUNC", "O_TMPFILE"]
                    .into_iter()
                    .any(|flag| q.flag(flag))))
}

enum Owners {
    One(CaseId),
    Several,
}

impl Owners {
    fn other_than(&self, case: &CaseId) -> bool {
        !matches!(self, Self::One(owner) if owner == case)
    }

    fn add(&mut self, case: &CaseId) {
        if self.other_than(case) {
            *self = Self::Several;
        }
    }

    fn note(owners: &mut Option<Self>, case: &CaseId) {
        owners
            .get_or_insert_with(|| Self::One(case.clone()))
            .add(case);
    }
}

pub(super) struct Peers {
    unknown: bool,
    ambiguous: Option<Owners>,
    writers: Option<Owners>,
    started: Option<i128>,
    names: BTreeMap<PathBuf, Owners>,
    directories: BTreeMap<PathBuf, Owners>,
    identities: BTreeMap<(u64, u64), Owners>,
    metadata: BTreeMap<PathBuf, Result<Node, Errno>>,
}

#[derive(Clone, Copy)]
struct Node {
    id: (u64, u64),
    ctime: i128,
    symlink: bool,
}

impl Peers {
    pub(super) fn new(unknown: bool, started: SystemTime) -> Self {
        Self {
            unknown,
            ambiguous: None,
            writers: None,
            started: started
                .duration_since(UNIX_EPOCH)
                .ok()
                .and_then(|d| i128::try_from(d.as_nanos()).ok()),
            names: BTreeMap::new(),
            directories: BTreeMap::new(),
            identities: BTreeMap::new(),
            metadata: BTreeMap::new(),
        }
    }

    pub(super) fn add(&mut self, owner: &CaseId, mutations: &Mutations) {
        // A changed name can be recreated before the suite ends, so even an
        // existing inode may be different from the one the case changed.
        if mutations.retired_name {
            Owners::note(&mut self.ambiguous, owner);
        }
        if !mutations.names.is_empty() {
            Owners::note(&mut self.writers, owner);
        }
        for path in &mutations.names {
            if self.names.len() >= MAX_SUITE_MUTATIONS {
                Owners::note(&mut self.ambiguous, owner);
                break;
            }
            insert(&mut self.names, path.clone(), owner);
            if let Some(parent) = path.parent() {
                insert(&mut self.directories, parent.to_owned(), owner);
            }
            match self.node(path) {
                Ok(node) if !node.symlink => insert(&mut self.identities, node.id, owner),
                // A successful write may have followed the link to an object with
                // a different name. Only pre-suite inputs can survive that gap.
                _ => Owners::note(&mut self.ambiguous, owner),
            }
        }
    }

    pub(super) fn independent(&mut self, record: &CaseRecord) -> bool {
        if !self.has_unknown(&record.id) && !self.has_writes(&record.id) {
            return true;
        }
        record
            .observation
            .questions()
            .iter()
            .chain(record.observation.outputs())
            .chain(record.observation.projected_openings())
            .all(|q| self.accepts(record, q))
    }

    fn accepts(&mut self, record: &CaseRecord, q: &Question) -> bool {
        let base = q.base.directory();
        let Some(spelling) = plain(&base.join(&q.path)) else {
            // '..' crosses a link boundary. A descriptor identity by itself cannot
            // establish which link or directory the kernel walked to get there.
            return false;
        };
        let kernel = match &q.kernel {
            Some(Kernel::Path(path) | Kernel::Deleted(path)) => Some(path),
            _ => None,
        };
        let distinct = kernel.filter(|path| *path != &spelling);
        self.accepts_path(record, q, &spelling, distinct.is_some())
            && distinct.is_none_or(|path| self.accepts_path(record, q, path, false))
    }

    fn accepts_path(
        &mut self,
        record: &CaseRecord,
        q: &Question,
        path: &Path,
        has_kernel_endpoint: bool,
    ) -> bool {
        let owner = &record.id;
        if path.ancestors().any(|ancestor| {
            self.names
                .get(ancestor)
                .is_some_and(|owners| owners.other_than(owner))
        }) {
            return false;
        }
        if matches!(q.act, Act::List | Act::Stat)
            && self
                .directories
                .get(path)
                .is_some_and(|owners| owners.other_than(owner))
        {
            return false;
        }
        if self.has_writes(owner) && !self.unwritten(path, q, owner, has_kernel_endpoint) {
            return false;
        }
        // The caller has a separate before/after producer stamp for the executable.
        !self.has_unknown(owner) || path == record.executable || self.predates_suite(path, q)
    }

    fn has_writes(&self, owner: &CaseId) -> bool {
        self.writers
            .as_ref()
            .is_some_and(|writers| writers.other_than(owner))
    }

    fn has_unknown(&self, owner: &CaseId) -> bool {
        self.unknown
            || self
                .ambiguous
                .as_ref()
                .is_some_and(|writers| writers.other_than(owner))
    }

    fn unwritten(
        &mut self,
        path: &Path,
        question: &Question,
        owner: &CaseId,
        has_kernel_endpoint: bool,
    ) -> bool {
        match self.node(path) {
            Ok(node) => {
                (!node.symlink
                    || question.follow != fastgate_observe::Follow::Follow
                    || has_kernel_endpoint)
                    && self
                        .identities
                        .get(&node.id)
                        .is_none_or(|owners| !owners.other_than(owner))
            }
            Err(Errno::LOOP) => has_kernel_endpoint,
            Err(Errno::NOENT) => has_kernel_endpoint || question.outcome.errno() == Some("ENOENT"),
            Err(_) => false,
        }
    }

    fn predates_suite(&mut self, path: &Path, q: &Question) -> bool {
        let Some(started) = self.started else {
            return false;
        };
        let mut ancestors = path.ancestors();
        let Some(path) = ancestors.next() else {
            return false;
        };
        match self.node(path) {
            Ok(node) if node.ctime < started && !node.symlink => {}
            Err(Errno::NOENT) if q.outcome.errno() == Some("ENOENT") => {}
            _ => return false,
        }
        ancestors.all(|parent| {
            self.node(parent)
                .is_ok_and(|node| !node.symlink && node.ctime < started)
        })
    }

    fn node(&mut self, path: &Path) -> Result<Node, Errno> {
        if let Some(node) = self.metadata.get(path) {
            return *node;
        }
        if plain(path).is_none() {
            return Err(Errno::INVAL);
        }
        let metadata = node_without_links(path);
        if self.metadata.len() < MAX_SUITE_MUTATIONS {
            self.metadata.insert(path.to_owned(), metadata);
        }
        metadata
    }
}

fn node_without_links(path: &Path) -> Result<Node, Errno> {
    let fd = fs::openat2(
        fs::CWD,
        path,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?;
    let info = fs::fstat(&fd)?;
    Ok(Node {
        id: (info.st_dev, info.st_ino),
        ctime: i128::from(info.st_ctime) * 1_000_000_000 + i128::from(info.st_ctime_nsec),
        symlink: FileType::from_raw_mode(info.st_mode) == FileType::Symlink,
    })
}

fn insert<K: Ord>(map: &mut BTreeMap<K, Owners>, key: K, case: &CaseId) {
    map.entry(key)
        .and_modify(|owner| owner.add(case))
        .or_insert_with(|| Owners::One(case.clone()));
}

fn plain(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute()
        || path.components().any(|part| part == Component::ParentDir)
        || forbidden(path)
    {
        return None;
    }
    Some(path.components().collect())
}
