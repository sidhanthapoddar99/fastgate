//! The exact executables made by one recorded Cargo producer.

use crate::folder::Folder;
use fastgate_observe::ordinary::{InputStamp, declared_input};
use fastgate_observe::{Act, InputKind, Kernel, Question, QuestionLog};
use rustix::{
    fd::OwnedFd,
    fs::{self, AtFlags, Mode, OFlags, StatxFlags},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::time::Instant;

pub(in crate::nextest::fork) struct Roots {
    target: ArtifactRoot,
    build: ArtifactRoot,
}

impl Roots {
    pub(super) fn new([target, build]: [Folder; 2]) -> Self {
        Self {
            target: ArtifactRoot::from_folder(target),
            build: ArtifactRoot::from_folder(build),
        }
    }

    pub(in crate::nextest::fork) fn retired(
        root: &Path,
        target: &Path,
        build: &Path,
    ) -> Option<Self> {
        Some(Self {
            target: ArtifactRoot::checkout(root, target)?,
            build: ArtifactRoot::checkout(root, build)?,
        })
    }

    pub(in crate::nextest::fork) fn target(&self) -> &Path {
        self.target.path.as_path()
    }

    pub(in crate::nextest::fork) fn build(&self) -> &Path {
        self.build.path.as_path()
    }

    pub(super) fn pristine(&self) -> bool {
        [self.target(), self.build()]
            .iter()
            .all(|path| std::fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none()))
    }

    fn contains(&self, path: &Path) -> bool {
        path.strip_prefix(self.target())
            .or_else(|_| path.strip_prefix(self.build()))
            .is_ok_and(plain)
    }

    fn identity(&self, executable: &Path) -> Option<ExecutableIdentity> {
        for root in [&self.target, &self.build] {
            let Ok(relative) = executable.strip_prefix(root.path.as_path()) else {
                continue;
            };
            if !plain(relative) || relative.as_os_str().is_empty() {
                return None;
            }
            let flags = OFlags::PATH | OFlags::CLOEXEC | OFlags::NOFOLLOW;
            let (dir, ancestors) = root.open_for_check(flags)?;
            let stat = fs::fstat(&dir).ok()?;
            if (stat.st_dev, stat.st_ino) != root.identity {
                return None;
            }
            return pinned_executable(dir, relative, flags, ancestors);
        }
        None
    }
}

struct ArtifactRoot {
    path: PathBuf,
    identity: (u64, u64),
    checkout: Option<PathBuf>,
}

impl ArtifactRoot {
    fn from_folder(folder: Folder) -> Self {
        Self {
            path: folder.path().to_owned(),
            identity: folder.identity(),
            checkout: None,
        }
    }

    fn checkout(root: &Path, path: &Path) -> Option<Self> {
        let relative = path.strip_prefix(root).ok()?;
        if !path.is_absolute()
            || !plain(relative)
            || relative.as_os_str().is_empty()
            || fastgate_observe::forbidden(path)
        {
            return None;
        }
        let dir = Self::open(path)?;
        let stat = fs::fstat(dir).ok()?;
        Some(Self {
            path: path.to_owned(),
            identity: (stat.st_dev, stat.st_ino),
            checkout: Some(root.to_owned()),
        })
    }

    fn open_for_check(&self, flags: OFlags) -> Option<(OwnedFd, Option<Vec<DirectoryRevision>>)> {
        let Some(checkout) = &self.checkout else {
            let dir = fs::open(&self.path, flags | OFlags::DIRECTORY, Mode::empty()).ok()?;
            return Some((dir, None));
        };
        let mut ancestors = Vec::new();
        let mut dir = Self::open(checkout)?;
        let first = DirectoryRevision::read(&dir)?;
        let mount = first.mount;
        ancestors.push(first);
        for name in self.path.strip_prefix(checkout).ok()? {
            dir = fs::openat(&dir, name, flags | OFlags::DIRECTORY, Mode::empty()).ok()?;
            let revision = DirectoryRevision::read(&dir)?;
            if revision.mount != mount {
                return None;
            }
            ancestors.push(revision);
        }
        Some((dir, Some(ancestors)))
    }

    fn open(path: &Path) -> Option<OwnedFd> {
        fs::openat2(
            fs::CWD,
            path,
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            fs::ResolveFlags::NO_SYMLINKS,
        )
        .ok()
    }
}

const MOUNT_ID: StatxFlags = StatxFlags::from_bits_retain(libc::STATX_MNT_ID_UNIQUE);

/// Walk one component per descriptor-relative open. The recorder can replay these
/// opens while links and mount crossings remain disallowed.
fn pinned_executable(
    mut directory: OwnedFd,
    relative: &Path,
    flags: OFlags,
    mut ancestors: Option<Vec<DirectoryRevision>>,
) -> Option<ExecutableIdentity> {
    let mount = fs::statx(&directory, "", AtFlags::EMPTY_PATH, MOUNT_ID).ok()?;
    if mount.stx_mask & MOUNT_ID.bits() == 0 {
        return None;
    }
    let mut names = relative.iter().peekable();
    while let Some(name) = names.next() {
        if names.peek().is_none() {
            let fd = fs::openat(&directory, name, flags, Mode::empty()).ok()?;
            let file = Identity::from_fd(fd).filter(|file| file.mount == mount.stx_mnt_id)?;
            return Some(ExecutableIdentity { file, ancestors });
        }
        directory = fs::openat(&directory, name, flags | OFlags::DIRECTORY, Mode::empty()).ok()?;
        let found = if let Some(revisions) = &mut ancestors {
            let revision = DirectoryRevision::read(&directory)?;
            let mount = revision.mount;
            revisions.push(revision);
            mount
        } else {
            let stat = fs::statx(&directory, "", AtFlags::EMPTY_PATH, MOUNT_ID).ok()?;
            if stat.stx_mask & MOUNT_ID.bits() == 0 {
                return None;
            }
            stat.stx_mnt_id
        };
        if found != mount.stx_mnt_id {
            return None;
        }
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ExecutableIdentity {
    #[serde(flatten)]
    file: Identity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ancestors: Option<Vec<DirectoryRevision>>,
}

/// A substituted directory may leave the final file's ctime unchanged after restoration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct DirectoryRevision {
    mount: u64,
    inode: u64,
    changed: (i64, u32),
}

impl DirectoryRevision {
    fn read(fd: &OwnedFd) -> Option<Self> {
        let kinds = StatxFlags::INO | StatxFlags::CTIME | MOUNT_ID;
        let stat = fs::statx(fd, "", AtFlags::EMPTY_PATH, kinds).ok()?;
        if stat.stx_mask & kinds.bits() != kinds.bits() {
            return None;
        }
        Some(Self {
            mount: stat.stx_mnt_id,
            inode: stat.stx_ino,
            changed: (stat.stx_ctime.tv_sec, stat.stx_ctime.tv_nsec),
        })
    }
}

fn plain(path: &Path) -> bool {
    path.components()
        .all(|part| matches!(part, Component::Normal(_)))
}

/// The pinned root and this inode identify the revision without rehashing it for every case.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Identity {
    device: u64,
    inode: u64,
    mount: u64,
    mode: u16,
    owner: u32,
    length: u64,
    changed: (i64, u32),
    modified: (i64, u32),
    born: (i64, u32),
}

impl Identity {
    fn from_fd(fd: OwnedFd) -> Option<Self> {
        let kinds = StatxFlags::BASIC_STATS | StatxFlags::BTIME | MOUNT_ID;
        let stat = fs::statx(fd, "", AtFlags::EMPTY_PATH, kinds).ok()?;
        if stat.stx_mask & kinds.bits() != kinds.bits()
            || fs::FileType::from_raw_mode(u32::from(stat.stx_mode)) != fs::FileType::RegularFile
            || stat.stx_mode & 0o111 == 0
        {
            return None;
        }
        Some(Self {
            device: fs::makedev(stat.stx_dev_major, stat.stx_dev_minor),
            inode: stat.stx_ino,
            mount: stat.stx_mnt_id,
            mode: stat.stx_mode,
            owner: stat.stx_uid,
            length: stat.stx_size,
            changed: (stat.stx_ctime.tv_sec, stat.stx_ctime.tv_nsec),
            modified: (stat.stx_mtime.tv_sec, stat.stx_mtime.tv_nsec),
            born: (stat.stx_btime.tv_sec, stat.stx_btime.tv_nsec),
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(in crate::nextest::fork) struct Witness {
    stamp: InputStamp,
    identity: ExecutableIdentity,
}

impl Witness {
    pub(in crate::nextest::fork) fn snapshot(
        root: &Path,
        roots: &Roots,
        executable: PathBuf,
        until: Instant,
    ) -> Option<Self> {
        fastgate_observe::probe::remaining(until).ok()?;
        let identity = roots.identity(&executable)?;
        let stamp = declared_input(root, executable.clone(), InputKind::FileBytes).ok()?;
        let witness = Self { identity, stamp };
        witness.check(roots).then_some(witness)
    }

    pub(in crate::nextest::fork) fn path(&self) -> &Path {
        self.stamp.key().0
    }

    pub(in crate::nextest::fork) fn stamp(&self) -> InputStamp {
        self.stamp.clone()
    }

    pub(in crate::nextest::fork) fn check(&self, roots: &Roots) -> bool {
        roots.identity(self.path()).as_ref() == Some(&self.identity)
    }
}

/// Cargo confirms that nothing was fresh in its own unit cache and emitted the terminal success
/// message. A build that only re-announced an earlier unit cannot borrow the new input trace.
pub(super) fn fresh_messages(messages: &str) -> bool {
    let mut built = false;
    let mut finished = false;
    for line in messages.lines() {
        let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else {
            return false;
        };
        if finished {
            return false;
        }
        match message["reason"].as_str() {
            Some("compiler-artifact") if message["fresh"].as_bool() == Some(false) => built = true,
            Some("compiler-artifact") => return false,
            Some("build-finished") if message["success"].as_bool() == Some(true) => finished = true,
            Some("build-finished") | None => return false,
            _ => {}
        }
    }
    built && finished
}

#[derive(Default)]
pub(super) struct Made {
    pub(super) created: BTreeSet<PathBuf>,
    pub(super) executed: BTreeMap<PathBuf, Vec<(u64, u32)>>,
    imported: BTreeSet<PathBuf>,
}

impl Made {
    fn remove(&mut self, path: &Path) {
        self.created.retain(|entry| !entry.starts_with(path));
        self.executed.retain(|entry, _| !entry.starts_with(path));
    }

    fn import(&mut self, path: PathBuf) {
        self.remove(&path);
        self.imported.insert(path);
    }

    fn can_place(&self, path: &Path) -> bool {
        path.strip_prefix("/").is_ok_and(plain)
            && !path
                .parent()
                .is_some_and(|parent| parent.ancestors().any(|name| self.imported.contains(name)))
    }

    fn import_unknown(&mut self, roots: &Roots) {
        self.import(roots.target().to_owned());
        self.import(roots.build().to_owned());
    }

    fn establishes_creation(&self, path: &Path, call: &Question) -> bool {
        // The observed generation started empty. Until a foreign install reaches this name or
        // one of its parents, Cargo can open it without O_EXCL. Once such an install happened,
        // require an exclusive creation or a known internal transfer to prove the replacement.
        call.flag("O_EXCL")
            || self.created.contains(path)
            || !path.ancestors().any(|name| self.imported.contains(name))
    }
}

/// Warm or imported outputs cannot borrow the current producer's observations. For an empty
/// generation, a recorded creation can feed an internal rename or link that installs a binary.
pub(super) fn made_in_trace(roots: &Roots, log: &QuestionLog) -> Made {
    let mut calls: Vec<_> = log.questions().iter().chain(log.outputs()).collect();
    calls.sort_by_key(|question| question.order);
    let mut made = Made::default();
    for same in calls.chunk_by(|a, b| a.order == b.order) {
        if let [question] = same {
            observe_one(roots, question, &mut made);
        } else if let [from, to] = same {
            transfer(roots, from, to, &mut made);
        }
    }
    made
}

fn observe_one(roots: &Roots, question: &Question, made: &mut Made) {
    if !question.outcome.is_ok() {
        return;
    }
    let path = named(question);
    if question.act == Act::Change && matches!(question.call, "symlink" | "symlinkat") {
        if made.can_place(&path) {
            made.import(path);
        } else {
            made.import_unknown(roots);
        }
        return;
    }
    if !roots.contains(&path) {
        return;
    }
    match question.act {
        Act::Open
            if question.flag("O_CREAT")
                && !question.flag("O_TMPFILE")
                && matches!(&question.kernel, Some(Kernel::Path(actual)) if *actual == path)
                && made.establishes_creation(&path, question) =>
        {
            made.executed.remove(&path);
            made.created.insert(path);
        }
        Act::Open if question.flag("O_WRONLY") || question.flag("O_RDWR") => {
            made.executed.remove(&path);
        }
        Act::Exec if made.created.contains(&path) => {
            made.executed
                .entry(path)
                .or_default()
                .push((question.order, question.pid));
        }
        Act::Change if matches!(question.call, "rmdir" | "unlink" | "unlinkat") => {
            made.remove(&path);
        }
        Act::Change => {
            made.executed.remove(&path);
        }
        _ => {}
    }
}

fn transfer(roots: &Roots, from: &Question, to: &Question, made: &mut Made) {
    if !from.outcome.is_ok() || !to.outcome.is_ok() || from.pid != to.pid || from.call != to.call {
        return;
    }
    let rename = matches!(from.call, "rename" | "renameat" | "renameat2");
    if !rename && !matches!(from.call, "link" | "linkat") {
        return;
    }
    let source = named(from);
    let destination = named(to);
    if !made.can_place(&destination) || (rename && !made.can_place(&source)) {
        // A parent traversal or a path below an imported alias can resolve into either root.
        made.import_unknown(roots);
        return;
    }
    let exchange = from.flag("RENAME_EXCHANGE");
    let known = made.created.contains(&source) && !exchange;
    if rename && roots.contains(&source) {
        if known {
            made.remove(&source);
        } else {
            // rename may be a no-op when its names already link to the same inode.
            made.import(source);
        }
    }
    if roots.contains(&destination) {
        if known {
            made.remove(&destination);
            made.created.insert(destination);
        } else {
            made.import(destination);
        }
    }
}

fn named(question: &Question) -> PathBuf {
    question.base.directory().join(&question.path)
}

#[cfg(test)]
mod tests;
