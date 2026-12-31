//! Removing a file or a whole folder tree of this user's, on every platform. A link is removed,
//! never followed, and a folder whose owner may not change it gets that access first, as a module
//! cache that marks its folders read-only needs.

use std::io;
use std::path::Path;
use std::time::Instant;

/// Whether a running program's own file may be removed while it runs: Unix lets it go, Windows
/// holds it until the program ends.
pub const RUNNING_PROGRAM: bool = cfg!(unix);

/// Clear a claimed private directory only through the exact directory
/// opened under its parent. Require mount-boundary enforcement.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn claimed(path: &Path, id: (u64, u64)) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    use super::one_volume as tree;
    #[cfg(target_os = "linux")]
    use super::tree;
    use super::{dir::Dir, file::id_from_file};
    use rustix::fs::AtFlags;
    let parent = Dir::open_unlinked(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let file = std::fs::File::from(tree::open_within(parent.file(), name)?);
    let actual = id_from_file(&file)?;
    if (actual.device, actual.inode) != id {
        return Err(io::Error::other("private folder changed"));
    }
    tree::clear(&file)?;
    if parent.entry_id(name.to_str().ok_or(io::ErrorKind::InvalidInput)?)? != actual {
        return Err(io::Error::other("private folder replaced"));
    }
    tree::unlink(parent.file(), name, AtFlags::REMOVEDIR)?;
    parent.sync()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn claimed(_: &Path, _: (u64, u64)) -> io::Result<()> {
    Err(io::Error::other("mount boundaries cannot be verified"))
}

pub const CLAIMED_TREE: bool = cfg!(any(target_os = "linux", target_os = "macos"));

/// Removes the file or folder at `path`, whole. One that is gone already is no error. On Linux the
/// walk names each entry from the folder that holds it and never crosses a mount.
#[cfg(target_os = "linux")]
pub fn whole(path: &Path) -> io::Result<()> {
    super::tree::remove(path)
}

/// Removes the file or folder at `path`, whole. One that is gone already is no error.
#[cfg(not(target_os = "linux"))]
pub fn whole(path: &Path) -> io::Result<()> {
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if !meta.is_dir() {
        return std::fs::remove_file(path);
    }
    owner_may_change(path)?;
    std::fs::remove_dir_all(path)
}

/// As [`whole`], but it stops at `until`, and says whether all of it is gone.
pub fn whole_until(path: &Path, until: Instant) -> io::Result<bool> {
    counted(path, Some(until), &mut 0)
}

/// As [`whole`], but it stops at `until`, adds to `freed` the bytes of each file that went, and says
/// whether all of it is gone.
pub fn counted(path: &Path, until: Option<Instant>, freed: &mut u64) -> io::Result<bool> {
    match until_then(path, until, freed) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::TimedOut => Ok(false),
        Err(e) => Err(e),
    }
}

#[cfg(target_os = "linux")]
fn until_then(path: &Path, until: Option<Instant>, freed: &mut u64) -> io::Result<()> {
    super::tree::remove_until(path, until, Some(freed))
}

/// Removes the innermost folders first and looks at the time before each one.
#[cfg(not(target_os = "linux"))]
fn until_then(path: &Path, until: Option<Instant>, freed: &mut u64) -> io::Result<()> {
    if until.is_some_and(|until| Instant::now() >= until) {
        return Err(io::ErrorKind::TimedOut.into());
    }
    if path.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
        // A folder that can not be read here gets that access below.
        for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                match until_then(&entry.path(), until, freed) {
                    Err(e) if e.kind() == io::ErrorKind::TimedOut => return Err(e),
                    // The folder around it is removed whole, and says what stops it.
                    _ => {}
                }
            }
        }
    }
    let held = super::upkeep::bytes(path);
    whole(path)?;
    *freed += held;
    Ok(())
}

/// Gives the owner read, write and enter on every folder of the tree at `dir`, so its entries can
/// be removed.
#[cfg(all(unix, not(target_os = "linux")))]
fn owner_may_change(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = dir.symlink_metadata()?.permissions().mode();
    if mode & 0o700 != 0o700 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode | 0o700))?;
    }
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            owner_may_change(&entry.path())?;
        }
    }
    Ok(())
}

/// Windows removes a read-only entry with the rest of its folder.
#[cfg(windows)]
fn owner_may_change(_: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_tree_goes_whole_with_its_locked_folders_and_a_link_is_not_followed() {
        let dir = tempfile::tempdir().expect("temp");
        let outside = dir.path().join("outside.txt");
        std::fs::write(&outside, "keep").expect("outside");
        let tree = dir.path().join("tree");
        let locked = tree.join("modules/locked");
        std::fs::create_dir_all(&locked).expect("tree");
        std::fs::write(locked.join("file.go"), "package x").expect("file");
        std::os::unix::fs::symlink(&outside, tree.join("link")).expect("link");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).expect("lock");

        whole(&tree).expect("removed");

        assert!(!tree.exists());
        assert_eq!(std::fs::read_to_string(&outside).expect("kept"), "keep");
        whole(&tree).expect("a tree that is gone is no error");
    }

    #[test]
    fn a_removal_with_an_end_says_whether_all_of_it_is_gone() {
        let dir = tempfile::tempdir().expect("temp");
        let tree = dir.path().join("tree");
        std::fs::create_dir_all(tree.join("a/b")).expect("tree");
        std::fs::write(tree.join("a/b/file"), "x").expect("file");
        let now = Instant::now();
        assert!(!whole_until(&tree, now).expect("stopped"));
        assert!(tree.join("a/b/file").exists());
        let later = now + std::time::Duration::from_secs(60);
        let mut freed = 0;
        assert!(counted(&tree, Some(later), &mut freed).expect("removed"));
        assert_eq!(freed, 1);
        assert!(!tree.exists());
        assert!(whole_until(&tree, later).expect("a tree that is gone is no error"));
    }

    #[test]
    fn a_file_goes_and_a_link_to_a_folder_leaves_the_folder() {
        let dir = tempfile::tempdir().expect("temp");
        let file = dir.path().join("fastgate");
        std::fs::write(&file, "program").expect("file");
        whole(&file).expect("removed");
        assert!(!file.exists());

        let real = dir.path().join("real");
        std::fs::create_dir(&real).expect("real");
        std::fs::write(real.join("x"), "x").expect("x");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).expect("link");
        whole(&link).expect("link removed");
        assert!(link.symlink_metadata().is_err());
        assert!(real.join("x").exists());
    }
}
