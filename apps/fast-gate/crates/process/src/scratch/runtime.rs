//! Where scratch roots live: the account's runtime folder, or the system's temporary folder when
//! that is not private tmpfs. A test build uses its fixture's runtime folder instead and refuses
//! the account's own, so no test sweeps, claims or writes the scratch of real runs.

use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

/// The folder scratch roots live under: the account's runtime folder.
#[cfg(not(any(test, feature = "test-scratch")))]
pub(super) fn scratch_runtime() -> io::Result<PathBuf> {
    Ok(crate::process::manager::runtime_dir())
}

/// In a test build, the fixture's runtime folder from `FG_TEST_RUNTIME`, so no test ever sweeps,
/// claims or writes the account's real scratch. A test build without one fails instead. Cargo
/// enables the feature for the CLI's and the lint crate's tests through their dev-dependencies,
/// and `.cargo/config.toml` names a folder for every test this checkout runs.
#[cfg(any(test, feature = "test-scratch"))]
pub(super) fn scratch_runtime() -> io::Result<PathBuf> {
    let runtime = std::env::var_os("FG_TEST_RUNTIME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| {
            io::Error::other(
                "a test build needs FG_TEST_RUNTIME, an absolute fixture runtime folder, so it \
                 never touches the account's scratch",
            )
        })?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&runtime)?;
    Ok(runtime)
}

/// The folder a capture's fallback root lives under when the runtime folder is not private
/// tmpfs: the system's temporary folder, or in a test build the fixture runtime.
pub(super) fn capture_temp() -> io::Result<PathBuf> {
    if cfg!(any(test, feature = "test-scratch")) {
        scratch_runtime()
    } else {
        Ok(std::env::temp_dir())
    }
}

pub(super) fn private(path: &Path) -> io::Result<PathBuf> {
    match std::fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    check_private(path)?;
    Ok(path.to_owned())
}

pub(super) fn check_private(path: &Path) -> io::Result<()> {
    let meta = path.symlink_metadata()?;
    if !meta.is_dir()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o777 != 0o700
    {
        return Err(io::Error::other(format!(
            "{} is not a private directory",
            path.display()
        )));
    }
    Ok(())
}

pub(super) fn runtime_root(path: &Path) -> io::Result<PathBuf> {
    let ram_directory = |path: &Path| -> io::Result<()> {
        check_private(path)?;
        use rustix::fs::{Mode, OFlags, fstatfs, open};
        let fd = open(
            path,
            OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        if fstatfs(&fd)?.f_type != 0x0102_1994 {
            return Err(io::Error::other(format!(
                "{} is not RAM-backed tmpfs",
                path.display()
            )));
        }
        Ok(())
    };
    ram_directory(path)?;
    let root = private(&path.join("fastgate"))?;
    ram_directory(&root)?;
    let scratch = private(&root.join("scratch"))?;
    ram_directory(&scratch)?;
    Ok(scratch)
}

/// In a test build, an error for a path inside the account's real scratch, so a test that would
/// lock, sweep or place there fails before it opens or writes anything.
#[cfg(any(test, feature = "test-scratch"))]
pub(super) fn outside_account(path: &Path) -> io::Result<()> {
    let tools = format!("fastgate-tools-{}", rustix::process::geteuid().as_raw());
    let account = [
        crate::process::manager::runtime_dir().join("fastgate"),
        std::env::temp_dir().join(tools),
    ];
    match account.iter().find(|real| path.starts_with(real)) {
        Some(real) => Err(io::Error::other(format!(
            "a test build never touches the account's scratch under {}",
            real.display()
        ))),
        None => Ok(()),
    }
}

#[cfg(not(any(test, feature = "test-scratch")))]
pub(super) fn outside_account(_: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests;
