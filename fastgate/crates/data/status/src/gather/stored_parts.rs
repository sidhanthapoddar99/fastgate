//! The parts that come from the store's runs and times.

use crate::doc::{CaseLists, HISTORY_NOT_SHOWN, History, Part, ProjectStats, Shared, Timings};
use crate::read::history;

/// The history, timings and per-project parts from one read of the store.
pub(super) struct StoreParts {
    pub history: Part<History>,
    pub timings: Part<Timings>,
    /// The projects, which only a one-shot document lists, or why the store could not be read.
    pub projects: Result<Option<Vec<ProjectStats>>, String>,
}

impl StoreParts {
    /// `whole`: a one-shot document, which lists what no page of a live view shows.
    pub(super) fn of(
        store: Option<&Result<Option<history::Read>, String>>,
        cases: Part<Shared<CaseLists>>,
        whole: bool,
    ) -> Self {
        match store {
            Some(Ok(Some(read))) => Self::read(read, cases),
            Some(Ok(None)) => {
                let why = "no runs yet: the store holds no timings".to_owned();
                Self {
                    history: Part::None { why: why.clone() },
                    timings: Part::None { why },
                    projects: Ok(whole.then(Vec::new)),
                }
            }
            Some(Err(why)) => Self::unknown(why),
            None => Self::unknown("fastgate's home could not be found"),
        }
    }

    fn read(read: &history::Read, cases: Part<Shared<CaseLists>>) -> Self {
        let listed = read.listed.as_ref();
        Self {
            history: listed.map_or_else(
                || Part::None {
                    why: HISTORY_NOT_SHOWN.into(),
                },
                |listed| Part::Read(listed.history.clone()),
            ),
            timings: Part::Read(Timings {
                targets: listed.map(|_| read.targets.clone()),
                cases,
                read_at_ms: read.read_at_ms,
            }),
            projects: Ok(listed.map(|listed| listed.projects.clone())),
        }
    }

    fn unknown(why: &str) -> Self {
        Self {
            history: Part::Unknown { why: why.into() },
            timings: Part::Unknown { why: why.into() },
            projects: Err(why.into()),
        }
    }
}
