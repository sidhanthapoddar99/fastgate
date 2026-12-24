//! The clean-up of the passes by their age. Their room has a limit of its own.

use super::super::{MAX_AGE, Results, read};
use super::record::Receipt;
use crate::maintenance::automatic::{self, NAMES};
use crate::maintenance::{LockMode, with_ordinary};
use fastgate_base::fs::inspect::Identity;
use fastgate_base::fs::upkeep::How;
use fastgate_store::{Home, ProjectId};
use std::cmp::Reverse;
use std::collections::HashSet;
use std::ffi::OsString;
use std::path::Path;
use std::time::{Duration, SystemTime};
use std::{fs, io};

/// What the clean-up took, or would take.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Aged {
    pub bytes: u64,
    /// Whether the time was over before it came to its end.
    pub unfinished: bool,
}

impl Aged {
    /// How old a pass can be and still answer.
    pub const ANSWERS: Duration = MAX_AGE;
}

impl Results {
    /// Removes the passes of `project` that are older than `keep`, as far as `how` says. The newest
    /// of those of each target stays until it is too old to answer, and so does every mark that ends
    /// passes.
    pub fn clear_aged(
        home: &Home,
        project: &ProjectId,
        keep: Duration,
        how: How,
    ) -> io::Result<Aged> {
        match Self::existing_folder(home, project) {
            Ok(folder) => clear(&folder, keep, how),
            Err(_) => Ok(Aged::default()),
        }
    }
}

/// Removes the passes in the store `folder` that are older than `keep`, as far as `how` says.
///
/// The newest of those of each target stays for as long as it can answer, because a worktree that
/// somebody comes back to can have used it last. A mark lies under such a name too, and none goes
/// here. A list of cases is as young as the newest pass that needs it, so it goes when none of them
/// can answer.
fn clear(folder: &Path, keep: Duration, how: How) -> io::Result<Aged> {
    let now = SystemTime::now();
    let (mut aged, mut targets) = (Aged::default(), HashSet::new());
    for (Reverse(at), name, id) in older(folder, now, keep)? {
        if how.is_over() {
            aged.unfinished = true;
            break;
        }
        let path = folder.join(&name);
        let answers = !is_older(at, now, MAX_AGE);
        let goes = match name.to_str().is_some_and(|name| name.starts_with(NAMES)) {
            true => !answers,
            false => read::<Receipt>(&path)
                .hint()
                .is_some_and(|pass| !answers || !targets.insert(pass.verdict.target)),
        };
        if !goes {
            continue;
        }
        let gone = match how {
            How::Preview => true,
            _ => match remove(&path, &id) {
                // A run looks for a pass, and none waits for a clean-up.
                Err(why) if why.kind() == io::ErrorKind::WouldBlock => {
                    aged.unfinished = true;
                    break;
                }
                gone => gone?,
            },
        };
        if gone {
            aged.bytes += id.size();
        }
    }
    Ok(aged)
}

type Old = (Reverse<SystemTime>, OsString, Identity);

/// The passes and lists of cases that were written before `keep`, the newest first.
fn older(folder: &Path, now: SystemTime, keep: Duration) -> io::Result<Vec<Old>> {
    let mut old = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if !entry.file_name().to_str().is_some_and(automatic::counts) {
            continue;
        }
        // One that another clean-up took meanwhile has no time.
        let at = entry.metadata().and_then(|entry| entry.modified());
        let at = at.ok().filter(|at| is_older(*at, now, keep));
        if let Some((at, id)) = at.zip(Identity::of_plain_file(&entry.path())) {
            old.push((Reverse(at), entry.file_name(), id));
        }
    }
    old.sort_unstable_by(|(a, x, _), (b, y, _)| (a, x).cmp(&(b, y)));
    Ok(old)
}

/// Whether `at` is longer ago than `age`. A time that is still to come is not.
fn is_older(at: SystemTime, now: SystemTime, age: Duration) -> bool {
    now.duration_since(at).is_ok_and(|since| since > age)
}

/// Removes the pass at `path` while no lookup reads it, unless another run made it anew.
fn remove(path: &Path, id: &Identity) -> io::Result<bool> {
    with_ordinary(path, LockMode::TryExclusive, |path| {
        if Identity::of_plain_file(path).as_ref() != Some(id) {
            return Ok(false);
        }
        fs::remove_file(path)?;
        let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        automatic::removed(folder, id.size());
        Ok(true)
    })?
}
