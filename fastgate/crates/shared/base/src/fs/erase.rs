//! Removing a file or a whole folder tree of this user's, on every platform. A link is removed,
//! never followed, and a folder whose owner may not change it gets that access first, as a module
//! cache that marks its folders read-only needs.

use std::io;
use std::path::Path;

/// Whether a running program's own file may be removed while it runs: Unix lets it go, Windows
/// holds it until the program ends.
pub const RUNNING_PROGRAM: bool = cfg!(unix);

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
