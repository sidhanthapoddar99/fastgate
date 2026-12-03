//! A pinned folder: one open descriptor that every operation below it is relative to, so a path is
//! resolved once, and no link, mount crossing or `..` below the store's folder is ever followed.

use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::fs::{self, AtFlags, CWD, Dir, FileType, Mode, OFlags, ResolveFlags};
use rustix::io::Errno;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);
const INSIDE: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_XDEV);
/// Opens a file for reading without following a link and without blocking on a pipe.
const READ: OFlags = OFlags::RDONLY
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);
/// The most entries the store reads from one folder. A folder past it is an error, never a
/// shorter listing, because a missing refusal could credit a refused pass.
pub(crate) const MAX_ENTRIES: usize = 1 << 16;

pub(crate) struct Folder {
    fd: OwnedFd,
    path: PathBuf,
}

impl Folder {
    /// Pins the folder at `path`, refusing a link anywhere on the path.
    pub(crate) fn pin(path: &Path) -> io::Result<Folder> {
        let fd = fs::openat2(
            CWD,
            path,
            DIRECTORY,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )?;
        Ok(Folder {
            fd,
            path: path.to_path_buf(),
        })
    }

    /// Pins the folder `name` directly below this one.
    pub(crate) fn child(&self, name: &str) -> io::Result<Folder> {
        let fd = fs::openat2(&self.fd, name, DIRECTORY, Mode::empty(), INSIDE)?;
        Ok(Folder {
            fd,
            path: self.path.join(name),
        })
    }

    /// The folder `name` below this one, or none when it does not exist.
    pub(crate) fn child_if_present(&self, name: &str) -> io::Result<Option<Folder>> {
        match self.child(name) {
            Ok(folder) => Ok(Some(folder)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Makes the folder `name`, private to the owner. Returns whether this call made it.
    pub(crate) fn make(&self, name: &str) -> io::Result<bool> {
        match fs::mkdirat(&self.fd, name, Mode::RWXU) {
            Ok(()) => Ok(true),
            Err(Errno::EXIST) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// Whether an entry called `name` exists, of any kind, without following a link.
    pub(crate) fn has(&self, name: &str) -> io::Result<bool> {
        match fs::statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(_) => Ok(true),
            Err(Errno::NOENT) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// The size of the regular file `name`, or none when it is absent or not a regular file.
    pub(crate) fn file_size(&self, name: &str) -> io::Result<Option<u64>> {
        match fs::statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) if FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile => {
                Ok(Some(stat.st_size as u64))
            }
            Ok(_) | Err(Errno::NOENT) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Every entry's name that is valid UTF-8, apart from `.` and `..`, in the order the folder
    /// gives them. A name that is not UTF-8 was not written by the store.
    pub(crate) fn names(&self) -> io::Result<Vec<String>> {
        self.names_checked(|| Ok(()))
    }

    pub(crate) fn names_checked(
        &self,
        mut check: impl FnMut() -> io::Result<()>,
    ) -> io::Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in Dir::read_from(&self.fd)? {
            check()?;
            let entry = entry?;
            let Ok(name) = entry.file_name().to_str() else {
                continue;
            };
            if name == "." || name == ".." {
                continue;
            }
            if names.len() == MAX_ENTRIES {
                return Err(io::Error::other(format!(
                    "{} holds more than {MAX_ENTRIES} entries",
                    self.path.display()
                )));
            }
            names.push(name.to_owned());
        }
        Ok(names)
    }

    /// Opens the regular file `name` for reading, or none when it is absent. Another kind of entry
    /// is an error, so a pipe or a device put there can neither block nor feed the reader.
    pub(crate) fn open_file(&self, name: &str) -> io::Result<Option<File>> {
        let fd = match fs::openat2(&self.fd, name, READ, Mode::empty(), INSIDE) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let file = File::from(fd);
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} is not a regular file", self.join(name).display()),
            ));
        }
        Ok(Some(file))
    }

    /// Flushes the folder, so the entries made or renamed in it survive a power cut.
    pub(crate) fn sync(&self) -> io::Result<()> {
        fs::fsync(&self.fd).map_err(Into::into)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// The device and inode of this pinned folder.
    pub(crate) fn identity(&self) -> io::Result<(u64, u64)> {
        let stat = fs::fstat(&self.fd)?;
        Ok((stat.st_dev, stat.st_ino))
    }

    pub(crate) fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    pub(crate) fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}
