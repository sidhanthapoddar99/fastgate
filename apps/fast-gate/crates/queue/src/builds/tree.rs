//! An owned cache is one mount. Resolve every relative name from a pinned directory before
//! counting it or removing it. A bind mount may have the same device and inode as its backing tree.

use super::Identity;
use rustix::fd::OwnedFd;
use rustix::fs::{self, AtFlags, Dir, FileType, FlockOperation, Mode, OFlags, ResolveFlags, Stat};
use rustix::io::Errno;
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

pub(super) const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const WITHIN: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_XDEV)
    .union(ResolveFlags::NO_SYMLINKS);
const NODE: OFlags = OFlags::PATH.union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);

pub(super) struct Bucket {
    catalog: OwnedFd,
    name: OsString,
    pub(super) dir: OwnedFd,
}

impl Bucket {
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        let (catalog, name) = split(path)?;
        let catalog = catalog_dir(catalog)?;
        let dir = open_at(&catalog, Path::new(name), DIRECTORY)?;
        private(&dir)?;
        Ok(Self {
            catalog,
            name: name.to_owned(),
            dir,
        })
    }

    pub(super) fn allocated(&self) -> io::Result<u64> {
        allocated(&self.dir, &mut BTreeSet::new())
    }

    pub(super) fn rename(&mut self, name: &OsStr) -> io::Result<()> {
        let current = node_stat(&self.catalog, &self.name)?;
        if identity(&current) != identity(&fs::fstat(&self.dir)?) {
            return Err(Errno::STALE.into());
        }
        super::check_deadline()?;
        fs::renameat_with(
            &self.catalog,
            self.name.as_os_str(),
            &self.catalog,
            name,
            fs::RenameFlags::NOREPLACE,
        )?;
        self.name = name.to_owned();
        Ok(())
    }

    pub(super) fn remove(self) -> io::Result<()> {
        let expected = identity(&fs::fstat(&self.dir)?);
        unlink(&self.catalog, &self.name, expected, AtFlags::REMOVEDIR)
    }
}

pub(super) fn catalog_dir(path: &Path) -> io::Result<OwnedFd> {
    let (upper, name) = split(path)?;
    let upper = fs::open(upper, DIRECTORY, Mode::empty())?;
    let dir = open_at(&upper, Path::new(name), DIRECTORY)?;
    private(&dir)?;
    Ok(dir)
}

pub(super) struct Target {
    pub(super) dir: OwnedFd,
    expected: Identity,
}

impl Target {
    pub(super) fn open(bucket: &Bucket, expected: Identity) -> io::Result<Self> {
        let dir = open_at(&bucket.dir, Path::new(super::disk::PAYLOAD), DIRECTORY)?;
        if identity(&private(&dir)?) != expected {
            return Err(Errno::STALE.into());
        }
        Ok(Self { dir, expected })
    }

    pub(super) fn allocated(&self) -> io::Result<u64> {
        allocated(&self.dir, &mut BTreeSet::new())
    }

    pub(super) fn lock_cargo(&self) -> io::Result<CargoLocks> {
        let mut locks = CargoLocks(Vec::new());
        self.refresh_cargo_locks(&mut locks)?;
        Ok(locks)
    }

    pub(super) fn refresh_cargo_locks(&self, locks: &mut CargoLocks) -> io::Result<()> {
        lock_profiles(&self.dir, locks)
    }

    pub(super) fn remove(self, bucket: &Bucket) -> io::Result<()> {
        clear_with(&self.dir, super::check_deadline)?;
        unlink(
            &bucket.dir,
            OsStr::new(super::disk::PAYLOAD),
            self.expected,
            AtFlags::REMOVEDIR,
        )
    }

    pub(super) fn remove_dir(&self, path: &Path, expected: Identity) -> io::Result<()> {
        let (parent, name) = self.parent(path)?;
        let dir = open_at(&parent, Path::new(name), DIRECTORY)?;
        if identity(&fs::fstat(&dir)?) != expected {
            return Err(Errno::STALE.into());
        }
        clear(&dir)?;
        unlink(&parent, name, expected, AtFlags::REMOVEDIR)
    }

    pub(super) fn remove_unlinked_file(&self, path: &Path, expected: Identity) -> io::Result<bool> {
        let (parent, name) = self.parent(path)?;
        match node_stat(&parent, name) {
            Ok(stat)
                if kind(&stat) == FileType::RegularFile
                    && stat.st_nlink == 1
                    && identity(&stat) == expected =>
            {
                unlink(&parent, name, expected, AtFlags::empty())?;
                Ok(true)
            }
            Ok(_) | Err(Errno::NOENT) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    pub(super) fn has_entries(&self, path: &Path) -> io::Result<bool> {
        let dir = match open_at(&self.dir, path, DIRECTORY) {
            Ok(dir) => dir,
            Err(Errno::NOENT) => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        let mut entries = Dir::read_from(&dir)?;
        entries.try_fold(false, |seen, entry| Ok(seen || !dot(entry?.file_name())))
    }

    fn parent<'a>(&self, path: &'a Path) -> io::Result<(OwnedFd, &'a OsStr)> {
        let (parent, name) = split(path)?;
        let parent = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        Ok((open_at(&self.dir, parent, DIRECTORY)?, name))
    }
}

pub(super) const CARGO_LOCKS: [&str; 3] =
    [".cargo-lock", ".cargo-artifact-lock", ".cargo-build-lock"];

pub(super) struct CargoLocks(Vec<(Identity, fast_gate_home::flock::FileLock)>);

fn lock_profiles(dir: &OwnedFd, locks: &mut CargoLocks) -> io::Result<()> {
    let mut locked = false;
    for entry in Dir::read_from(dir)? {
        super::check_deadline()?;
        let entry = entry?;
        if dot(entry.file_name()) {
            continue;
        }
        let name = OsStr::from_bytes(entry.file_name().to_bytes());
        if CARGO_LOCKS.iter().any(|lock| name == OsStr::new(lock)) {
            if !locked {
                for name in CARGO_LOCKS {
                    lock_cargo_file(dir, name, locks, true)?;
                }
                locked = true;
            }
        } else if kind(&node_stat(dir, name)?) == FileType::Directory {
            lock_profiles(&open_at(dir, Path::new(name), DIRECTORY)?, locks)?;
        }
    }
    Ok(())
}

impl CargoLocks {
    pub(super) fn profile(dir: &OwnedFd, create: bool) -> io::Result<Self> {
        let mut locks = Self(Vec::new());
        for name in CARGO_LOCKS {
            lock_cargo_file(dir, name, &mut locks, create)?;
        }
        Ok(locks)
    }
}

fn lock_cargo_file(
    dir: &OwnedFd,
    name: &str,
    locks: &mut CargoLocks,
    create: bool,
) -> io::Result<()> {
    super::check_deadline()?;
    let (access, mode) = if create {
        (OFlags::RDWR | OFlags::CREATE, Mode::RUSR | Mode::WUSR)
    } else {
        (OFlags::RDONLY, Mode::empty())
    };
    let flags = access | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOFOLLOW;
    let file = fs::openat2(dir, name, flags, mode, WITHIN)?;
    let stat = fs::fstat(&file)?;
    if kind(&stat) != FileType::RegularFile {
        return Err(Errno::INVAL.into());
    }
    let id = identity(&stat);
    if identity(&node_stat(dir, OsStr::new(name))?) != id {
        return Err(Errno::STALE.into());
    }
    if !locks.0.iter().any(|(held, _)| *held == id) {
        fs::flock(&file, FlockOperation::NonBlockingLockExclusive)?;
        let file = fast_gate_home::flock::FileLock::from_locked(file.into());
        if identity(&node_stat(dir, OsStr::new(name))?) != id {
            return Err(Errno::STALE.into());
        }
        locks.0.push((id, file));
    }
    Ok(())
}

fn split(path: &Path) -> io::Result<(&Path, &OsStr)> {
    path.parent()
        .zip(path.file_name())
        .ok_or_else(|| io::Error::other("a cache path has no parent or name"))
}

pub(super) fn open_at(parent: &OwnedFd, path: &Path, flags: OFlags) -> rustix::io::Result<OwnedFd> {
    #[cfg(test)]
    if TEST_MOUNT.with(|mount| {
        mount
            .borrow()
            .as_ref()
            .is_some_and(|name| path.ends_with(name))
    }) {
        return Err(Errno::XDEV);
    }
    fs::openat2(parent, path, flags, Mode::empty(), WITHIN)
}

fn private(dir: &OwnedFd) -> io::Result<Stat> {
    let stat = fs::fstat(dir)?;
    if kind(&stat) != FileType::Directory
        || stat.st_uid != rustix::process::geteuid().as_raw()
        || stat.st_mode & 0o777 != 0o700
    {
        return Err(io::Error::other("the cache directory is not private"));
    }
    Ok(stat)
}

pub(super) fn identity(stat: &Stat) -> Identity {
    Identity {
        dev: stat.st_dev,
        ino: stat.st_ino,
    }
}

pub(super) fn kind(stat: &Stat) -> FileType {
    FileType::from_raw_mode(stat.st_mode)
}

pub(super) fn dot(name: &std::ffi::CStr) -> bool {
    matches!(name.to_bytes(), b"." | b"..")
}

pub(super) fn node_stat(parent: &OwnedFd, name: &OsStr) -> rustix::io::Result<Stat> {
    let node = open_at(parent, Path::new(name), NODE)?;
    fs::fstat(&node)
}

fn allocated(directory: &OwnedFd, seen: &mut BTreeSet<u64>) -> io::Result<u64> {
    let mut bytes = blocks(&fs::fstat(directory)?, seen);
    for entry in Dir::read_from(directory)? {
        super::check_deadline()?;
        let entry = entry?;
        if dot(entry.file_name()) {
            continue;
        }
        let name = OsStr::from_bytes(entry.file_name().to_bytes());
        let stat = node_stat(directory, name)?;
        let amount = if kind(&stat) == FileType::Directory {
            let subdir = open_at(directory, Path::new(name), DIRECTORY)?;
            if identity(&fs::fstat(&subdir)?) != identity(&stat) {
                return Err(Errno::STALE.into());
            }
            allocated(&subdir, seen)?
        } else {
            blocks(&stat, seen)
        };
        bytes = super::sum(bytes, amount)?;
    }
    Ok(bytes)
}

fn blocks(stat: &Stat, seen: &mut BTreeSet<u64>) -> u64 {
    if seen.insert(stat.st_ino) {
        u64::try_from(stat.st_blocks)
            .unwrap_or(0)
            .saturating_mul(512)
    } else {
        0
    }
}

pub(crate) fn clear(directory: &OwnedFd) -> io::Result<()> {
    clear_with(directory, || Ok(()))
}

pub(super) fn clear_deadlined(directory: &OwnedFd) -> io::Result<()> {
    clear_with(directory, super::check_deadline)
}

fn clear_with(directory: &OwnedFd, check: fn() -> io::Result<()>) -> io::Result<()> {
    for entry in Dir::read_from(directory)? {
        check()?;
        let entry = entry?;
        if dot(entry.file_name()) {
            continue;
        }
        let name = OsStr::from_bytes(entry.file_name().to_bytes());
        let stat = node_stat(directory, name)?;
        let expected = identity(&stat);
        let flags = if kind(&stat) == FileType::Directory {
            let subdir = open_at(directory, Path::new(name), DIRECTORY)?;
            if identity(&fs::fstat(&subdir)?) != expected {
                return Err(Errno::STALE.into());
            }
            clear_with(&subdir, check)?;
            AtFlags::REMOVEDIR
        } else {
            AtFlags::empty()
        };
        unlink_with(directory, name, expected, flags, check)?;
    }
    Ok(())
}

pub(super) fn unlink(
    parent: &OwnedFd,
    name: &OsStr,
    expected: Identity,
    flags: AtFlags,
) -> io::Result<()> {
    unlink_with(parent, name, expected, flags, super::check_deadline)
}

fn unlink_with(
    parent: &OwnedFd,
    name: &OsStr,
    expected: Identity,
    flags: AtFlags,
    check: fn() -> io::Result<()>,
) -> io::Result<()> {
    let named = node_stat(parent, name)?;
    if identity(&named) != expected {
        return Err(Errno::STALE.into());
    }
    check()?;
    fs::unlinkat(parent, name, flags)?;
    Ok(())
}

#[cfg(test)]
thread_local! {
    static TEST_MOUNT: std::cell::RefCell<Option<std::path::PathBuf>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(super) fn with_mount_boundary(name: &Path, test: impl FnOnce()) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_MOUNT.with(|mount| mount.replace(None));
        }
    }
    TEST_MOUNT.with(|mount| mount.replace(Some(name.to_path_buf())));
    let _reset = Reset;
    test();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_existing_kernel_mount_boundary_is_refused() {
        let root = fs::open(Path::new("/"), DIRECTORY, Mode::empty()).expect("root");
        assert_eq!(
            open_at(&root, Path::new("proc"), NODE).expect_err("proc is mounted"),
            Errno::XDEV
        );
    }
}
