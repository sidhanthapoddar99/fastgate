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

pub fn is_executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| metadata.is_file() && native(path, &metadata))
}

/// Marks an existing regular file executable on platforms that require permission bits.
pub fn mark_executable(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
    }
    #[cfg(windows)]
    {
        let _ = path;
        Ok(())
    }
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
