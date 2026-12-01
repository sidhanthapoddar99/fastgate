//! Reclaim Cargo incremental directories while the profile's locks prove it is idle.

mod files;
mod owned;
pub use owned::sweep as sweep_owned;
mod pressure;
pub(crate) use pressure::Goal;
pub use pressure::Receipt;
pub(crate) use pressure::run as pressure;
mod sessions;
#[cfg(test)]
mod tests;

use super::tree::{CARGO_LOCKS, CargoLocks};
use rustix::fd::OwnedFd;
use rustix::fs;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Default)]
pub struct Options {
    pub apply: bool,
    pub all_incremental: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Report {
    pub applied: bool,
    pub all_incremental: bool,
    pub candidates: u64,
    pub reclaimable_bytes: u64,
    pub removed: u64,
    pub reclaimed_bytes: u64,
    pub skipped: Vec<Skipped>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Skipped {
    pub path: PathBuf,
    pub reason: String,
}

impl Report {
    fn skip(&mut self, path: &Path, error: io::Error) {
        if self.skipped.len() >= 128 {
            return;
        }
        let reason = if error.kind() == io::ErrorKind::WouldBlock {
            "busy Cargo profile or session".into()
        } else {
            error.to_string()
        };
        self.skipped.push(Skipped {
            path: path.to_owned(),
            reason,
        });
    }

    fn candidate(
        &mut self,
        parent: &OwnedFd,
        name: &OsStr,
        directory: &OwnedFd,
        options: Options,
    ) -> io::Result<()> {
        let bytes = files::reclaimable(directory, 64)?;
        self.candidates += 1;
        self.reclaimable_bytes = self.reclaimable_bytes.saturating_add(bytes);
        if options.apply {
            files::remove(parent, name, directory)?;
            self.removed += 1;
            self.reclaimed_bytes = self.reclaimed_bytes.saturating_add(bytes);
        }
        Ok(())
    }
}

/// Conventional output locations inside a checkout. The sweep still requires Cargo layout proof.
pub fn checkout_targets(root: &Path) -> Vec<PathBuf> {
    let mut paths = vec![root.join("target"), root.join("tools/parity/target")];
    let apps = root.join("apps");
    if apps
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_dir())
        && let Ok(apps) = std::fs::read_dir(&apps)
    {
        paths.extend(
            apps.flatten()
                .filter(|app| app.file_type().is_ok_and(|kind| kind.is_dir()))
                .map(|app| app.path().join("target")),
        );
    }
    paths.retain(|path| path.symlink_metadata().is_ok());
    paths
}

pub fn run(targets: &BTreeSet<PathBuf>, options: Options) -> Report {
    run_on(targets, options, None)
}

pub(crate) fn run_on(
    targets: &BTreeSet<PathBuf>,
    options: Options,
    devices: Option<&BTreeSet<u64>>,
) -> Report {
    let mut report = Report {
        applied: options.apply,
        all_incremental: options.all_incremental,
        ..Report::default()
    };
    let mut seen = BTreeSet::new();
    for path in targets {
        let mut scan = || -> io::Result<()> {
            let dir = files::target(path)?;
            let stat = fs::fstat(&dir)?;
            if devices.is_none_or(|allowed| allowed.contains(&stat.st_dev))
                && seen.insert((stat.st_dev, stat.st_ino))
            {
                profiles(
                    &dir,
                    path,
                    &mut report,
                    true,
                    &mut |profile, location, report| {
                        sweep_profile(profile, location, options, report)
                    },
                )?;
            }
            Ok(())
        };
        if let Err(error) = scan() {
            report.skip(path, error);
        }
    }
    report
}

fn profiles(
    root: &OwnedFd,
    path: &Path,
    report: &mut Report,
    cross: bool,
    visit: &mut impl FnMut(&OwnedFd, &Path, &mut Report) -> io::Result<()>,
) -> io::Result<()> {
    for name in files::directories(root)? {
        let location = path.join(&name);
        let mut scan = || {
            let dir = files::open_dir(root, &name)?;
            let names = files::names(&dir)?;
            if names
                .iter()
                .any(|n| CARGO_LOCKS.iter().any(|lock| n == *lock))
            {
                visit(&dir, &location, report)
            } else if cross {
                profiles(&dir, &location, report, false, visit)
            } else {
                Ok(())
            }
        };
        if let Err(error) = scan() {
            report.skip(&location, error);
        }
    }
    Ok(())
}

struct Incremental {
    _locks: super::tree::CargoLocks,
    dir: OwnedFd,
}

const INCREMENTAL: &str = "incremental";

fn incremental(profile: &OwnedFd) -> io::Result<Option<Incremental>> {
    let locks = CargoLocks::profile(profile, false)?;
    if files::open_dir(profile, OsStr::new(".fingerprint")).is_err()
        && files::open_dir(profile, OsStr::new("build")).is_err()
    {
        return Err(io::Error::other("unproved Cargo profile layout"));
    }
    match files::open_dir(profile, OsStr::new(INCREMENTAL)) {
        Ok(dir) => Ok(Some(Incremental { _locks: locks, dir })),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn sweep_profile(
    dir: &OwnedFd,
    path: &Path,
    options: Options,
    report: &mut Report,
) -> io::Result<()> {
    let Some(incremental) = incremental(dir)? else {
        return Ok(());
    };
    let name = OsStr::new(INCREMENTAL);
    if options.all_incremental {
        report.candidate(dir, name, &incremental.dir, options)
    } else {
        sessions::sweep(&incremental.dir, &path.join(name), options, report)
    }
}
