//! The exact executables made by one recorded Cargo producer.

use crate::folder::Folder;
use fastgate_observe::ordinary::{InputStamp, declared_input};
use fastgate_observe::{Act, InputKind, Kernel, Question, QuestionLog};
use rustix::{
    fd::OwnedFd,
    fs::{self, AtFlags, Mode, OFlags, StatxFlags},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::time::Instant;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Generation {
    target: (u64, u64),
    build: (u64, u64),
}

impl Generation {
    pub(super) fn claim(folder: &Folder) -> Result<Self, String> {
        Ok(Self {
            target: folder.claim_child("cargo-target")?.identity(),
            build: folder.claim_child("cargo-build")?.identity(),
        })
    }

    pub(super) fn open(&self, folder: &Folder) -> Result<Roots, String> {
        let target = Folder::reopen_claim(&folder.path().join("cargo-target"), self.target)?;
        let build = Folder::reopen_claim(&folder.path().join("cargo-build"), self.build)?;
        Ok(Roots { target, build })
    }
}

pub(super) struct Roots {
    target: Folder,
    build: Folder,
}

impl Roots {
    pub(super) fn target(&self) -> &Path {
        self.target.path()
    }

    pub(super) fn build(&self) -> &Path {
        self.build.path()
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

    fn identity(&self, executable: &Path) -> Option<Identity> {
        for root in [&self.target, &self.build] {
            let Ok(relative) = executable.strip_prefix(root.path()) else {
                continue;
            };
            if !plain(relative) || relative.as_os_str().is_empty() {
                return None;
            }
            let flags = OFlags::PATH | OFlags::CLOEXEC | OFlags::NOFOLLOW;
            let dir = fs::open(root.path(), flags | OFlags::DIRECTORY, Mode::empty()).ok()?;
            let stat = fs::fstat(&dir).ok()?;
            if (stat.st_dev, stat.st_ino) != root.identity() {
                return None;
            }
            return pinned_executable(dir, relative, flags);
        }
        None
    }
}

const MOUNT_ID: StatxFlags = StatxFlags::from_bits_retain(libc::STATX_MNT_ID_UNIQUE);

/// Walk one component per descriptor-relative open. The recorder can replay these
/// opens while links and mount crossings remain disallowed.
fn pinned_executable(mut directory: OwnedFd, relative: &Path, flags: OFlags) -> Option<Identity> {
    let mount = fs::statx(&directory, "", AtFlags::EMPTY_PATH, MOUNT_ID).ok()?;
    if mount.stx_mask & MOUNT_ID.bits() == 0 {
        return None;
    }
    let mut names = relative.iter().peekable();
    while let Some(name) = names.next() {
        if names.peek().is_none() {
            let fd = fs::openat(&directory, name, flags, Mode::empty()).ok()?;
            return Identity::from_fd(fd).filter(|file| file.mount == mount.stx_mnt_id);
        }
        directory = fs::openat(&directory, name, flags | OFlags::DIRECTORY, Mode::empty()).ok()?;
        let stat = fs::statx(&directory, "", AtFlags::EMPTY_PATH, MOUNT_ID).ok()?;
        if stat.stx_mask & MOUNT_ID.bits() == 0 || stat.stx_mnt_id != mount.stx_mnt_id {
            return None;
        }
    }
    None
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
pub(super) struct Witness {
    stamp: InputStamp,
    identity: Identity,
}

impl Witness {
    pub(super) fn snapshot(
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

    pub(super) fn path(&self) -> &Path {
        self.stamp.key().0
    }

    pub(super) fn stamp(&self) -> InputStamp {
        self.stamp.clone()
    }

    pub(super) fn check(&self, roots: &Roots) -> bool {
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
    pub(super) executed: BTreeSet<PathBuf>,
    imported: BTreeSet<PathBuf>,
}

impl Made {
    fn remove(&mut self, path: &Path) {
        self.created.retain(|entry| !entry.starts_with(path));
        self.executed.retain(|entry| !entry.starts_with(path));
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
            made.executed.insert(path);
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
