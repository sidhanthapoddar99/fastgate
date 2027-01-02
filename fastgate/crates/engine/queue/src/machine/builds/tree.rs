//! An owned cache is one mount. Resolve every relative name from a pinned directory before
//! counting it or removing it. A bind mount may have the same device and inode as its backing tree.

mod locks;

use super::Identity;
pub(super) use fastgate_base::fs::tree::DIRECTORY;
use fastgate_base::fs::tree::WITHIN;
pub(super) use locks::CargoLocks;
use locks::lock_profiles;
use rustix::fd::OwnedFd;
use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags, Stat};
use rustix::io::Errno;
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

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
        private(&dir, path)?;
        Ok(Self {
            catalog,
            name: name.to_owned(),
            dir,
        })
    }

    pub(super) fn allocated(&self) -> io::Result<u64> {
        allocated(&self.dir, &mut Walked::default())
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
    private(&dir, path)?;
    Ok(dir)
}

pub(super) struct Target {
    pub(super) dir: OwnedFd,
    expected: Identity,
}

impl Target {
    pub(super) fn open(bucket: &Bucket, expected: Identity) -> io::Result<Self> {
        let dir = open_at(&bucket.dir, Path::new(super::disk::PAYLOAD), DIRECTORY)?;
        if identity(&private(&dir, Path::new(super::disk::PAYLOAD))?) != expected {
            return Err(Errno::STALE.into());
        }
        Ok(Self { dir, expected })
    }

    pub(super) fn allocated(&self) -> io::Result<u64> {
        allocated(&self.dir, &mut Walked::default())
    }

    /// Only native build trees can have a second writer outside the lease, such as plain Cargo.
    pub(super) fn lock_cargo(&self, native: bool) -> io::Result<Option<CargoLocks>> {
        if !native {
            return Ok(None);
        }
        let mut locks = CargoLocks::default();
        self.refresh_cargo_locks(&mut locks)?;
        Ok(Some(locks))
    }

    pub(super) fn refresh_cargo_locks(&self, locks: &mut CargoLocks) -> io::Result<()> {
        lock_profiles(&self.dir, locks)
    }

    pub(super) fn empty(&self) -> io::Result<()> {
        clear(&self.dir)
    }

    pub(super) fn remove(self, bucket: &Bucket) -> io::Result<()> {
        self.empty()?;
        unlink(
            &bucket.dir,
            OsStr::new(super::disk::PAYLOAD),
            self.expected,
            AtFlags::REMOVEDIR,
        )
    }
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

fn private(dir: &OwnedFd, path: &Path) -> io::Result<Stat> {
    let stat = fs::fstat(dir)?;
    ensure_owner(&stat, path)?;
    if kind(&stat) != FileType::Directory || stat.st_mode & 0o777 != 0o700 {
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

pub(super) fn ensure_owner(stat: &Stat, path: &Path) -> io::Result<()> {
    let uid = rustix::process::geteuid().as_raw();
    let owner = stat.st_uid;
    if owner != uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} is owned by UID {owner}, expected UID {uid}",
                path.display()
            ),
        ));
    }
    Ok(())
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

/// What one walk has counted so far.
#[derive(Default)]
pub(super) struct Walked {
    /// A file with two names counts once.
    seen: BTreeSet<u64>,
    /// Files changed before this time, in milliseconds since 1970, are not in `fresh`.
    since_ms: u64,
    /// The bytes of the files that were written since then.
    pub(super) fresh: u64,
}

impl Walked {
    pub(super) fn since(since_ms: u64) -> Self {
        Self {
            since_ms,
            ..Self::default()
        }
    }

    fn blocks(&mut self, stat: &Stat) -> u64 {
        if !self.seen.insert(stat.st_ino) {
            return 0;
        }
        let bytes = u64::try_from(stat.st_blocks)
            .unwrap_or(0)
            .saturating_mul(512);
        let changed = i128::from(stat.st_mtime) * 1000 + i128::from(stat.st_mtime_nsec) / 1_000_000;
        if changed >= i128::from(self.since_ms) {
            self.fresh = self.fresh.saturating_add(bytes);
        }
        bytes
    }
}

pub(super) fn allocated(directory: &OwnedFd, walked: &mut Walked) -> io::Result<u64> {
    let mut bytes = walked.blocks(&fs::fstat(directory)?);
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
            allocated(&subdir, walked)?
        } else {
            walked.blocks(&stat)
        };
        bytes = super::sum(bytes, amount)?;
    }
    Ok(bytes)
}

fn clear(directory: &OwnedFd) -> io::Result<()> {
    for entry in Dir::read_from(directory)? {
        super::check_deadline()?;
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
            clear(&subdir)?;
            AtFlags::REMOVEDIR
        } else {
            AtFlags::empty()
        };
        unlink(directory, name, expected, flags)?;
    }
    Ok(())
}

pub(super) fn unlink(
    parent: &OwnedFd,
    name: &OsStr,
    expected: Identity,
    flags: AtFlags,
) -> io::Result<()> {
    let named = node_stat(parent, name)?;
    if identity(&named) != expected {
        return Err(Errno::STALE.into());
    }
    super::check_deadline()?;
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
