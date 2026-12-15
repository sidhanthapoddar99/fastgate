//! Candidate paths for the executable lookup, in search order.

use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
};

pub fn candidates<'a>(
    cwd: &'a Path,
    search: &'a OsStr,
    name: &'a str,
) -> impl Iterator<Item = PathBuf> + 'a {
    let direct = name.contains('/') || (cfg!(windows) && name.contains('\\'));
    let entries = (!direct).then(|| std::env::split_paths(search));
    let searched = entries
        .into_iter()
        .flatten()
        .map(move |dir| cwd.join(dir).join(name));
    direct
        .then(|| cwd.join(name))
        .into_iter()
        .chain(searched)
        .map(|path| {
            if cfg!(windows) && path.extension().is_none() {
                path.with_extension(std::env::consts::EXE_EXTENSION)
            } else {
                path
            }
        })
}

/// Whether `search` has an entry that leads from the folder a program starts in, such as `bin`,
/// `.` or an empty one, so the same name can find another program from another folder.
pub fn relative_entry(search: &OsStr) -> bool {
    std::env::split_paths(search).any(|dir| dir.is_relative())
}

pub fn is_executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| metadata.is_file() && native(path, &metadata))
}

#[cfg(unix)]
fn native(_: &Path, metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(windows)]
fn native(path: &Path, _: &fs::Metadata) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case(std::env::consts::EXE_EXTENSION))
}
