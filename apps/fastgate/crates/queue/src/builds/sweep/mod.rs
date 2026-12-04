//! Reclaim Cargo incremental directories while the profile's locks prove it is idle.

mod checkout;
use checkout::checkout_targets;
pub use checkout::{retained_build_dir, retained_cargo_scratch};
mod files;
mod owned;
pub use owned::sweep as sweep_owned;
mod pressure;
pub(crate) use pressure::Goal;
pub use pressure::Receipt;
pub(crate) use pressure::run as pressure;
mod removal;
mod sessions;
#[cfg(test)]
mod tests;

use super::tree::{CARGO_LOCKS, CargoLocks};
use removal::Removal;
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
    #[serde(skip)]
    access_denied: bool,
}

impl Report {
    fn new(options: Options) -> Self {
        Self {
            applied: options.apply,
            all_incremental: options.all_incremental,
            ..Self::default()
        }
    }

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
            access_denied: error.kind() == io::ErrorKind::PermissionDenied,
        });
    }

    fn candidate(
        &mut self,
        parent: &OwnedFd,
        name: &OsStr,
        directory: &OwnedFd,
        path: &Path,
        options: Options,
    ) -> io::Result<()> {
        let plan = Removal::plan(directory, path)?;
        let _locks = if options.all_incremental {
            sessions::lock_all(directory, path, &plan)?
        } else {
            Vec::new()
        };
        plan.verify(parent, name, path)?;
        let bytes = plan.bytes;
        self.candidates += 1;
        self.reclaimable_bytes = self.reclaimable_bytes.saturating_add(bytes);
        if options.apply {
            plan.remove(parent, name, path)?;
            self.removed += 1;
            self.reclaimed_bytes = self.reclaimed_bytes.saturating_add(bytes);
        }
        Ok(())
    }
}

pub fn run(targets: &BTreeSet<PathBuf>, options: Options) -> Report {
    let mut report = Report::new(options);
    run_on(targets, options, None, &mut report);
    report
}

pub fn run_checkouts(roots: &[PathBuf], options: Options) -> Report {
    let mut report = Report::new(options);
    let targets = roots
        .iter()
        .flat_map(|root| checkout_targets(root, &mut report))
        .collect();
    run_on(&targets, options, None, &mut report);
    report
}

pub(crate) fn run_on(
    targets: &BTreeSet<PathBuf>,
    options: Options,
    devices: Option<&BTreeSet<u64>>,
    report: &mut Report,
) {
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
                    report,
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
    _locks: CargoLocks,
    dir: OwnedFd,
}

const INCREMENTAL: &str = "incremental";

fn incremental(profile: &OwnedFd, path: &Path) -> io::Result<Option<Incremental>> {
    let locks = if checkout::retained_profile(profile, path)? {
        CargoLocks::owned_build_profile(profile)?
    } else {
        CargoLocks::owned_profile(profile)?
    };
    match files::open_dir(profile, OsStr::new(".fingerprint")) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            files::open_dir(profile, OsStr::new("build")).map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    io::Error::other("unproved Cargo profile layout")
                } else {
                    error
                }
            })?;
        }
        Err(error) => return Err(error),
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
    let Some(incremental) = incremental(dir, path)? else {
        return Ok(());
    };
    let name = OsStr::new(INCREMENTAL);
    let path = path.join(name);
    if options.all_incremental {
        report.candidate(dir, name, &incremental.dir, &path, options)
    } else {
        sessions::sweep(&incremental.dir, &path, options, report)
    }
}
