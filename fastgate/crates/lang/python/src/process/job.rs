//! The job file of one pytest process, as `run.py` and its plugin read it.

use fastgate_run::CaseId;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Which tests one process runs. With no list at all it runs everything, as plain pytest does.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Job {
    /// The files it runs. With `None` it takes every file that is not in `others`, so a file that
    /// nobody listed still runs.
    pub mine: Option<Vec<String>>,
    pub others: Vec<String>,
    /// It stops after the last of these files, when there are any.
    pub until: Vec<String>,
    /// It may be told while it runs where to end.
    pub stops: bool,
    /// Whether `cases` are what a person asked for, so that one which is not there is no fault.
    pub exact_filter: bool,
    /// The only cases to run, each by its whole ID.
    pub cases: Option<Vec<String>>,
    /// The texts of which a case's name must hold one.
    pub holds: Option<Vec<String>>,
    /// Its place among the processes beside it, and their number.
    pub worker: Option<(usize, usize)>,
    /// The file that says how many steps each test file stands from the change, once the scan has
    /// said it. The process starts the nearest files first. Only a group gets one, because one
    /// process alone keeps the project's own order, which proves a failure where it stands.
    pub near: Option<PathBuf>,
}

impl Job {
    /// One process for `files` alone.
    pub(crate) fn only(files: Vec<String>) -> Self {
        Self {
            mine: Some(files),
            ..Self::default()
        }
    }

    /// `cap` is how long one case may take before its process ends itself. `ends` is the file that
    /// will tell it where to end, and `left_out` names the cases that it only reports.
    pub(super) fn text(
        &self,
        root: &Path,
        cap: Option<Duration>,
        run: &str,
        batch: Option<(u32, &[String])>,
        (ends, left_out): (Option<&Path>, &[CaseId]),
    ) -> String {
        let worker = self.worker.map(|(index, count)| {
            json!({"workerid": format!("gw{index}"), "workercount": count, "testrunuid": run})
        });
        json!({
            "root": root, "cap": cap.map(|cap| cap.as_secs_f64()), "worker": worker,
            "mine": self.mine, "others": self.others, "until": self.until,
            "ends": ends, "near": self.near,
            "skip": left_out.iter().map(|id| &id.0).collect::<Vec<_>>(),
            "exact_filter":self.exact_filter,"batch":batch,
            "cases": self.cases, "holds": self.holds,
        })
        .to_string()
    }

    /// The names that pytest-xdist gives a worker. A project reads them to give each process a
    /// database or a port of its own.
    pub(super) fn variables(&self, run: &str) -> Vec<(String, String)> {
        let names = self.worker.map(|(index, count)| {
            [
                ("PYTEST_XDIST_WORKER", format!("gw{index}")),
                ("PYTEST_XDIST_WORKER_COUNT", count.to_string()),
                ("PYTEST_XDIST_TESTRUNUID", run.to_owned()),
            ]
        });
        let names = names.into_iter().flatten();
        names
            .map(|(name, value)| (name.to_owned(), value))
            .collect()
    }

    /// Whether `file` is one of its own.
    pub(crate) fn takes(&self, file: &str) -> bool {
        let holds = |files: &Vec<String>| files.iter().any(|name| name == file);
        self.mine
            .as_ref()
            .map_or_else(|| !holds(&self.others), holds)
    }

    /// The same process again without the files in `done`, or `None` when it has no other.
    pub(crate) fn without(&self, done: &[String]) -> Option<Self> {
        let mut next = self.clone();
        match &mut next.mine {
            Some(mine) => mine.retain(|file| !done.contains(file)),
            None => next.others.extend_from_slice(done),
        }
        next.mine
            .as_ref()
            .is_none_or(|mine| !mine.is_empty())
            .then_some(next)
    }
}
