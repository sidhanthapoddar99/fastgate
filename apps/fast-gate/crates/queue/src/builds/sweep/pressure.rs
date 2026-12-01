use super::super::{Identity, tree};
use super::{
    INCREMENTAL, Options, Report, checkout_targets, files, incremental, profiles, sessions,
};
use crate::{RunId, Store, model::now_ms};
use rustix::fd::OwnedFd;
use rustix::fs;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
};

const FILE: &str = "incremental-sweep.json";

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
    let report = sweep(checkout, goals, &free);
    if report.removed == 0 {
        return;
    }
    eprintln!(
        "fast-gate: run {id}: Cargo incremental sweep removed {} idle profiles with {} in estimated reclaimable blocks",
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
        && let Err(fault) = fast_gate_home::atomic::write(&store.shared_root().join(FILE), &data)
    {
        eprintln!("fast-gate: run {id}: Cargo incremental sweep receipt: {fault}");
    }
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
        let goal = goals[&candidate.device];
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
    for target in checkout_targets(checkout) {
        let mut scan = || -> io::Result<()> {
            let root = files::target(&target)?;
            if !goals.contains_key(&fs::fstat(&root)?.st_dev) {
                return Ok(());
            }
            profiles(&root, &target, report, true, &mut |profile, path, _| {
                let stat = fs::fstat(profile)?;
                if let Some(held) = incremental(profile)?
                    && let Some(last_built) = sessions::last_built(&held.dir)?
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
        let root = files::target(&self.target)?;
        let relative = self
            .profile
            .strip_prefix(&self.target)
            .map_err(io::Error::other)?;
        let dir = files::open_dir(&root, relative.as_os_str())?;
        if tree::identity(&fs::fstat(&dir)?)
            != (Identity {
                dev: self.device,
                ino: self.inode,
            })
        {
            return Ok(Action::Changed);
        }
        let Some(held) = incremental(&dir)? else {
            return Ok(Action::Changed);
        };
        if available(&dir)? >= threshold {
            return Ok(Action::Enough);
        }
        if sessions::last_built(&held.dir)? != Some(self.last_built) {
            return Ok(Action::Changed);
        }
        let options = Options {
            apply: true,
            all_incremental: true,
        };
        report.candidate(&dir, OsStr::new(INCREMENTAL), &held.dir, options)?;
        Ok(Action::Removed)
    }
}

fn free(dir: &OwnedFd) -> io::Result<u64> {
    let stat = fs::fstatvfs(dir)?;
    stat.f_bavail
        .checked_mul(stat.f_frsize)
        .ok_or_else(|| io::Error::other("free bytes overflowed"))
}
