//! The window of the list of runs a live view asks for: read at once when the ask changes, and
//! again when the store changes while the view shows it.

use super::commands::OLDER_STORE;
use crate::doc::{NOT_READ, Part, RunWindow, RunsAnchor, RunsAsk, RunsBy, Shared};
use crate::read::commands::run;
use crate::stored::Stored;
use fastgate_analytics::commands::{self as kept, Anchor, By, Find, WindowAsk};
use fastgate_analytics::store::StoreStamp;
use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Reader {
    ask: Option<RunsAsk>,
    /// The last read and the ask it answers. `Ok(None)` in it is a store with no commands yet.
    stored: Option<(Stored<Option<Shared<RunWindow>>>, RunsAsk)>,
}

impl Reader {
    /// What the view asks for; `None` while it shows no list of runs.
    pub(super) fn want(&mut self, ask: Option<RunsAsk>) {
        self.ask = ask;
    }

    /// Reads the window again when the ask changed, or when the store changed and `every` passed.
    pub(super) fn refresh(
        &mut self,
        home: &Path,
        stamp: Option<StoreStamp>,
        (now, at_ms): (Instant, u64),
        every: Duration,
    ) {
        let Some(ask) = &self.ask else {
            self.stored = None;
            return;
        };
        let same = self.stored.as_ref().is_some_and(|(_, asked)| asked == ask);
        if same && Stored::stands(self.stored.as_ref().map(|s| &s.0), stamp, now, every) {
            return;
        }
        let at_ms = i64::try_from(at_ms).unwrap_or(i64::MAX);
        let store_ask = store_ask(ask);
        let read = Stored::read(home, stamp, now, |r| {
            let read = kept::window(r, at_ms, &store_ask)?;
            Ok(read.map(|w| Shared::from(window(ask, &w))))
        });
        self.stored = Some((read, ask.clone()));
    }

    /// The window as last read, or why there is none. `None` while none is asked.
    pub(super) fn part(&self) -> Option<Part<Shared<RunWindow>>> {
        self.ask.as_ref()?;
        Some(match self.stored.as_ref() {
            Some((stored, _)) => match &stored.read {
                Ok(Some(Some(window))) => Part::Read(window.clone()),
                Ok(Some(None)) => Part::Unknown {
                    why: OLDER_STORE.into(),
                },
                Ok(None) => Part::None {
                    why: "no runs yet: the store holds no commands".into(),
                },
                Err(why) => Part::Unknown { why: why.clone() },
            },
            None => Part::None {
                why: NOT_READ.into(),
            },
        })
    }
}

fn window(asked: &RunsAsk, w: &kept::Window) -> RunWindow {
    RunWindow {
        asked: asked.clone(),
        total: w.total,
        all: w.all,
        offset: w.offset,
        runs: w.runs.iter().map(run).collect(),
    }
}

fn store_ask(ask: &RunsAsk) -> WindowAsk {
    WindowAsk {
        project: ask.project.clone(),
        since_ms: ask.since_ms,
        by: match ask.by {
            RunsBy::Started => By::Started,
            RunsBy::Project => By::Project,
            RunsBy::Whole => By::Whole,
            RunsBy::Wrote => By::Wrote,
        },
        largest_first: ask.largest_first,
        find: ask
            .find
            .iter()
            .map(|(word, worktrees)| Find {
                word: word.clone(),
                worktrees: worktrees.clone(),
            })
            .collect(),
        anchor: match &ask.anchor {
            RunsAnchor::Top => Anchor::Top,
            RunsAnchor::Bottom => Anchor::Bottom,
            RunsAnchor::Run(id) => Anchor::Run(id.clone()),
        },
        around: ask.around,
        narrowed: ask.narrowed,
        without: ask.without.clone(),
    }
}
