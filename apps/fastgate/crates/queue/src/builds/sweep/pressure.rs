use super::super::{Identity, tree};
use super::{
    INCREMENTAL, Options, Report, checkout_targets, files, incremental, profiles, sessions,
};
use crate::{RunId, Store, model::now_ms};
use fastgate_home::flock::FileLock;
use rustix::fd::OwnedFd;
use rustix::fs::{self, Mode, OFlags};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
};

const FILE: &str = "incremental-sweep.json";
const LOCK: &str = "incremental-sweep.lock";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Goal {
    pub floor: u64,
    pub stop: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub run: String,
    pub at_ms: u64,
    pub all_incremental: bool,
    pub removed: u64,
    pub reclaimed_bytes: u64,
}

impl Receipt {
    pub(crate) fn read(store: &Store) -> Result<Option<Self>, String> {
        crate::store::read_small(&store.shared_root().join(FILE))
            .map_err(|error| error.cause)
            .and_then(|data| {
                data.map(|bytes| serde_json::from_slice(&bytes).map_err(|error| error.to_string()))
                    .transpose()
            })
    }
}

pub(crate) fn run(store: &Store, id: &RunId, checkout: &Path, goals: &BTreeMap<u64, Goal>) {
    let _lock = match try_lock(store) {
        Ok(lock) => lock,
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => return,
        Err(error) => {
            eprintln!("fastgate: run {id}: Cargo incremental sweep lock: {error}");
            return;
        }
    };
    let report = sweep(checkout, goals, &free);
    for skipped in report.skipped.iter().filter(|row| row.access_denied) {
        eprintln!(
            "fastgate: run {id}: Cargo incremental sweep skipped {}: {}",
            skipped.path.display(),
            skipped.reason
        );
    }
    if report.removed == 0 {
        return;
    }
    eprintln!(
        "fastgate: run {id}: Cargo incremental sweep removed {} idle profiles with {} in estimated reclaimable blocks",
        report.removed,
        crate::bytes(report.reclaimed_bytes),
    );
    let record = Receipt {
        run: id.to_string(),
        at_ms: now_ms(),
        all_incremental: true,
        removed: report.removed,
        reclaimed_bytes: report.reclaimed_bytes,
    };
    if let Ok(data) = serde_json::to_vec(&record)
        && let Err(fault) = fastgate_home::atomic::write(&store.shared_root().join(FILE), &data)
    {
        eprintln!("fastgate: run {id}: Cargo incremental sweep receipt: {fault}");
    }
}

pub(super) fn try_lock(store: &Store) -> io::Result<FileLock> {
    store
        .check_pinned()
        .map_err(|error| io::Error::other(error.cause))?;
    let root = files::root(store.shared_root())?;
    let file = fs::openat(
        &root,
        LOCK,
        OFlags::CREATE | OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::RUSR | Mode::WUSR,
    )?;
    let expected = tree::identity(&fs::fstat(&file)?);
    tree::lock_opened_owned(file, &root, OsStr::new(LOCK), expected)
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Candidate {
    last_built: u64,
    target: PathBuf,
    profile: PathBuf,
    device: u64,
    inode: u64,
}

pub(super) fn sweep(
    checkout: &Path,
    goals: &BTreeMap<u64, Goal>,
    available: &impl Fn(&OwnedFd) -> io::Result<u64>,
) -> Report {
    let mut report = Report {
        applied: true,
        all_incremental: true,
        ..Report::default()
    };
    let mut candidates = collect(checkout, goals, &mut report);
    candidates.sort_unstable();
    let mut started = BTreeSet::new();
    let mut finished = BTreeSet::new();
    for candidate in candidates {
        if finished.contains(&candidate.device) {
            continue;
        }
        let Some(goal) = goals.get(&candidate.device) else {
            continue;
        };
        let threshold = if started.contains(&candidate.device) {
            goal.stop
        } else {
            goal.floor
        };
        match candidate.apply(threshold, available, &mut report) {
            Ok(Action::Removed) => {
                started.insert(candidate.device);
            }
            Ok(Action::Enough) => {
                finished.insert(candidate.device);
            }
            Ok(Action::Changed) => {}
            Err(error) => report.skip(&candidate.profile, error),
        }
    }
    report
}

fn collect(checkout: &Path, goals: &BTreeMap<u64, Goal>, report: &mut Report) -> Vec<Candidate> {
    let mut candidates = Vec::new();
    for target in checkout_targets(checkout, report) {
        let mut scan = || -> io::Result<()> {
            let root = files::target(&target)?;
            let device = fs::fstat(&root)?.st_dev;
            if !goals.contains_key(&device) {
                return Ok(());
            }
            profiles(&root, &target, report, true, &mut |profile, path, _| {
                let stat = fs::fstat(profile)?;
                if stat.st_dev != device {
                    return Err(io::Error::other(
                        "the Cargo profile is on another filesystem",
                    ));
                }
                if let Some(held) = incremental(profile, path)?
                    && let Some(last_built) =
                        sessions::last_built(&held.dir, &path.join(INCREMENTAL))?
                {
                    candidates.push(Candidate {
                        last_built,
                        target: target.clone(),
                        profile: path.to_owned(),
                        device: stat.st_dev,
                        inode: stat.st_ino,
                    });
                }
                Ok(())
            })
        };
        if let Err(error) = scan() {
            report.skip(&target, error);
        }
    }
    candidates
}

enum Action {
    Removed,
    Enough,
    Changed,
}

impl Candidate {
    fn apply(
        &self,
        threshold: u64,
        available: &impl Fn(&OwnedFd) -> io::Result<u64>,
        report: &mut Report,
    ) -> io::Result<Action> {
        let dir = self.open_profile()?;
        if available(&dir)? >= threshold {
            return Ok(Action::Enough);
        }
        let Some(held) = incremental(&dir, &self.profile)? else {
            return Ok(Action::Changed);
        };
        if available(&dir)? >= threshold {
            return Ok(Action::Enough);
        }
        let path = self.profile.join(INCREMENTAL);
        if sessions::last_built(&held.dir, &path)? != Some(self.last_built) {
            return Ok(Action::Changed);
        }
        let options = Options {
            apply: true,
            all_incremental: true,
        };
        report.candidate(&dir, OsStr::new(INCREMENTAL), &held.dir, &path, options)?;
        Ok(Action::Removed)
    }

    fn open_profile(&self) -> io::Result<OwnedFd> {
        let root = files::target(&self.target)?;
        let relative = self
            .profile
            .strip_prefix(&self.target)
            .map_err(io::Error::other)?;
        let dir = relative
            .iter()
            .try_fold(root, |dir, name| files::open_dir(&dir, name))?;
        if tree::identity(&fs::fstat(&dir)?)
            != (Identity {
                dev: self.device,
                ino: self.inode,
            })
        {
            return Err(rustix::io::Errno::STALE.into());
        }
        Ok(dir)
    }
}

fn free(dir: &OwnedFd) -> io::Result<u64> {
    let stat = fs::fstatvfs(dir)?;
    stat.f_bavail
        .checked_mul(stat.f_frsize)
        .ok_or_else(|| io::Error::other("free bytes overflowed"))
}
