//! A dedicated, user-owned mount parent excluded from every prepare view.

use rustix::{
    fd::{AsFd, BorrowedFd, OwnedFd},
    fs::{self, Mode, OFlags, ResolveFlags},
    io::Errno,
};
use std::{
    io,
    path::{Path, PathBuf},
};

pub struct ViewRoot {
    path: PathBuf,
    fd: OwnedFd,
}

impl ViewRoot {
    /// Only a dedicated tmpfs directory may receive fast-gate source mounts.
    pub fn claim() -> io::Result<Self> {
        Self::claim_in(&runtime()?)
    }

    fn claim_in(parent: &Path) -> io::Result<Self> {
        let owner = rustix::process::geteuid().as_raw();
        let name = name(owner);
        let path = parent.join(&name);
        let fd = open(parent, &name, owner).map_err(|why| {
            io::Error::other(format!(
                "the fast-gate view root `{}`: {why}",
                path.display()
            ))
        })?;
        Ok(Self { path, fd })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Recheck the dedicated parent of a published mount. Older journaled
    /// parents retain their own identity checks and remain recoverable.
    pub fn verify_parent(parent: &Path) -> io::Result<()> {
        let owner = rustix::process::geteuid().as_raw();
        let name = name(owner);
        if parent.file_name() != Some(name.as_ref()) {
            return Ok(());
        }
        let checked = || {
            if !cfg!(feature = "test-scratch") && parent != runtime()?.join(&name) {
                return Err(io::Error::other(
                    "the view parent is outside the user runtime",
                ));
            }
            let dir = fs::openat2(fs::CWD, parent, DIR, Mode::empty(), NO_LINKS)?;
            verify(&dir, owner)
        };
        checked().map_err(|why| {
            io::Error::other(format!(
                "the fast-gate view root `{}`: {why}",
                parent.display()
            ))
        })
    }
}

fn name(owner: u32) -> String {
    format!("fast-gate-views-{owner}")
}

impl AsFd for ViewRoot {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

fn runtime() -> io::Result<PathBuf> {
    if cfg!(feature = "test-scratch") {
        let fixture = std::env::var_os("FG_TEST_VIEW_RUNTIME")
            .or_else(|| std::env::var_os("FG_TEST_RUNTIME"))
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or_else(|| io::Error::other("a fixture view runtime is required"))?;
        return Ok(fixture);
    }
    Ok(Path::new("/run/user").join(rustix::process::geteuid().as_raw().to_string()))
}

const DIR: OFlags = OFlags::PATH
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const NO_LINKS: ResolveFlags = ResolveFlags::NO_SYMLINKS.union(ResolveFlags::NO_MAGICLINKS);

fn open(parent: &Path, name: &str, owner: u32) -> io::Result<OwnedFd> {
    let root = fs::openat2(fs::CWD, parent, DIR, Mode::empty(), NO_LINKS)?;
    check_tmpfs(&root)?;
    match fs::mkdirat(&root, name, Mode::RWXU) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(why) => return Err(why.into()),
    }
    let dir = fs::openat2(
        &root,
        name,
        DIR,
        Mode::empty(),
        NO_LINKS | ResolveFlags::NO_XDEV | ResolveFlags::BENEATH,
    )?;
    verify(&dir, owner)?;
    Ok(dir)
}

fn verify(dir: impl AsFd, owner: u32) -> io::Result<()> {
    let stat = fs::fstat(&dir)?;
    if stat.st_uid != owner || stat.st_mode & 0o7777 != 0o700 {
        return Err(io::Error::other(
            "expected the user's own directory with mode 0700",
        ));
    }
    check_tmpfs(dir)
}

fn check_tmpfs(fd: impl AsFd) -> io::Result<()> {
    if fs::fstatfs(fd)?.f_type != nix::libc::TMPFS_MAGIC {
        return Err(io::Error::other("the view root must be on tmpfs"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn a_view_root_never_adopts_a_link_or_changes_existing_permissions() {
        let temp = tempfile::tempdir_in("/dev/shm").unwrap();
        let expected = ViewRoot::claim_in(temp.path()).unwrap().path;
        std::fs::set_permissions(&expected, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(ViewRoot::claim_in(temp.path()).is_err());
        assert_eq!(
            std::fs::metadata(&expected).unwrap().permissions().mode() & 0o777,
            0o755
        );
        std::fs::remove_dir(&expected).unwrap();
        symlink(temp.path(), &expected).unwrap();
        assert!(ViewRoot::claim_in(temp.path()).is_err());
        std::fs::remove_file(&expected).unwrap();
        assert_eq!(ViewRoot::claim_in(temp.path()).unwrap().path(), expected);
    }
}
