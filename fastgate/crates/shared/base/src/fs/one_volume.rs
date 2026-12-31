//! Clears a private folder tree from an open folder, where the kernel has no call that refuses a
//! mount on the way, as on macOS. Every name is opened from the folder that holds it, never through
//! a link, and a folder of another volume than the one around it is refused before it is read.

use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, chmodat, fstat, openat, statat, unlinkat};
use rustix::io::Errno;
use rustix::path::Arg;
use std::ffi::CStr;
use std::io;

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// Opens the folder `name` of `parent`, with no link followed and no other volume entered.
pub(super) fn open_within(parent: &impl AsFd, name: impl Arg) -> rustix::io::Result<OwnedFd> {
    let directory = openat(parent, name, DIRECTORY, Mode::empty())?;
    match fstat(&directory)?.st_dev == fstat(parent)?.st_dev {
        true => Ok(directory),
        false => Err(Errno::XDEV),
    }
}

/// Removes everything in `directory`. It goes on after an entry it cannot remove, and gives the
/// first error.
pub(super) fn clear(directory: &impl AsFd) -> io::Result<()> {
    // Every name is read before the first one goes, because a folder that changes while it is read
    // can leave names out.
    let entries: Vec<_> = Dir::read_from(directory)?.collect::<Result<_, _>>()?;
    let mut result = Ok(());
    for entry in entries {
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        let folder = matches!(entry.file_type(), FileType::Directory | FileType::Unknown);
        let cleared = match folder {
            true => remove_folder(directory, name),
            false => unlink(directory, name, AtFlags::empty()),
        };
        result = result.and(cleared);
    }
    result
}

fn remove_folder(parent: &impl AsFd, name: &CStr) -> io::Result<()> {
    match open_to_clear(parent, name) {
        Ok(directory) => {
            clear(&directory)?;
            unlink(parent, name, AtFlags::REMOVEDIR)
        }
        Err(Errno::NOENT) => Ok(()),
        Err(Errno::NOTDIR | Errno::LOOP) => unlink(parent, name, AtFlags::empty()),
        Err(why) => Err(why.into()),
    }
}

/// Opens the folder `name` of `parent` to be cleared. A folder of this user's that its owner cannot
/// read, write and enter gets that access first.
fn open_to_clear(parent: &impl AsFd, name: &CStr) -> rustix::io::Result<OwnedFd> {
    let stat = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
    let access = Mode::RUSR | Mode::WUSR | Mode::XUSR;
    let mode = Mode::from_raw_mode(stat.st_mode);
    let mine = stat.st_uid == rustix::process::geteuid().as_raw();
    let same = stat.st_dev == fstat(parent)?.st_dev;
    let folder = FileType::from_raw_mode(stat.st_mode) == FileType::Directory;
    if folder && mine && same && !mode.contains(access) {
        chmodat(parent, name, mode | access, AtFlags::empty())?;
    }
    open_within(parent, name)
}

/// Removes `name` from `parent`. One that is gone already is no error.
pub(super) fn unlink(parent: &impl AsFd, name: impl Arg, flags: AtFlags) -> io::Result<()> {
    match unlinkat(parent, name, flags) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(why) => Err(why.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::fs::open;
    use std::os::unix::fs::{PermissionsExt, symlink};

    /// A folder that is another volume on every machine this runs on.
    #[test]
    fn the_walk_refuses_another_volume() {
        let root = open("/", DIRECTORY, Mode::empty()).expect("the root");
        let refused = |name: &CStr| {
            matches!(open_within(&root, name), Err(Errno::XDEV))
                && matches!(open_to_clear(&root, name), Err(Errno::XDEV))
        };
        assert!(refused(c"dev"));
    }

    #[test]
    fn a_clear_empties_closed_folders_and_never_follows_a_link_outside() {
        let (dir, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let kept = outside.path().join("kept");
        std::fs::write(&kept, "x").unwrap();
        symlink(outside.path(), dir.path().join("link")).unwrap();
        let closed = dir.path().join("closed");
        std::fs::create_dir_all(closed.join("deep")).unwrap();
        for number in 0..300 {
            std::fs::write(closed.join(format!("deep/{number}")), "x").unwrap();
        }
        symlink(outside.path(), closed.join("deep/link")).unwrap();
        for folder in [closed.join("deep"), closed] {
            std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o000)).unwrap();
        }
        let root = open(dir.path(), DIRECTORY, Mode::empty()).unwrap();
        clear(&root).expect("cleared");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        assert!(kept.exists(), "a link's target stays");
        assert!(matches!(
            open_within(
                &open(outside.path(), DIRECTORY, Mode::empty()).unwrap(),
                "kept"
            ),
            Err(Errno::NOTDIR)
        ));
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
