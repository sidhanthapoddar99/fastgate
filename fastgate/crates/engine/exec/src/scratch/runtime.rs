//! Where scratch roots live: the account's runtime folder, or its folder on the memory disk when
//! there is no such private tmpfs, as in a container. A test build uses its fixture's folders
//! instead and refuses the account's own, so no test sweeps, claims or writes the scratch of real
//! runs.

use fastgate_base::env::TMPFS_DIR_ENV;
use fastgate_base::fs::memory;
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

/// The scratch folder below the account's runtime folder or its folder on the memory disk.
const SCRATCH: &str = "fastgate/scratch";

/// The two folders in RAM a scratch root can lie in.
pub(super) struct Places {
    runtime: PathBuf,
    /// The memory disk that holds the account's folder. A test build has one only when its
    /// fixture names it.
    memory: Option<PathBuf>,
}

impl Places {
    /// The memory disk is the machine's own, whatever the caller's environment names, because runs
    /// that chose differently would each hold their own lock on shared step outputs. Only a machine
    /// without one uses the disk that [`TMPFS_DIR_ENV`] names.
    pub(super) fn here() -> io::Result<Self> {
        let named = std::env::var_os(TMPFS_DIR_ENV);
        let memory = if cfg!(any(test, feature = "test-scratch")) {
            named.map(PathBuf::from)
        } else if memory::in_ram(memory::mount()) {
            Some(memory::mount().to_owned())
        } else {
            Some(memory::base(named))
        };
        Ok(Self {
            runtime: scratch_runtime()?,
            memory,
        })
    }

    #[cfg(test)]
    pub(super) fn only(runtime: &Path) -> Self {
        Self {
            runtime: runtime.to_owned(),
            memory: None,
        }
    }

    /// Every root a run of this account may have used. The one on the memory disk counts only when
    /// the account's folder there is private, because others may write beside it.
    pub(super) fn roots(&self) -> impl Iterator<Item = PathBuf> {
        let memory = self.memory.as_ref();
        let memory = memory.and_then(|disk| memory::account_folder(disk, false).ok());
        [Some(self.runtime.clone()), memory.map(|(folder, _)| folder)]
            .into_iter()
            .flatten()
            .map(|folder| folder.join(SCRATCH))
    }

    /// The root for this run, made when missing: in the runtime folder when that is private and in
    /// RAM, or else on the memory disk. What is wrong below a good runtime folder stays an error.
    pub(super) fn root(&self) -> io::Result<PathBuf> {
        let no_runtime = match in_memory(&self.runtime) {
            Ok(disk) => {
                memory::scratch_space(&self.runtime, &disk)?;
                return runtime_root(&self.runtime);
            }
            Err(error) => error,
        };
        let Some(disk) = &self.memory else {
            return Err(no_runtime);
        };
        memory::account_folder(disk, true)
            .and_then(|(folder, _)| {
                in_memory(&folder)?;
                runtime_root(&folder)
            })
            .map_err(|why| {
                io::Error::other(format!(
                    "no private folder in RAM: {no_runtime}, and on the memory disk: {why}"
                ))
            })
    }
}

/// The account's runtime folder.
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

/// The folder a capture's fallback root lives under when the account has no private folder in
/// RAM: the system's temporary folder, or in a test build the fixture runtime.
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
    let meta = path
        .symlink_metadata()
        .map_err(|why| io::Error::new(why.kind(), format!("{}: {why}", path.display())))?;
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

/// An error unless `path` is a private folder on tmpfs.
pub(super) fn in_memory(path: &Path) -> io::Result<rustix::fs::StatFs> {
    check_private(path)?;
    use rustix::fs::{Mode, OFlags, open};
    let fd = open(
        path,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let disk = rustix::fs::fstatfs(&fd)?;
    if !memory::is_tmpfs_stat(&disk) {
        return Err(io::Error::other(format!(
            "{} is not RAM-backed tmpfs",
            path.display()
        )));
    }
    Ok(disk)
}

/// The caller already checked the private parent on tmpfs.
fn runtime_root(path: &Path) -> io::Result<PathBuf> {
    let root = private(&path.join("fastgate"))?;
    in_memory(&root)?;
    let scratch = private(&root.join("scratch"))?;
    in_memory(&scratch)?;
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
    let mut account = vec![
        crate::isolation::systemd::cgroup::manager::runtime_dir().join("fastgate"),
        std::env::temp_dir().join(tools_folder()),
    ];
    let own = memory::account_name();
    account.extend(memory::MOUNTS.map(|disk| Path::new(disk).join(&own).join("fastgate")));
    outside(path, &account)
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
