//! The lists of runs a live view asks for beside the newest of every project: read at once when the
//! ask changes, and again when the store changes while the view shows them.

use super::commands::OLDER_STORE;
use crate::doc::{NOT_READ, Part, RunList, RunsFrom, Shared};
use crate::read::commands::as_listed;
use crate::stored::Stored;
use fastgate_analytics::commands::{self as kept, Listing};
use fastgate_analytics::store::StoreStamp;
use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Reader {
    from: Option<RunsFrom>,
    /// The last read and whose runs it holds. It stays while no list is asked for, so a view that
    /// comes back has it at once. `Ok(None)` in it is a store with no commands yet.
    stored: Option<(Stored<Option<Shared<RunList>>>, RunsFrom)>,
}

impl Reader {
    /// Whose runs the view shows; `None` while it shows none of this list.
    pub(super) fn want(&mut self, from: Option<RunsFrom>) {
        self.from = from;
    }

    /// Forgets the last read, so a wanted list is read at the next tick.
    pub(super) fn forget(&mut self) {
        self.stored = None;
    }

    /// Reads the list when another one is asked for, or when the store changed and `every` passed.
    pub(super) fn refresh(
        &mut self,
        home: &Path,
        stamp: Option<StoreStamp>,
        (now, at_ms): (Instant, u64),
        every: Duration,
    ) {
        let Some(from) = &self.from else {
            return;
        };
        let kept = self.stored.as_ref().filter(|(_, read)| read == from);
        if Stored::stands(kept.map(|(stored, _)| stored), stamp, now, every) {
            return;
        }
        let at_ms = i64::try_from(at_ms).unwrap_or(i64::MAX);
        let read = Stored::read(home, stamp, now, |r| {
            let runs = match from {
                RunsFrom::Project { project, limit } => {
                    let listing = Listing {
                        project: Some(project),
                        without: &[],
                        limit: usize::try_from(*limit).unwrap_or(usize::MAX),
                    };
                    kept::newest(r, at_ms, listing)?
                }
                RunsFrom::Checkouts { without } => kept::newest_of_checkouts(r, at_ms, without)?,
            };
            Ok(runs.map(|runs| {
                Shared::from(RunList {
                    from: from.clone(),
                    runs: as_listed(&runs),
                })
            }))
        });
        self.stored = Some((read, from.clone()));
    }

    /// The list as last read, or why there is none. `None` before one was asked for.
    pub(super) fn part(&self) -> Option<Part<Shared<RunList>>> {
        let Some((stored, _)) = &self.stored else {
            return self.from.as_ref().map(|_| Part::None {
                why: NOT_READ.into(),
            });
        };
        Some(match &stored.read {
            Ok(Some(Some(list))) => Part::Read(list.clone()),
            Ok(Some(None)) => Part::Unknown {
                why: OLDER_STORE.into(),
            },
            Ok(None) => Part::None {
                why: "no runs yet: the store holds no commands".into(),
            },
            Err(why) => Part::Unknown { why: why.clone() },
        })
    }
}
