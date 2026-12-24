//! The clean-up of the marks. Losing one could bring back a pass that it ended, so a mark goes only
//! once no pass from before it answers any more, and no attempt from before it lives.

use super::super::MAX_AGE;
use super::blocks;
use super::marks::MARKS;
use fastgate_base::fs::atomic;
use std::path::Path;
use std::time::{Duration, SystemTime};
use std::{fs, io};

const DAY: Duration = Duration::from_hours(24);
/// The file whose time says when the last look was.
const LAST_LOOK: &str = ".last-look";

/// Removes the marks in the store `folder` that nobody needs, once a day.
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
        // A day more than a pass, so no clock that ticks between the two looks counts.
        let old = older(&path, MAX_AGE + DAY);
        if old && attempt.is_none_or(|attempt| written(&path).is_some_and(|at| at < attempt)) {
            fs::remove_file(path)?;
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
