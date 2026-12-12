//! The parts that come from the store's runs and times.

use crate::doc::{CaseLists, History, Part, ProjectStats, Timings};
use crate::read::history;

/// The history, timings and per-project parts from one read of the store.
pub(super) struct StoreParts {
    pub history: Part<History>,
    pub timings: Part<Timings>,
    /// The projects, or why the store could not be read.
    pub projects: Result<Vec<ProjectStats>, String>,
}

impl StoreParts {
    pub(super) fn of(
        store: Option<&Result<Option<history::Read>, String>>,
        cases: Part<CaseLists>,
    ) -> Self {
        let unknown = |why: String| Self {
            history: Part::Unknown { why: why.clone() },
            timings: Part::Unknown { why: why.clone() },
            projects: Err(why),
        };
        match store {
            Some(Ok(Some(read))) => Self {
                history: Part::Read(read.history.clone()),
                timings: Part::Read(Timings {
                    targets: read.targets.clone(),
                    cases,
                    read_at_ms: read.history.read_at_ms,
                }),
                projects: Ok(read.projects.clone()),
            },
            Some(Ok(None)) => {
                let why = "no runs yet: the store holds no timings".to_owned();
                Self {
                    history: Part::None { why: why.clone() },
                    timings: Part::None { why },
                    projects: Ok(Vec::new()),
                }
            }
            Some(Err(why)) => unknown(why.clone()),
            None => unknown("fastgate's home could not be found".to_owned()),
        }
    }
}
