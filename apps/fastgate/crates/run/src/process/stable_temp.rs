//! A repeatable private temporary directory for one recorded checkout and target.

mod cleanup;
pub use cleanup::{Output, OutputKind};

use rustix::fd::OwnedFd;
use rustix::fs::{self, CWD, Dir, FlockOperation, Mode, OFlags, ResolveFlags};
use rustix::io::Errno;
use sha2::{Digest, Sha256};
use std::{
    fmt::Write as _,
    io,
    path::{Component, Path, PathBuf},
};

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const SUBDIR: ResolveFlags = ResolveFlags::NO_SYMLINKS.union(ResolveFlags::NO_XDEV);

type Identity = (u64, u64);

/// Holds an exclusive claim on a verified empty directory while the recorder uses it.
#[derive(Debug)]
pub struct StableTemp {
    home: PathBuf,
    path: PathBuf,
    named: [Identity; 4],
    lock: OwnedFd,
}

impl StableTemp {
    /// Creates the private path if needed. An occupied or inaccessible path is left alone.
    pub fn claim(home: &Path, checkout: &Path, target: &str) -> io::Result<Self> {
        let claim = Self::open(home, checkout, target, true)?;
        claim.check_empty()?;
        Ok(claim)
    }

    /// Validates an existing private path without creating anything.
    pub fn existing(home: &Path, checkout: &Path, target: &str) -> io::Result<Self> {
        Self::lookup(home, checkout, target)?.ok_or_else(|| Errno::NOENT.into())
    }

    /// Checks an empty directory under a claim, or proves the private path has not been made.
    /// A portable pass may treat the latter as the empty scratch that a fresh launch would get.
    pub fn lookup(home: &Path, checkout: &Path, target: &str) -> io::Result<Option<Self>> {
        let Some(claim) = Self::open_if_present(home, checkout, target, false)? else {
            return Ok(None);
        };
        claim.check_empty()?;
        Ok(Some(claim))
    }

    /// The stable path bound into the recipe and used by the recorded child.
    pub fn path_for(home: &Path, checkout: &Path, target: &str) -> io::Result<PathBuf> {
        if !home.is_absolute() || home.components().any(|part| part == Component::ParentDir) {
            return Err(Errno::INVAL.into());
        }
        let checkout = checkout.canonicalize()?;
        if !checkout.is_dir() {
            return Err(Errno::NOTDIR.into());
        }
        let checkout = hash_name(
            b"fastgate scratch checkout v1",
            checkout.as_os_str().as_encoded_bytes(),
        );
        let target = hash_name(b"fastgate scratch target v1", target.as_bytes());
        Ok(home.join("tmp").join(checkout).join(target))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The name must still locate this exact directory when the producer has retired.
    pub fn root_identity(&self) -> (u64, u64) {
        self.named[3]
    }

    pub fn check_identity(&self) -> io::Result<()> {
        self.checked_directory().map(drop)
    }

    /// Reopens the whole path and checks that the directory is still ours and still empty.
    pub fn check_empty(&self) -> io::Result<()> {
        require_empty(&self.checked_directory()?)
    }

    /// Removes only the complete set of outputs proven by the matching retired recording.
    /// The caller holds the checkout lock from that recording through this cleanup.
    pub fn clean_owned(
        home: &Path,
        checkout: &Path,
        target: &str,
        identity: (u64, u64),
        outputs: &[Output<'_>],
    ) -> io::Result<()> {
        let claim = Self::open(home, checkout, target, false)?;
        if claim.root_identity() != identity {
            return Err(Errno::STALE.into());
        }
        cleanup::clear(&claim, outputs)
    }

    fn checked_directory(&self) -> io::Result<OwnedFd> {
        let (directory, identities) =
            open_path(&self.home, &self.path, false)?.ok_or(Errno::NOENT)?;
        if identities != self.named {
            return Err(Errno::STALE.into());
        }
        Ok(directory)
    }

    fn open(home: &Path, checkout: &Path, target: &str, create: bool) -> io::Result<Self> {
        Self::open_if_present(home, checkout, target, create)?.ok_or_else(|| Errno::NOENT.into())
    }

    fn open_if_present(
        home: &Path,
        checkout: &Path,
        target: &str,
        create: bool,
    ) -> io::Result<Option<Self>> {
        let path = Self::path_for(home, checkout, target)?;
        let Some((directory, named)) = open_path(home, &path, create)? else {
            return Ok(None);
        };
        // The lock lives on the directory itself and needs no extra name in the scratch tree.
        fs::flock(&directory, FlockOperation::NonBlockingLockExclusive)?;
        Ok(Some(Self {
            home: home.to_owned(),
            path,
            named,
            lock: directory,
        }))
    }
}

fn hash_name(domain: &[u8], value: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(domain);
    hash.update([0]);
    hash.update(value);
    let mut name = String::with_capacity(64);
    for byte in hash.finalize() {
        write!(&mut name, "{byte:02x}").expect("write to String");
    }
    name
}

fn open_path(
    home: &Path,
    path: &Path,
    create: bool,
) -> io::Result<Option<(OwnedFd, [Identity; 4])>> {
    let mut directory = open_home(home)?;
    let mut identities = [(0, 0); 4];
    identities[0] = private_identity(&directory)?;
    let parts = path.strip_prefix(home).map_err(|_| Errno::INVAL)?;
    for (name, identity) in parts.iter().zip(&mut identities[1..]) {
        if create {
            match fs::mkdirat(&directory, name, Mode::RWXU) {
                Ok(()) | Err(Errno::EXIST) => {}
                Err(error) => return Err(error.into()),
            }
        }
        directory = match fs::openat2(&directory, name, DIRECTORY, Mode::empty(), SUBDIR) {
            Ok(child) => child,
            Err(Errno::NOENT) if !create => {
                fs::accessat(
                    &directory,
                    ".",
                    fs::Access::WRITE_OK | fs::Access::EXEC_OK,
                    fs::AtFlags::EACCESS,
                )?;
                return Ok(None);
            }
            Err(why) => return Err(why.into()),
        };
        *identity = private_identity(&directory)?;
    }
    Ok(Some((directory, identities)))
}

fn open_home(home: &Path) -> io::Result<OwnedFd> {
    // Mounts above the home are normal, for example in /dev/shm or on a separate home volume.
    let mut directory = fs::openat2(
        CWD,
        "/",
        DIRECTORY,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?;
    let owner = rustix::process::geteuid().as_raw();
    protected_ancestor(&directory, owner)?;
    for part in home.components() {
        if let Component::Normal(name) = part {
            directory = fs::openat2(
                &directory,
                name,
                DIRECTORY,
                Mode::empty(),
                ResolveFlags::NO_SYMLINKS,
            )?;
            // This also validates the pinned successor of a group- or world-writable sticky parent.
            protected_ancestor(&directory, owner)?;
        }
    }
    Ok(directory)
}

fn protected_ancestor(directory: &OwnedFd, owner: u32) -> io::Result<()> {
    let stat = fs::fstat(directory)?;
    let writable = stat.st_mode & (libc::S_IWGRP | libc::S_IWOTH) != 0;
    let sticky = stat.st_mode & libc::S_ISVTX != 0;
    if stat.st_uid != 0 && stat.st_uid != owner || writable && !sticky {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "an ancestor of the scratch path cannot be trusted",
        ));
    }
    Ok(())
}

fn private_identity(directory: &OwnedFd) -> io::Result<Identity> {
    let stat = fs::fstat(directory)?;
    if stat.st_uid != rustix::process::geteuid().as_raw() || stat.st_mode & 0o7777 != 0o700 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the scratch path is not owned by this user with mode 0700",
        ));
    }
    Ok((stat.st_dev, stat.st_ino))
}

fn require_empty(directory: &OwnedFd) -> io::Result<()> {
    for entry in Dir::read_from(directory)? {
        if !matches!(entry?.file_name().to_bytes(), b"." | b"..") {
            return Err(Errno::NOTEMPTY.into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    pub(super) fn fixture() -> tempfile::TempDir {
        tempfile::tempdir_in("/dev/shm").unwrap()
    }

    #[test]
    fn the_same_target_reuses_its_empty_directory() {
        let home = fixture();
        let checkout = fixture();
        let first = StableTemp::claim(home.path(), checkout.path(), "tests").unwrap();
        first.check_empty().unwrap();
        assert_eq!(
            fs::metadata(first.path()).unwrap().permissions().mode() & 0o7777,
            0o700
        );
        let ret = first.path().to_owned();
        drop(first);
        let second = StableTemp::existing(home.path(), checkout.path(), "tests").unwrap();
        assert_eq!(second.path(), ret);
        assert_eq!(
            second.path(),
            StableTemp::path_for(home.path(), checkout.path(), "tests").unwrap()
        );
    }

    #[test]
    fn different_checkouts_and_targets_get_different_directories() {
        let home = fixture();
        let checkout = fixture();
        let other = fixture();
        let one = StableTemp::claim(home.path(), checkout.path(), "tests").unwrap();
        let two = StableTemp::claim(home.path(), other.path(), "tests").unwrap();
        let three = StableTemp::claim(home.path(), checkout.path(), "../other").unwrap();
        assert_ne!(one.path(), two.path());
        assert_ne!(one.path(), three.path());
        assert!(three.path().starts_with(home.path().join("tmp")));
        assert!(!three.path().ends_with("other"));
    }

    #[test]
    fn a_foreign_entry_is_never_removed() {
        let home = fixture();
        let checkout = fixture();
        let claim = StableTemp::claim(home.path(), checkout.path(), "tests").unwrap();
        let foreign = claim.path().join("foreign");
        fs::write(&foreign, b"leave me").unwrap();
        assert_eq!(
            claim.check_empty().unwrap_err().raw_os_error(),
            Some(libc::ENOTEMPTY)
        );
        drop(claim);
        assert!(StableTemp::claim(home.path(), checkout.path(), "tests").is_err());
        assert!(StableTemp::existing(home.path(), checkout.path(), "tests").is_err());
        assert_eq!(fs::read(foreign).unwrap(), b"leave me");
    }

    #[test]
    fn a_symlinked_scratch_root_is_refused() {
        let home = fixture();
        let checkout = fixture();
        let elsewhere = fixture();
        symlink(elsewhere.path(), home.path().join("tmp")).unwrap();
        let why = StableTemp::claim(home.path(), checkout.path(), "tests").unwrap_err();
        assert!(matches!(
            why.raw_os_error(),
            Some(libc::ELOOP | libc::ENOTDIR)
        ));
        assert!(fs::read_dir(elsewhere.path()).unwrap().next().is_none());
    }

    #[test]
    fn a_directory_with_the_wrong_mode_is_not_repaired() {
        let home = fixture();
        let checkout = fixture();
        let claim = StableTemp::claim(home.path(), checkout.path(), "tests").unwrap();
        let path = claim.path().to_owned();
        drop(claim);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o750)).unwrap();
        let why = StableTemp::claim(home.path(), checkout.path(), "tests").unwrap_err();
        assert_eq!(why.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o7777,
            0o750
        );
    }

    #[test]
    fn a_replaced_directory_is_detected_at_launch() {
        let home = fixture();
        let checkout = fixture();
        let claim = StableTemp::claim(home.path(), checkout.path(), "tests").unwrap();
        fs::rename(claim.path(), claim.path().with_extension("old")).unwrap();
        let mut replacement = fs::DirBuilder::new();
        use std::os::unix::fs::DirBuilderExt;
        replacement.mode(0o700).create(claim.path()).unwrap();
        assert_eq!(
            claim.check_empty().unwrap_err().raw_os_error(),
            Some(libc::ESTALE)
        );
    }

    #[test]
    fn read_only_validation_creates_no_missing_directories() {
        let home = fixture();
        let checkout = fixture();
        let why = StableTemp::existing(home.path(), checkout.path(), "tests").unwrap_err();
        assert_eq!(why.kind(), io::ErrorKind::NotFound);
        assert!(!home.path().join("tmp").exists());
    }

    #[test]
    fn another_run_cannot_claim_a_held_directory() {
        let home = fixture();
        let checkout = fixture();
        let claim = StableTemp::claim(home.path(), checkout.path(), "tests").unwrap();
        let busy = StableTemp::claim(home.path(), checkout.path(), "tests").unwrap_err();
        assert_eq!(busy.kind(), io::ErrorKind::WouldBlock);
        drop(claim);
        StableTemp::claim(home.path(), checkout.path(), "tests").unwrap();
    }

    #[test]
    fn a_writable_ancestor_requires_sticky_protection() {
        let parent = fixture();
        let checkout = fixture();
        let home = fixture();
        let protected = parent.path().join("private");
        fs::rename(home.keep(), &protected).unwrap();
        fs::set_permissions(parent.path(), fs::Permissions::from_mode(0o775)).unwrap();
        let why = StableTemp::claim(&protected, checkout.path(), "tests").unwrap_err();
        assert_eq!(why.kind(), io::ErrorKind::PermissionDenied);
        assert!(!protected.join("tmp").exists());

        fs::set_permissions(parent.path(), fs::Permissions::from_mode(0o1777)).unwrap();
        StableTemp::claim(&protected, checkout.path(), "tests").unwrap();
    }
}
