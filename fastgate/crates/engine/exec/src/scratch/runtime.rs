//! Where scratch roots live: the account's runtime folder, or the system's temporary folder when
//! that is not private tmpfs. A test build uses its fixture's runtime folder instead and refuses
//! the account's own, so no test sweeps, claims or writes the scratch of real runs.

use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

/// The folder scratch roots live under: the account's runtime folder.
#[cfg(not(any(test, feature = "test-scratch")))]
pub(super) fn scratch_runtime() -> io::Result<PathBuf> {
    Ok(crate::isolation::systemd::cgroup::manager::runtime_dir())
}

/// In a test build, the fixture's runtime folder from `FG_TEST_RUNTIME`, so no test ever sweeps,
/// claims or writes the account's real scratch. A test build is this crate's own tests, or a build
/// with the `test-scratch` feature, which every crate that uses this one turns on for its tests
/// through a dev-dependency. A test build without a fixture folder fails instead, and the repo's
/// `.cargo/config.toml` names one for every test Cargo runs in the checkout.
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
    fixture_only(&runtime)?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&runtime)?;
    Ok(runtime)
}

/// The name of the capture's fallback folder in the temporary folder, one per account.
pub(super) fn tools_folder() -> String {
    format!("fastgate-tools-{}", rustix::process::geteuid().as_raw())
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

/// In a test build, an error unless `runtime` is a fixture's own folder: neither the account's
/// runtime folder nor the temporary folder, by any spelling or link, and holding none of the
/// account's scratch. It runs before the folder is made, so a wrong value writes nothing.
#[cfg(any(test, feature = "test-scratch"))]
fn fixture_only(runtime: &Path) -> io::Result<()> {
    for real in [
        crate::isolation::systemd::cgroup::manager::runtime_dir(),
        std::env::temp_dir(),
    ] {
        if same_folder(runtime, &real)? {
            return Err(io::Error::other(format!(
                "the fixture runtime {} is the account's own folder {}",
                runtime.display(),
                real.display()
            )));
        }
    }
    outside_account(&runtime.join("fastgate"))?;
    outside_account(&runtime.join(tools_folder()))
}

/// In a test build, an error for a path inside the account's real scratch, so a test that would
/// lock, sweep or place there fails before it opens or writes anything.
#[cfg(any(test, feature = "test-scratch"))]
pub(super) fn outside_account(path: &Path) -> io::Result<()> {
    outside(
        path,
        &[
            crate::isolation::systemd::cgroup::manager::runtime_dir().join("fastgate"),
            std::env::temp_dir().join(tools_folder()),
        ],
    )
}

/// An error when `path` lies in one of the `account` folders: by its spelling, or because it or
/// an ancestor that exists is that folder by device and inode, so another spelling, a link or a
/// `..` cannot pass. A path the guard cannot read is refused too.
#[cfg(any(test, feature = "test-scratch"))]
fn outside(path: &Path, account: &[PathBuf]) -> io::Result<()> {
    for real in account {
        let mut inside = path.starts_with(real);
        for ancestor in path.ancestors() {
            inside = inside || same_folder(ancestor, real)?;
        }
        if inside {
            return Err(io::Error::other(format!(
                "a test build never touches the account's scratch under {}",
                real.display()
            )));
        }
    }
    Ok(())
}

/// Whether `one` and `other` are one folder: the same spelling, or the same device and inode once
/// links are followed. A path that does not exist is no folder.
#[cfg(any(test, feature = "test-scratch"))]
fn same_folder(one: &Path, other: &Path) -> io::Result<bool> {
    if one == other {
        return Ok(true);
    }
    let identity = |path: &Path| match std::fs::metadata(path) {
        Ok(meta) => Ok(Some((meta.dev(), meta.ino()))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io::Error::new(
            e.kind(),
            format!(
                "could not tell whether {} is the account's scratch: {e}",
                path.display()
            ),
        )),
    };
    Ok(matches!((identity(one)?, identity(other)?), (Some(a), Some(b)) if a == b))
}

#[cfg(not(any(test, feature = "test-scratch")))]
pub(super) fn outside_account(_: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests;
