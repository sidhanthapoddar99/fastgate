//! The kept commands, read again after a command ends, when a new day begins, and when a view asks
//! for another project's list.

use super::disks::Kept;
use crate::doc::{Commands, Listed, Part, Shared};
use crate::read::commands::{Read, read};
use crate::stored::Stored;
use fastgate_analytics::store::StoreStamp;
use fastgate_workspace::config::keys::global::RetentionSection;
use std::path::Path;
use std::time::{Duration, Instant};

/// Why the kept commands are unknown when an older fastgate wrote the store last.
pub(crate) const OLDER_STORE: &str = "an older fastgate wrote the store last, so its kept commands are read once this \
     version has recorded a command";

/// How many of the newest commands a document lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Runs {
    /// As `[retention] listed-runs` in the global config says: the live view.
    Setting,
    /// This many, whatever the config says: a one-shot document.
    Exactly(u64),
}

/// `[retention] listed-runs`, or its default when the global config could not be read.
pub(super) fn listed_runs(global: Option<&fastgate_workspace::config::load::LoadedGlobal>) -> u64 {
    global.map_or(crate::read::commands::RUNS as u64, |global| {
        u64::from(global.global.retention.listed_runs)
    })
}

/// `[retention] history-days`, or its default when the global config could not be read.
pub(super) fn keep_days(global: Option<&fastgate_workspace::config::load::LoadedGlobal>) -> u32 {
    let set = global.map(|global| global.global.retention.history_days);
    set.unwrap_or_else(|| RetentionSection::default().history_days)
}

/// The last read, and whose commands it lists.
#[derive(Default)]
pub(super) struct Reader(Option<(Stored<Read>, Listed)>);

impl Reader {
    /// Reads the store again when it is due, or at once when `listed` asks for another list.
    pub(super) fn refresh(
        &mut self,
        home: &Path,
        stamp: Option<StoreStamp>,
        (now, at_ms): (Instant, u64),
        (every, listed, keep_days): (Duration, &Listed, u32),
    ) {
        // Every age counts from today, so another day, a later one or the one a corrected clock
        // gives, is read again although no file changed.
        let today = self.kept().and_then(|read| read.today.as_ref());
        let new_day = today.is_some_and(|today| {
            i64::try_from(at_ms)
                .is_ok_and(|at_ms| !(today.starts_ms..today.ends_ms).contains(&at_ms))
        });
        let other = self.0.as_ref().is_some_and(|(_, read)| read != listed);
        let stored = self.0.as_ref().map(|(stored, _)| stored);
        if new_day || other || !Stored::stands(stored, stamp, now, every) {
            let read = Stored::read(home, stamp, now, |r| read(r, at_ms, (listed, keep_days)));
            self.0 = Some((read, listed.clone()));
        }
    }

    fn kept(&self) -> Option<&Read> {
        self.0.as_ref()?.0.read.as_ref().ok()?.as_ref()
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

    pub(super) fn part(&self) -> Part<Shared<Commands>> {
        match self.0.as_ref().map(|(stored, _)| &stored.read) {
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
