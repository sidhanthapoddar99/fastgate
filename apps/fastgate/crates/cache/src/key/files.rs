use super::{Hash, feed};
use crate::{Input, InputKind, Presence, Unkeyable};
use rustix::fd::{AsRawFd, OwnedFd};
use rustix::fs::{self, CWD, Dir, FileType, Mode, OFlags, ResolveFlags, Stat};
use rustix::io::Errno;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const PIN: OFlags = OFlags::PATH.union(OFlags::CLOEXEC);
const INSIDE: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_XDEV);

pub(super) struct Root(OwnedFd);

pub(super) struct Entry {
    pub content: Hash,
    pub revision: Hash,
    pub presence: Presence,
    pub recently_changed: bool,
}

impl Root {
    pub fn open(path: &Path) -> Result<Self, Unkeyable> {
        if !path.is_absolute() || protected(path) {
            return Err(Unkeyable(
                "the project root is outside the cache input policy".into(),
            ));
        }
        fs::openat2(
            CWD,
            path,
            PIN | OFlags::DIRECTORY,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )
        .map(Self)
        .map_err(|_| Unkeyable("the project root could not be pinned".into()))
    }

    pub fn capture(
        &self,
        input: &Input,
        now: SystemTime,
        owner: rustix::process::Pid,
    ) -> Result<Entry, Unkeyable> {
        if input.kind == InputKind::CpuAffinity && input.path == Path::new(".") {
            return affinity(owner);
        }
        let path = &input.path;
        if !normalized(path) || protected(path) {
            return Err(Unkeyable(
                "a project input path is outside the cache input policy".into(),
            ));
        }
        match self.pin(path) {
            Ok(fd) => self.present(input, fd, now),
            Err(Errno::NOENT) => self.absent(path, now),
            Err(_) => Err(Unkeyable("a project input could not be pinned".into())),
        }
    }

    fn pin(&self, path: &Path) -> Result<OwnedFd, Errno> {
        fs::openat2(&self.0, path, PIN, Mode::empty(), INSIDE)
    }

    fn present(&self, input: &Input, fd: OwnedFd, now: SystemTime) -> Result<Entry, Unkeyable> {
        let unavailable = || Unkeyable("a project input changed or could not be read".into());
        let meta = fs::fstat(&fd).map_err(|_| unavailable())?;
        let file_revision = revision(&meta);
        let mut hash = Sha256::new();
        if input.kind != InputKind::Directory {
            feed(&mut hash, b"mode", &meta.st_mode.to_le_bytes());
            feed(&mut hash, b"uid", &meta.st_uid.to_le_bytes());
            feed(&mut hash, b"gid", &meta.st_gid.to_le_bytes());
        }
        match input.kind {
            InputKind::Content | InputKind::Executable => file(&mut hash, &fd, &meta)?,
            InputKind::Directory => directory(&mut hash, &fd)?,
            InputKind::Metadata => metadata(&mut hash, &meta, &file_revision),
            InputKind::Existence | InputKind::WorkingDirectory => {}
            InputKind::CpuAffinity => return Err(unavailable()),
        }
        let again = self
            .pin(&input.path)
            .and_then(fs::fstat)
            .map_err(|_| unavailable())?;
        if file_revision != revision(&again) {
            return Err(unavailable());
        }
        Ok(Entry {
            content: hash.finalize().into(),
            revision: self.ancestors(&input.path, &file_revision)?,
            presence: Presence::Present,
            recently_changed: recent(&meta, now),
        })
    }

    fn ancestors(&self, path: &Path, entry: &Hash) -> Result<Hash, Unkeyable> {
        let mut hash = Sha256::new();
        feed(&mut hash, b"entry", entry);
        for path in path.ancestors().skip(1) {
            let path = root_if_empty(path);
            let result = self.pin(path).and_then(fs::fstat);
            match result {
                Ok(stat) => feed(&mut hash, b"ancestor", &revision(&stat)),
                Err(Errno::NOENT) => feed(&mut hash, b"absent ancestor", b""),
                Err(_) => return Err(Unkeyable("an input ancestor could not be pinned".into())),
            }
        }
        Ok(hash.finalize().into())
    }

    /// Keep the closest existing ancestor's revision. A create-and-remove between the two
    /// snapshots changes it even when the last path is still absent.
    fn absent(&self, path: &Path, now: SystemTime) -> Result<Entry, Unkeyable> {
        let parent = path
            .ancestors()
            .skip(1)
            .map(root_if_empty)
            .find_map(|p| match self.pin(p) {
                Err(Errno::NOENT) => None,
                found => Some(found),
            });
        let parent = parent
            .ok_or(Errno::NOENT)
            .and_then(|fd| fd)
            .and_then(fs::fstat)
            .map_err(|_| Unkeyable("a missing input's parent could not be pinned".into()))?;
        Ok(Entry {
            content: Sha256::digest(b"absent").into(),
            revision: self.ancestors(path, &revision(&parent))?,
            presence: Presence::Missing,
            recently_changed: recent(&parent, now),
        })
    }
}

pub(super) fn affinity(owner: rustix::process::Pid) -> Result<Entry, Unkeyable> {
    use rustix::thread::{CpuSet, sched_getaffinity};
    let set = sched_getaffinity(Some(owner))
        .map_err(|_| Unkeyable("the observable cpu affinity could not be read".into()))?;
    let mask = (0..CpuSet::MAX_CPU)
        .filter(|&cpu| set.is_set(cpu))
        .map(|cpu| cpu as u32);
    let digest = affinity_digest(mask);
    Ok(Entry {
        content: digest,
        revision: digest,
        presence: Presence::Present,
        recently_changed: false,
    })
}

pub(super) fn affinity_digest(mask: impl IntoIterator<Item = u32>) -> Hash {
    let mut hash = Sha256::new();
    for cpu in mask {
        feed(&mut hash, b"visible cpu", &cpu.to_le_bytes());
    }
    hash.finalize().into()
}

fn root_if_empty(path: &Path) -> &Path {
    if path.as_os_str().is_empty() {
        Path::new(".")
    } else {
        path
    }
}

fn metadata(hash: &mut Sha256, stat: &Stat, revision: &Hash) {
    feed(hash, b"stat", revision);
    feed(hash, b"atime", &stat.st_atime.to_le_bytes());
    feed(hash, b"atime ns", &stat.st_atime_nsec.to_le_bytes());
    feed(hash, b"blocks", &stat.st_blocks.to_le_bytes());
    feed(hash, b"block size", &stat.st_blksize.to_le_bytes());
    feed(hash, b"device represented", &stat.st_rdev.to_le_bytes());
}

fn normalized(path: &Path) -> bool {
    if path == Path::new(".") {
        return true;
    }
    let mut rebuilt = PathBuf::new();
    for part in path.components() {
        let Component::Normal(name) = part else {
            return false;
        };
        rebuilt.push(name);
    }
    !rebuilt.as_os_str().is_empty() && rebuilt.as_os_str() == path.as_os_str()
}

fn protected(path: &Path) -> bool {
    path.iter().any(|name| {
        let name = name.as_encoded_bytes();
        matches!(name, b".cswap" | b".git" | b".env")
            || name.starts_with(b".env.") && name != b".env.template"
    })
}

/// Stream the bytes of the pinned inode. No project symlink can be followed between checking the
/// file type and opening it, and untracked files use the same byte hash as tracked files.
fn file(hash: &mut Sha256, fd: &OwnedFd, meta: &Stat) -> Result<(), Unkeyable> {
    if FileType::from_raw_mode(meta.st_mode) != FileType::RegularFile {
        return Err(Unkeyable("a content input is not a regular file".into()));
    }
    let proc_path = format!("/proc/self/fd/{}", fd.as_raw_fd());
    let read = || -> std::io::Result<Hash> {
        let fd = fs::open(
            proc_path.as_str(),
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOATIME,
            Mode::empty(),
        )?;
        let mut file = std::fs::File::from(fd);
        let mut digest = Sha256::new();
        let mut buf = [0; 8192];
        loop {
            let count = file.read(&mut buf)?;
            if count == 0 {
                return Ok(digest.finalize().into());
            }
            digest.update(&buf[..count]);
        }
    };
    let digest = read().map_err(|_| Unkeyable("a pinned input could not be read".into()))?;
    feed(hash, b"bytes", &digest);
    Ok(())
}

fn directory(hash: &mut Sha256, fd: &OwnedFd) -> Result<(), Unkeyable> {
    let unreadable = |_| Unkeyable("an input directory could not be listed".into());
    let opened = fs::openat(
        fd,
        c".",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOATIME,
        Mode::empty(),
    )
    .map_err(unreadable)?;
    let mut entries = Dir::new(opened)
        .map_err(unreadable)?
        .map(|entry| {
            entry.map(|entry| {
                (
                    entry.file_name().to_bytes().to_vec(),
                    entry.file_type().as_raw_mode(),
                )
            })
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(unreadable)?;
    entries.sort_unstable();
    for (name, kind) in entries {
        feed(hash, b"name", &name);
        feed(hash, b"type", &kind.to_le_bytes());
    }
    Ok(())
}

/// The object's identity and change times, for detecting edits and replacements during the run.
/// Access times alone can change because the runner or the snapshotter reads the file.
fn revision(meta: &Stat) -> Hash {
    Sha256::new()
        .chain_update(meta.st_dev.to_le_bytes())
        .chain_update(meta.st_ino.to_le_bytes())
        .chain_update(meta.st_mode.to_le_bytes())
        .chain_update(meta.st_uid.to_le_bytes())
        .chain_update(meta.st_gid.to_le_bytes())
        .chain_update(meta.st_nlink.to_le_bytes())
        .chain_update(meta.st_size.to_le_bytes())
        .chain_update(meta.st_mtime.to_le_bytes())
        .chain_update(meta.st_mtime_nsec.to_le_bytes())
        .chain_update(meta.st_ctime.to_le_bytes())
        .chain_update(meta.st_ctime_nsec.to_le_bytes())
        .finalize()
        .into()
}

fn recent(meta: &Stat, now: SystemTime) -> bool {
    let changed = u64::try_from(meta.st_ctime)
        .ok()
        .and_then(|secs| UNIX_EPOCH.checked_add(Duration::new(secs, meta.st_ctime_nsec as u32)));
    changed
        .and_then(|changed| now.duration_since(changed).ok())
        .is_none_or(|age| age < Duration::from_secs(2))
}
