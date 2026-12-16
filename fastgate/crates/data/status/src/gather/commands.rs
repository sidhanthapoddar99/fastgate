//! The kept commands, read again after a command ends and when a new day begins.

use super::disks::Kept;
use crate::doc::{Commands, Part};
use crate::read::commands::{Read, read};
use crate::stored::Stored;
use fastgate_analytics::store::StoreStamp;
use std::path::Path;
use std::time::{Duration, Instant};

/// Why the kept commands are unknown when an older fastgate wrote the store last.
pub(crate) const OLDER_STORE: &str = "an older fastgate wrote the store last, so its kept commands are read once this \
     version has recorded a command";

#[derive(Default)]
pub(super) struct Reader(Option<Stored<Read>>);

impl Reader {
    /// Reads the store again when it is due.
    pub(super) fn refresh(
        &mut self,
        home: &Path,
        stamp: Option<StoreStamp>,
        (now, at_ms): (Instant, u64),
        every: Duration,
    ) {
        // Every age counts from today, so another day, a later one or the one a corrected clock
        // gives, is read again although no file changed.
        let today = self.kept().and_then(|read| read.today.as_ref());
        let new_day = today.is_some_and(|today| {
            i64::try_from(at_ms)
                .is_ok_and(|at_ms| !(today.starts_ms..today.ends_ms).contains(&at_ms))
        });
        if new_day || !Stored::stands(self.0.as_ref(), stamp, now, every) {
            self.0 = Some(Stored::read(home, stamp, now, |r| read(r, at_ms)));
        }
    }

    fn kept(&self) -> Option<&Read> {
        self.0.as_ref()?.read.as_ref().ok()?.as_ref()
    }

    /// When the oldest kept command started.
    pub(super) fn oldest_ms(&self) -> Option<i64> {
        self.kept()?.commands.as_ref()?.oldest_ms
    }

    pub(super) fn disks(&self) -> Kept<'_> {
        self.kept().map_or_else(Kept::default, |read| Kept {
            days: &read.disks,
            last: &read.disk_last,
            today: read.today.as_ref(),
        })
    }

    pub(super) fn part(&self) -> Part<Commands> {
        match self.0.as_ref().map(|stored| &stored.read) {
            Some(Ok(Some(Read {
                commands: Some(commands),
                ..
            }))) => Part::Read(commands.clone()),
            Some(Ok(Some(Read { commands: None, .. }))) => Part::Unknown {
                why: OLDER_STORE.into(),
            },
            Some(Ok(None)) => Part::None {
                why: "no runs yet: the store holds no commands".into(),
            },
            Some(Err(why)) => Part::Unknown { why: why.clone() },
            None => Part::Unknown {
                why: "fastgate's home could not be found".into(),
            },
        }
    }
}
