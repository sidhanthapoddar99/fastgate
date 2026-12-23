//! The folder of one queue under the account's RAM folder. Every queue of the account has its own,
//! because two queues number their runs separately: in one shared folder, a sweep by one could
//! remove a folder the other still uses.
//!
//! Whoever uses the folder tries to remove it at its end, and removing it fails while anything is in
//! it. A run that is about to put its first file there finds it gone and makes it again.

use super::*;

/// How often a folder that another run removes at the same moment is made again.
const TRIES: usize = 100;

pub(super) const QUEUE_PREFIX: &str = "queue-";

/// The name of a queue's folder under the account's RAM folder: the first group of its identity,
/// which is random. Tests put sockets into the folders below, and a socket's path may only have
/// about a hundred characters, so the whole identity takes too many.
pub(super) fn queue_folder(queue: &str) -> io::Result<String> {
    fastgate_base::RunId::new(queue)
        .map_err(|_| io::Error::other("the queue's identity is not a plain name"))?;
    let first = queue.split('-').next().unwrap_or(queue);
    Ok(format!("{QUEUE_PREFIX}{first}"))
}

/// The use of a queue's folder. It goes with its last user.
#[derive(Debug)]
pub(crate) struct QueueFolder(PathBuf);

impl QueueFolder {
    /// The folder of the queue whose identity is `queue`, made when missing.
    pub(crate) fn open(queue: &str) -> io::Result<Self> {
        let (base, parent) = open_root(true)?;
        let name = queue_folder(queue)?;
        queue_root(&parent, OsStr::new(&name))?;
        Ok(Self(base.join(name)))
    }

    #[cfg(test)]
    pub(super) fn at(path: PathBuf) -> Self {
        Self(path)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }

    /// Makes the folder again where another run removed it before this one put a file there.
    pub(crate) fn again(&self) -> io::Result<()> {
        queue_root_at(&self.0).map(drop)
    }
}

impl Drop for QueueFolder {
    fn drop(&mut self) {
        // Refused while a run has a file in it.
        let _ = std::fs::remove_dir(&self.0);
    }
}

/// The folder for the run folders of the queue whose identity is `queue`, to read in. Nothing is
/// made.
pub(crate) fn existing_root(queue: &str) -> io::Result<PathBuf> {
    let (base, parent) = open_root(false)?;
    let name = queue_folder(queue)?;
    check_private(&tree::subdir(&parent, OsStr::new(&name))?)?;
    Ok(base.join(name))
}

/// The queue's folder at `path`, made when missing, private and in RAM.
pub(super) fn queue_root_at(path: &Path) -> io::Result<OwnedFd> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::other("the queue's RAM folder has no name"));
    };
    let root = queue_root(&tree::open_dir(parent)?, name)?;
    if !is_tmpfs(&root)? {
        return Err(io::Error::other("temporary root is not RAM-backed tmpfs"));
    }
    Ok(root)
}

/// The queue's folder `name` in the account's RAM folder `parent`, made when missing, private.
pub(super) fn queue_root(parent: &OwnedFd, name: &OsStr) -> io::Result<OwnedFd> {
    for _ in 0..TRIES {
        match fs::mkdirat(parent, name, Mode::RWXU) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
        match tree::subdir(parent, name) {
            Ok(root) => {
                check_private(&root)?;
                return Ok(root);
            }
            Err(rustix::io::Errno::NOENT) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err(io::Error::other(
        "other runs kept removing the queue's RAM folder",
    ))
}
