//! The clean-up of the marks, and of the records of what a pass counts. Losing a mark could bring
//! back a pass that it ended, so it goes only once no pass from before it answers any more, and no
//! attempt from before it lives. A record is of no use once its pass is too old to answer. The next
//! pass writes it again, so only the records of checkouts that are gone stay away.

use super::super::MAX_AGE;
use super::blocks;
use super::marks::MARKS;
use crate::ordinary::counted;
use fastgate_base::fs::atomic;
use std::path::Path;
use std::time::{Duration, SystemTime};
use std::{fs, io};

const DAY: Duration = Duration::from_hours(24);
/// The file whose time says when the last look was.
const LAST_LOOK: &str = ".last-look";
/// No pass from before this answers. The day more is for a clock that ticks between two looks.
const NO_PASS: Duration = Duration::from_secs(MAX_AGE.as_secs() + DAY.as_secs());

/// Removes the marks and the records in the store `folder` that nobody needs, once a day.
pub(crate) fn clean(folder: &Path) -> io::Result<()> {
    let marks = folder.join(MARKS);
    let last = marks.join(LAST_LOOK);
    if !older(&last, DAY) || !marks.is_dir() {
        return Ok(());
    }
    atomic::write_unflushed(&last, b"").map_err(io::Error::other)?;
    let attempt = blocks::oldest(folder)?;
    for entry in fs::read_dir(&marks)? {
        let path = entry?.path();
        let old = older(&path, NO_PASS);
        if old && attempt.is_none_or(|attempt| written(&path).is_some_and(|at| at < attempt)) {
            fs::remove_file(path)?;
        }
    }
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_name().to_str().is_some_and(counted::is_record)
            && older(&entry.path(), NO_PASS)
        {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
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
