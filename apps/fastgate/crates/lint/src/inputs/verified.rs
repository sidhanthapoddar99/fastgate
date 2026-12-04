//! Open a native evidence file without following a link or reading a special file.

use std::{fs::File, io, path::Path};

pub(crate) fn open(path: &Path) -> io::Result<File> {
    if !path.is_absolute() || fastgate_process::forbidden(path) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "refused native input path",
        ));
    }
    let file = open_no_links(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "native input is not a regular file",
        ));
    }
    Ok(file)
}

#[cfg(target_os = "linux")]
fn open_no_links(path: &Path) -> io::Result<File> {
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
fn open_no_links(path: &Path) -> io::Result<File> {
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

#[cfg(not(unix))]
fn open_no_links(_: &Path) -> io::Result<File> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "verified native input opens are unavailable on this platform",
    ))
}
