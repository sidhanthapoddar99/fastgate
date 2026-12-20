//! Open a native evidence file without following a link or reading a special file.

use std::{fs::File, io, path::Path};

pub fn open(path: &Path) -> io::Result<File> {
    if !path.is_absolute() || fastgate_base::forbidden(path) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "refused native input path",
        ));
    }
    // The opener refuses every link, so the system's own ancestor links, such as `/bin` or macOS
    // `/var`, which only root can change, are resolved first.
    #[cfg(unix)]
    let path = &fastgate_base::fs::inspect::system_resolved(path)?;
    let file = open_no_links(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "native input is not a regular file",
        ));
    }
    Ok(file)
}

#[cfg(target_os = "linux")]
pub(super) fn open_no_links(path: &Path) -> io::Result<File> {
    use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
    Ok(File::from(openat2(
        CWD,
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )?))
}

#[cfg(all(unix, not(target_os = "linux")))]
pub(super) fn open_no_links(path: &Path) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, open, openat};
    use std::path::Component;

    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "invalid native input path");
    let mut components = path.components().peekable();
    let Some(root @ Component::RootDir) = components.next() else {
        return Err(invalid());
    };
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut directory = open(root.as_os_str(), flags | OFlags::DIRECTORY, Mode::empty())?;
    while let Some(component) = components.next() {
        let Component::Normal(name) = component else {
            return Err(invalid());
        };
        if components.peek().is_none() {
            return Ok(File::from(openat(&directory, name, flags, Mode::empty())?));
        }
        directory = openat(&directory, name, flags | OFlags::DIRECTORY, Mode::empty())?;
    }
    Err(invalid())
}

#[cfg(windows)]
pub(super) fn open_no_links(path: &Path) -> io::Result<File> {
    use fastgate_base::fs::{file, inspect};

    let before = inspect::absolute(path)?.ok_or(io::ErrorKind::NotFound)?;
    if !before.is_file() {
        return Err(io::Error::other("native input is not a plain file"));
    }
    let file = file::open_windows(path, true, false)?;
    let after = inspect::absolute(path)?.ok_or(io::ErrorKind::NotFound)?;
    if !after.is_file() || file::id_at(path)? != file::id_from_file(&file)? {
        return Err(io::Error::other("native input changed while it was opened"));
    }
    Ok(file)
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::open;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::{Path, PathBuf};

    /// A file reached through a link the system put in `/`, such as `/bin` on Linux or `/var` on
    /// macOS, opens: only root can change such a link. The file found by its real path is the same.
    #[test]
    fn a_file_behind_a_system_link_opens() {
        let Some(through) = file_behind_a_root_link() else {
            return;
        };
        let real = std::fs::canonicalize(&through).expect("real path");
        let opened = open(&through).expect("open through the system link");
        let expected = std::fs::File::open(&real).expect("open by its real path");
        let id = |file: &std::fs::File| fastgate_base::fs::file::id_from_file(file).expect("id");
        assert_eq!(id(&opened), id(&expected));
    }

    /// A link in a folder its user can write still stops the open. The folder grants its group
    /// write, so the case holds even for a test run as root.
    #[test]
    fn a_file_behind_a_users_link_is_refused() {
        let dir = tempfile::tempdir().expect("temp");
        let root = std::fs::canonicalize(dir.path()).expect("real temp");
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o770)).expect("mode");
        let mode = std::fs::metadata(&root).expect("temp").mode();
        assert_ne!(
            mode & 0o022,
            0,
            "the folder must be writable by more than root"
        );
        std::fs::create_dir(root.join("real")).expect("dir");
        std::fs::write(root.join("real/f"), "x").expect("file");
        std::os::unix::fs::symlink(root.join("real"), root.join("link")).expect("link");
        assert!(open(&root.join("real/f")).is_ok());
        assert!(open(&root.join("link/f")).is_err());
    }

    /// A regular file, never a link, inside the first entry of `/` that is a link to a folder. macOS
    /// always has one (`/var` and `/etc`), and so does a Linux with a merged `/usr` (`/bin`). A
    /// system without one says so, because the case cannot be checked there.
    pub(crate) fn file_behind_a_root_link() -> Option<PathBuf> {
        let links = std::fs::read_dir("/").expect("the root folder").flatten();
        let found = links
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_symlink()))
            .find_map(|link| {
                let inside = std::fs::read_dir(link.path()).ok()?.flatten();
                let file = inside
                    .into_iter()
                    .find(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))?;
                Some(Path::new("/").join(link.file_name()).join(file.file_name()))
            });
        if found.is_none() {
            assert!(!cfg!(target_os = "macos"), "macOS links /var and /etc in /");
            eprintln!("no link in / leads to a folder that holds a file: not checked here");
        }
        found
    }
}
