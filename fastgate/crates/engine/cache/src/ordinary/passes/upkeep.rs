//! The clean-up of the marks, and of the records of what a pass counts. Losing a mark could bring
//! back a pass that it ended, so it goes only once no pass from before it answers any more, and no
//! attempt from before it lives. A record is of no use once its pass is too old to answer. The next
//! pass writes it again, so only the records of checkouts that are gone stay away.
//!
//! A clock that was wrong for a while makes a mark look older than the green that it ended, such as
//! one in the run graph. So the era ends whenever marks go. That costs every green of the graph, so
//! old marks stay until they are many.

use super::super::{MAX_AGE, Stored, read};
use super::blocks;
use super::marks::MARKS;
use super::withdraw::ERA;
use crate::maintenance::{LockMode, with_ordinary};
use crate::ordinary::{counted, not_green};
use fastgate_base::fs::{atomic, era};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use std::{fs, io};

const DAY: Duration = Duration::from_hours(24);
/// The file whose time says when the last look was.
const LAST_LOOK: &str = ".last-look";
/// No pass from before this answers. The day more is for a clock that ticks between two looks.
const NO_PASS: Duration = Duration::from_secs(MAX_AGE.as_secs() + DAY.as_secs());
/// A checkout that nobody ran a check in for so long is gone. Until then a check that is not green
/// there stays known, because a gate would pass without it.
const GONE: Duration = Duration::from_hours(365 * 24);
/// So many marks that nobody needs any more stay, each a file of some bytes.
pub(super) const MAY_STAY: usize = 4096;

/// Removes the marks and the records in the store `folder` that nobody needs, once a day.
pub(crate) fn clean(folder: &Path) -> io::Result<()> {
    let marks = folder.join(MARKS);
    let last = marks.join(LAST_LOOK);
    if !older(&last, DAY) || !marks.is_dir() {
        return Ok(());
    }
    atomic::write_unflushed(&last, b"").map_err(io::Error::other)?;
    let attempt = blocks::oldest(folder)?;
    let no_use = |path: &PathBuf| {
        older(path, NO_PASS)
            && attempt.is_none_or(|attempt| written(path).is_some_and(|at| at < attempt))
    };
    let all = fs::read_dir(&marks)?.map(|entry| Ok(entry?.path()));
    let mut old = all.collect::<io::Result<Vec<_>>>()?;
    old.retain(no_use);
    if old.len() > MAY_STAY {
        with_ordinary(&folder.join(ERA), LockMode::Exclusive, |era| {
            era::end(era)?;
            // Another run can have written one of them anew.
            let mut gone = old.iter().filter(|path| no_use(path));
            gone.try_for_each(fs::remove_file)
        })??;
    }
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        let age = match name.to_str() {
            Some(name) if counted::is_record(name) => NO_PASS,
            Some(name) if not_green::is_one(name) => GONE,
            _ => continue,
        };
        if older(&entry.path(), age) {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// Whether the file at `path`, beside the passes, is the only one that tells of a mark which still
/// ends results. An older version of fastgate writes a mark nowhere else. No clean-up for room takes
/// such a one away, because a result that it ended could answer again, such as one in the run graph.
///
/// A torn mark goes like a torn pass, which nobody can tell from it.
pub(crate) fn only_copy(path: &Path) -> bool {
    let Stored::Kept(id) = read::<String>(path) else {
        return false;
    };
    let name = path.file_name().unwrap_or_default();
    let own = path.with_file_name(MARKS).join(name);
    !matches!(read::<String>(&own), Stored::Kept(own) if own == id) && !older(path, NO_PASS)
}

/// Whether the file at `path` was last written longer ago than `age`, or is not there. One from the
/// future is not old.
fn older(path: &Path, age: Duration) -> bool {
    match fs::symlink_metadata(path).and_then(|entry| entry.modified()) {
        Ok(at) => at.elapsed().is_ok_and(|since| since > age),
        Err(why) => why.kind() == io::ErrorKind::NotFound,
    }
}

fn written(path: &Path) -> Option<SystemTime> {
    fs::symlink_metadata(path).ok()?.modified().ok()
}
