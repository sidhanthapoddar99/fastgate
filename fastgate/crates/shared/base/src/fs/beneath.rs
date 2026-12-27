//! A folder pinned once, whose entries are looked at only beneath it and never through a link.
//!
//! Linux resolves each name with `openat2` held beneath the pinned folder with no link allowed on
//! the way. macOS walks the names one at a time from the pinned folder, refusing a link at every
//! folder and looking at the last name itself. Windows checks that the folder is still the one
//! pinned before and after it looks, and refuses a redirect at the name.

#[cfg(unix)]
use rustix::fs::{self, FileType, Mode, OFlags};
#[cfg(unix)]
use rustix::io::Errno;
use std::fs::File;
use std::io;
use std::path::Path;
#[cfg(not(target_os = "linux"))]
use std::path::PathBuf;

/// A read-access probe inside a checkout. A link, a special file or an unexpected
/// error cannot vouch for a result in a different checkout.
pub fn readable(root: &Path, path: &Path) -> io::Result<bool> {
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{Access, access};
        let name = path.strip_prefix(root).map_err(io::Error::other)?;
        let file = match resolve(&Beneath::open(root)?, name, OFlags::PATH) {
            Ok(file) => file,
            Err(Errno::NOENT) => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        let meta = file.metadata()?;
        if !meta.is_file() && !meta.is_dir() {
            return Err(io::Error::other("expected a regular file or directory"));
        }
        access(path, Access::READ_OK)?;
        Ok(true)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (root, path);
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// A folder held open, so a name inside it is resolved from the folder that was opened.
#[derive(Debug)]
pub struct Beneath {
    folder: File,
    #[cfg(not(target_os = "linux"))]
    root: PathBuf,
}

impl Beneath {
    /// Pins the folder at `root`.
    pub fn open(root: &Path) -> io::Result<Self> {
        open(root)
    }

    /// Whether `path`, relative to the pinned folder, names a regular file: `None` when nothing
    /// is there, `Some(false)` for any other entry. A link is never followed to say yes, and a
    /// path that would leave the folder is never resolved.
    pub fn regular(&self, path: &Path) -> io::Result<Option<bool>> {
        regular(self, path)
    }

    /// Opens the regular file at `path`, relative to the pinned folder, for reading. A link on the
    /// way or at the last name is refused, and a pipe is refused without waiting for its writer.
    pub fn open_regular(&self, path: &Path) -> io::Result<File> {
        open_regular(self, path)
    }

    /// The pinned folder itself.
    pub fn folder(&self) -> &File {
        &self.folder
    }
}

#[cfg(target_os = "linux")]
fn open(root: &Path) -> io::Result<Beneath> {
    let folder = fs::openat(
        fs::CWD,
        root,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    Ok(Beneath {
        folder: File::from(folder),
    })
}

#[cfg(not(target_os = "linux"))]
fn open(root: &Path) -> io::Result<Beneath> {
    let folder = super::regular::open_input_dir(root)?;
    Ok(Beneath {
        folder,
        root: root.to_owned(),
    })
}

#[cfg(target_os = "linux")]
fn resolve(beneath: &Beneath, path: &Path, flags: OFlags) -> rustix::io::Result<File> {
    use rustix::fs::ResolveFlags;
    let resolve = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS;
    let flags = flags | OFlags::CLOEXEC;
    fs::openat2(&beneath.folder, path, flags, Mode::empty(), resolve).map(File::from)
}

#[cfg(target_os = "linux")]
fn open_regular(beneath: &Beneath, path: &Path) -> io::Result<File> {
    let file = resolve(beneath, path, OFlags::RDONLY | OFlags::NONBLOCK)?;
    if file.metadata()?.is_file() {
        Ok(file)
    } else {
        Err(io::Error::other("not a regular file"))
    }
}

#[cfg(not(target_os = "linux"))]
fn open_regular(beneath: &Beneath, path: &Path) -> io::Result<File> {
    use super::{file, inspect};

    let root = &beneath.root;
    let full = root.join(path);
    if inspect::regular(root, path)?
        && let Ok(Some(opened)) = super::regular::open(&full)
        && file::id_at(root)? == file::id_from_file(&beneath.folder)?
        && file::id_at(&full)? == file::id_from_file(&opened)?
        && inspect::regular(root, path)?
    {
        Ok(opened)
    } else {
        Err(io::Error::other("not a regular file"))
    }
}

#[cfg(target_os = "linux")]
fn regular(beneath: &Beneath, path: &Path) -> io::Result<Option<bool>> {
    match resolve(beneath, path, OFlags::PATH) {
        Ok(fd) => {
            Ok(Some(fs::fstat(&fd).is_ok_and(|stat| {
                FileType::from_raw_mode(stat.st_mode).is_file()
            })))
        }
        Err(Errno::NOENT) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn regular(beneath: &Beneath, path: &Path) -> io::Result<Option<bool>> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut directory = beneath.folder.try_clone()?;
    let mut names = path.iter().peekable();
    while let Some(name) = names.next() {
        if names.peek().is_none() {
            return match fs::statat(&directory, name, fs::AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => Ok(Some(FileType::from_raw_mode(stat.st_mode).is_file())),
                Err(Errno::NOENT) => Ok(None),
                Err(error) => Err(error.into()),
            };
        }
        directory = match fs::openat(&directory, name, flags, Mode::empty()) {
            Ok(dir) => File::from(dir),
            Err(Errno::NOENT) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
    }
    Err(io::ErrorKind::InvalidInput.into())
}

#[cfg(windows)]
fn regular(beneath: &Beneath, path: &Path) -> io::Result<Option<bool>> {
    use super::{file, inspect};

    let root = &beneath.root;
    let expected = file::id_from_file(&beneath.folder)?;
    let check = || {
        if file::id_at(root)? == expected {
            Ok(())
        } else {
            Err(io::Error::other("the checkout directory changed"))
        }
    };
    check()?;
    let Some(meta) = inspect::metadata(root, path)? else {
        check()?;
        return Ok(None);
    };
    if !meta.is_file() {
        return Ok(Some(false));
    }
    let full = root.join(path);
    let opened = file::open_windows(&full, false, false)?;
    let observed = opened.metadata()?;
    if !observed.is_file()
        || file::id_from_file(&opened)? != file::id_at(&full)?
        || !inspect::regular(root, path)?
    {
        return Err(io::Error::other(
            "the checkout file changed while it was inspected",
        ));
    }
    check()?;
    Ok(Some(true))
}

#[cfg(test)]
mod tests;
