//! Clears a private folder tree from an open folder. Every name is resolved from the folder that
//! holds it, so the walk never follows a link and never crosses a mount, and it gives the owner
//! access back to the owner's own folders before it reads them.

use rustix::fd::{AsFd, AsRawFd, OwnedFd};
use rustix::fs::{
    AtFlags, Dir, DirEntry, FileType, Mode, OFlags, ResolveFlags, Stat, chmodat, fchmod, fstat,
    open, openat, openat2, statat, unlinkat,
};
use rustix::io::Errno;
use rustix::path::Arg;
use std::ffi::{CStr, CString};
use std::io;
use std::path::Path;
use std::time::Instant;

pub const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// A name under an open folder. A bind mount can name folders outside the tree even when their
/// owner and device match, so no mount is crossed.
pub const WITHIN: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_XDEV)
    .union(ResolveFlags::NO_SYMLINKS);

/// Opens the folder `name` of `parent`, with no link followed and no mount crossed.
pub fn open_within(parent: &impl AsFd, name: impl Arg) -> rustix::io::Result<OwnedFd> {
    openat2(parent, name, DIRECTORY, Mode::empty(), WITHIN)
}

/// Removes everything in `directory`. It goes on after an entry it cannot remove, and gives the
/// first error.
pub fn clear(directory: &impl AsFd) -> io::Result<()> {
    clear_until(directory, None, None)
}

/// As [`clear`], and at `until` it stops with [`io::ErrorKind::TimedOut`]. It adds to `freed` the
/// bytes of each file that went.
fn clear_until(
    directory: &impl AsFd,
    until: Option<Instant>,
    mut freed: Option<&mut u64>,
) -> io::Result<()> {
    let mut result = Ok(());
    for entry in Dir::read_from(directory)? {
        if until.is_some_and(|until| Instant::now() >= until) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let cleared = entry.map_err(io::Error::from).and_then(|entry| {
            if matches!(entry.file_name().to_bytes(), b"." | b"..") {
                Ok(())
            } else {
                remove_entry(directory, &entry, until, freed.as_deref_mut())
            }
        });
        result = result.and(cleared);
    }
    result
}

fn remove_entry(
    parent: &impl AsFd,
    entry: &DirEntry,
    until: Option<Instant>,
    freed: Option<&mut u64>,
) -> io::Result<()> {
    let name = entry.file_name();
    if matches!(entry.file_type(), FileType::Directory | FileType::Unknown) {
        return remove_in(parent, name, until, freed);
    }
    remove_file(parent, name, freed)
}

fn remove_in(
    parent: &impl AsFd,
    name: &CStr,
    until: Option<Instant>,
    freed: Option<&mut u64>,
) -> io::Result<()> {
    match open_to_clear(parent, name) {
        Ok(directory) => {
            clear_until(&directory, until, freed)?;
            unlink(parent, name, AtFlags::REMOVEDIR)
        }
        Err(Errno::NOENT) => Ok(()),
        Err(Errno::NOTDIR | Errno::LOOP) => remove_file(parent, name, freed),
        Err(why) => Err(why.into()),
    }
}

fn remove_file(parent: &impl AsFd, name: &CStr, freed: Option<&mut u64>) -> io::Result<()> {
    let Some(freed) = freed else {
        return unlink(parent, name, AtFlags::empty());
    };
    let size = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).map_or(0, |stat| stat.st_size);
    unlink(parent, name, AtFlags::empty())?;
    *freed += u64::try_from(size).unwrap_or(0);
    Ok(())
}

/// Removes the file or folder at `path`. One that is gone already is no error.
pub fn remove(path: &Path) -> io::Result<()> {
    remove_until(path, None, None)
}

/// As [`remove`], and at `until` it stops with [`io::ErrorKind::TimedOut`]. It adds to `freed` the
/// bytes of each file that went.
pub fn remove_until(
    path: &Path,
    until: Option<Instant>,
    freed: Option<&mut u64>,
) -> io::Result<()> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let name = CString::new(name.as_encoded_bytes())?;
    match open(parent, DIRECTORY - OFlags::NOFOLLOW, Mode::empty()) {
        Ok(parent) => remove_in(&parent, &name, until, freed),
        Err(Errno::NOENT | Errno::NOTDIR) => Ok(()),
        Err(why) => Err(why.into()),
    }
}

/// Removes `name` from `parent`. One that is gone already is no error.
pub fn unlink(parent: &impl AsFd, name: impl Arg, flags: AtFlags) -> io::Result<()> {
    match unlinkat(parent, name, flags) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(why) => Err(why.into()),
    }
}

/// Opens the folder `name` of `parent` to be cleared. A folder of this user's that its owner cannot
/// read, write and enter gets that access first.
pub fn open_to_clear(parent: &impl AsFd, name: impl Arg) -> rustix::io::Result<OwnedFd> {
    let handle = openat2(
        parent,
        name,
        DIRECTORY | OFlags::PATH,
        Mode::empty(),
        WITHIN,
    )?;
    let reopen = || openat(&handle, c".", DIRECTORY, Mode::empty());
    let stat = fstat(&handle)?;
    let access = Mode::RUSR | Mode::WUSR | Mode::XUSR;
    let mode = Mode::from_raw_mode(stat.st_mode);
    if stat.st_uid != rustix::process::geteuid().as_raw() || mode.contains(access) {
        return reopen();
    }
    match reopen() {
        Ok(directory) => {
            fchmod(&directory, mode | access)?;
            Ok(directory)
        }
        Err(Errno::ACCESS | Errno::PERM) => {
            let (descriptors, fd) = descriptor_reference(&handle, &stat)?;
            chmodat(&descriptors, fd.as_str(), mode | access, AtFlags::empty())?;
            reopen()
        }
        Err(why) => Err(why),
    }
}

/// The kernel's procfs entry names the held descriptor even before it can be opened for reading.
pub fn descriptor_reference(
    directory: &impl AsFd,
    stat: &Stat,
) -> rustix::io::Result<(OwnedFd, String)> {
    let descriptors = open("/proc/self/fd", DIRECTORY, Mode::empty())?;
    let fd = directory.as_fd().as_raw_fd().to_string();
    let resolved = statat(&descriptors, fd.as_str(), AtFlags::empty())?;
    if resolved.st_dev != stat.st_dev || resolved.st_ino != stat.st_ino {
        return Err(Errno::STALE);
    }
    Ok((descriptors, fd))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn the_walk_refuses_a_mount_boundary() {
        let parent = open("/", DIRECTORY, Mode::empty()).expect("filesystem root");
        assert!(matches!(open_to_clear(&parent, c"proc"), Err(Errno::XDEV)));
    }

    #[test]
    fn a_clear_empties_closed_folders_and_never_follows_a_link_outside() {
        let (dir, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let kept = outside.path().join("kept");
        std::fs::write(&kept, "x").unwrap();
        symlink(outside.path(), dir.path().join("link")).unwrap();
        let closed = dir.path().join("closed");
        std::fs::create_dir_all(closed.join("deep")).unwrap();
        std::fs::write(closed.join("deep/file"), "x").unwrap();
        symlink(outside.path(), closed.join("deep/link")).unwrap();
        for folder in [closed.join("deep"), closed] {
            std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o000)).unwrap();
        }
        let root = open(dir.path(), DIRECTORY, Mode::empty()).unwrap();
        clear(&root).expect("cleared");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        assert!(kept.exists(), "a link's target stays");
    }

    #[test]
    fn a_clear_goes_on_after_an_entry_it_cannot_remove_and_gives_the_error() {
        let dir = tempfile::tempdir().unwrap();
        let folders = ["a", "b"].map(|name| dir.path().join(name));
        for folder in &folders {
            std::fs::create_dir(folder).unwrap();
            std::fs::write(folder.join("file"), "x").unwrap();
        }
        let set = |mode| std::fs::set_permissions(dir.path(), PermissionsExt::from_mode(mode));
        set(0o500).unwrap();
        let cleared = clear(&open(dir.path(), DIRECTORY, Mode::empty()).unwrap());
        set(0o700).unwrap();
        assert_eq!(cleared.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        for folder in folders {
            assert_eq!(std::fs::read_dir(folder).unwrap().count(), 0);
        }
    }
}
