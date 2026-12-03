//! The two system calls every question goes through: an open that follows no link and stays on
//! its mount, and the read of a link's target.

use crate::Refused;
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{Mode, OFlags, ResolveFlags, openat2, readlinkat};
use rustix::io::Errno;

/// Every open below a root: never above it, never through a link, never onto another mount.
const INSIDE: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_XDEV);

/// Opens `path` below `dir` with `flags`, following no link. A link anywhere in `path`, the last
/// component included, fails with `ELOOP`, unless `flags` hold both `O_PATH` and `O_NOFOLLOW`,
/// which open a last-component link itself. A path that would leave the mount is refused as a
/// crossing.
pub(crate) fn open(dir: impl AsFd, path: &[u8], flags: OFlags) -> Result<OwnedFd, Refused> {
    #[cfg(test)]
    crate::touched::record(path);
    let flags = flags | OFlags::CLOEXEC;
    openat2(dir, path, flags, Mode::empty(), INSIDE).map_err(refusal)
}

/// The flags that open the object a name holds, a link itself included, without reading it.
pub(crate) const HANDLE: OFlags = OFlags::PATH.union(OFlags::NOFOLLOW);

/// The refusal a failed open means. `EXDEV` is a mount crossing, because a label holds no `..`
/// and no link, so it cannot climb above its root.
pub(crate) fn refusal(errno: Errno) -> Refused {
    if errno == Errno::XDEV {
        Refused::Crossed
    } else {
        Refused::Errno(errno)
    }
}

/// The raw target of the link that `link`, an `O_PATH` descriptor, holds.
pub(crate) fn link_target(link: impl AsFd) -> Result<Vec<u8>, Refused> {
    readlinkat(link, "", Vec::new())
        .map(|target| target.into_bytes())
        .map_err(Refused::Errno)
}
