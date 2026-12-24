//! One look at the folders, and what the looks before it saw. A clock can be wrong for a while, so
//! no single reading of it makes a folder old: the look that finds one unused for long only notes
//! that, and one on a later day, which finds it unused still, lets it go.

use crate::time::{millis, unix_ms};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

pub const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// How far a cleanup goes.
#[derive(Debug, Clone, Copy)]
pub enum How {
    /// It only says what would go.
    Preview,
    Whole,
    /// It stops at this moment, and the next one does the rest.
    Until(Instant),
}

impl How {
    pub fn until(self) -> Option<Instant> {
        match self {
            Self::Until(until) => Some(until),
            _ => None,
        }
    }

    pub fn is_over(self) -> bool {
        self.until().is_some_and(|until| Instant::now() >= until)
    }
}

/// What the looks saw of each folder, by its path below the folder of them all, because a container
/// can have the home at another place.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Notes(BTreeMap<PathBuf, Note>);

/// Times in milliseconds of Unix time.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Note {
    /// The last use of the folder.
    used: u64,
    /// The first look that found it unused for too long, when the last one did too.
    old_since: Option<u64>,
}

#[derive(Debug)]
pub struct Look {
    pub how: How,
    all: PathBuf,
    now: u64,
    notes: Notes,
    /// How long a folder stays after its last use.
    kept: Duration,
    /// Whether a folder goes at the first look that finds it old.
    at_once: bool,
}

impl Look {
    /// A look at folders below `all` at the time `now`, after those that left `notes`. What nobody
    /// used for `kept` is old.
    pub fn new(all: &Path, how: How, notes: Notes, (now, kept): (u64, Duration)) -> Self {
        Self {
            how,
            all: all.to_owned(),
            now,
            notes,
            kept,
            at_once: false,
        }
    }

    /// The same look, which waits for no second one on another day: it only says what will go.
    #[must_use]
    pub fn at_once(mut self) -> Self {
        self.at_once = true;
        self
    }

    /// The notes for the next look, without those of folders that are gone. A name that is no text
    /// has none, because the file of the notes holds text only.
    pub fn into_notes(mut self) -> Notes {
        let all = &self.all;
        let stays = |dir: &Path| dir.to_str().is_some() && all.join(dir).exists();
        self.notes.0.retain(|dir, _| stays(dir));
        self.notes
    }

    /// Whether nobody used the folder at `dir` for too long, and a look on an earlier day saw the
    /// same. `used` is asked only when the last use that is known is that long ago.
    pub(super) fn is_old(
        &mut self,
        dir: &Path,
        used: impl FnOnce(&Path) -> Option<SystemTime>,
    ) -> bool {
        let is_old = |used: u64| used.saturating_add(millis(self.kept)) < self.now;
        let name = dir.strip_prefix(&self.all).unwrap_or(dir);
        let known = self.notes.0.get(name).copied();
        let used = match known {
            Some(note) if !is_old(note.used) => note.used,
            _ => match used(dir).and_then(unix_ms) {
                Some(used) => used,
                None => return false,
            },
        };
        // A note from a time that is still to come was made by a clock that was wrong.
        let since = known.filter(|note| note.used == used);
        let since = since.and_then(|note| note.old_since);
        let since = since.filter(|&at| at <= self.now).unwrap_or(self.now);
        let is_old = is_old(used);
        let old_since = is_old.then_some(since);
        (self.notes.0).insert(name.to_owned(), Note { used, old_since });
        is_old && (self.at_once || self.now - since >= DAY_MS)
    }
}
