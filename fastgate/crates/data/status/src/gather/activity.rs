//! The kept commands added up, read only while a view asks, on a clock of their own.

use crate::doc::{ACTIVITY_NOT_ASKED, Activity, NOT_READ, Part, Shared};
use crate::read::activity::{Read, read};
use crate::stored::Stored;
use fastgate_analytics::store::StoreStamp;
use std::path::Path;
use std::time::{Duration, Instant};

/// The activity is read again no sooner than this after the store's files change. One read adds up
/// every kept command and its targets: about 0.15 s of CPU with 50,000 commands of three targets
/// each, so a view showing it stays near 0.5% of a core while runs land every few seconds.
const ACTIVITY_EVERY: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(super) struct Reader {
    wanted: bool,
    /// The last read. `Ok(None)` in it is a store with no commands yet.
    stored: Option<Stored<Option<Read>>>,
}

impl Reader {
    /// Whether it is read: a view asks while it shows it. The last read stays in the document.
    pub(super) fn want(&mut self, wanted: bool) {
        self.wanted = wanted;
    }

    /// Forgets the last read, so a wanted activity is read at the next tick.
    pub(super) fn forget(&mut self) {
        self.stored = None;
    }

    /// Reads the store again when it is wanted and due. Every age counts from today, so another
    /// day is read again although no file changed, and so is another number of days to keep.
    pub(super) fn refresh(
        &mut self,
        home: &Path,
        stamp: Option<StoreStamp>,
        (now, at_ms): (Instant, u64),
        keep_days: u32,
    ) {
        if !self.wanted {
            return;
        }
        let today = self.kept().map(|read| &read.today);
        let new_day = today.is_some_and(|today| {
            i64::try_from(at_ms)
                .is_ok_and(|at_ms| !(today.starts_ms..today.ends_ms).contains(&at_ms))
        });
        let other = (self.kept()).is_some_and(|read| read.activity.keep_days != keep_days);
        if new_day || other || !Stored::stands(self.stored.as_ref(), stamp, now, ACTIVITY_EVERY) {
            let read = Stored::read(home, stamp, now, |r| read(r, at_ms, keep_days));
            self.stored = Some(read);
        }
    }

    fn kept(&self) -> Option<&Read> {
        self.stored.as_ref()?.read.as_ref().ok()?.as_ref()?.as_ref()
    }

    /// The activity as last read, or why there is none.
    pub(super) fn part(&self) -> Part<Shared<Activity>> {
        match self.stored.as_ref().map(|s| &s.read) {
            Some(Ok(Some(Some(read)))) => Part::Read(read.activity.clone()),
            Some(Ok(Some(None))) => Part::Unknown {
                why: super::commands::OLDER_STORE.into(),
            },
            Some(Ok(None)) => Part::None {
                why: "no runs yet: the store holds no commands".into(),
            },
            Some(Err(why)) => Part::Unknown { why: why.clone() },
            None if self.wanted => Part::None {
                why: NOT_READ.into(),
            },
            None => Part::None {
                why: ACTIVITY_NOT_ASKED.into(),
            },
        }
    }
}
