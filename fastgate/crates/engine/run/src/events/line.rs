//! The records of the stream, one per line.

use crate::{CaseId, CaseResult, Reported};
use serde::Deserialize;
use std::time::Duration;

/// One line. Every path is relative to the root with `/` on every system, unless it lies outside.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum Event {
    Start(Start),
    /// A case started. Jest reports none.
    Begin(CaseKey),
    /// What runs now. It needs no end: the next one of its file replaces it. Only Jest reports
    /// these.
    Now(Now),
    Case(Case),
    File(FileEnd),
    /// A session fixture was set up, for the file that asked for it first.
    Fixture {
        name: String,
        file: Option<String>,
        ms: f64,
    },
    /// What one part of the setup took, all its `times` together. The tool names the largest ones.
    Setup {
        name: String,
        ms: f64,
        times: u32,
    },
    /// A local plugin at the time the test tool registered it.
    Plugin {
        path: String,
        digest: String,
    },
    /// Project modules first loaded while `file` was collected or ran, or outside any file.
    Modules {
        file: Option<String>,
        paths: Vec<String>,
    },
    /// Why the project's own settings need all its tests in one process.
    Alone {
        why: String,
    },
    /// After how many failures the project's own settings end a run. The tool leaves it to fastgate.
    Stops {
        after: u32,
    },
    /// The files of the process in the order in which it runs them, each of them in one piece.
    Order {
        files: Vec<String>,
    },
    /// Cases of one file that fastgate told the tool to leave out while it ran.
    Unrun {
        file: String,
        names: Vec<String>,
    },
    /// An error that belongs to no case, such as a crash in the tool or an unhandled rejection.
    Fault {
        message: String,
    },
    End(End),
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Start {
    pub(super) v: u32,
    pub tool: String,
    pub version: String,
    pub root: String,
}

/// What names one case. Two cases of a file with one name are told apart by `#2`, `#3`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
pub struct CaseKey {
    pub file: String,
    /// The tool's own project, when one run holds several and a file can be in two.
    pub project: Option<String>,
    /// Absent when the result belongs to the whole file, such as a failed import.
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Now {
    #[serde(flatten)]
    pub key: CaseKey,
    /// It runs in the tool's own process, whose crash would leave no other word of it.
    #[serde(default)]
    pub own: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Passed,
    Failed,
    Skipped,
    /// The case failed and was marked to fail.
    Xfailed,
    /// The case was marked to fail, passed, and the project allows that.
    Xpassed,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Case {
    #[serde(flatten)]
    pub key: CaseKey,
    pub outcome: Outcome,
    pub ms: Option<f64>,
    /// How much of `ms` was not the test itself but its setup and teardown. Only pytest says it.
    pub setup_ms: Option<f64>,
    /// How often the case ran. Absent when the tool cannot prove it.
    pub attempts: Option<u32>,
    pub message: Option<String>,
    /// What a failed case printed, cut at the reporter's limit.
    #[serde(default)]
    pub output: String,
    /// How many bytes of the output were cut.
    #[serde(default)]
    pub dropped: usize,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct FileEnd {
    pub file: String,
    pub project: Option<String>,
    /// The file's wall time: loading it and running its cases with their setup.
    pub ms: f64,
    /// How much of `ms` was none of its cases: loading the file, its environment and its hooks.
    /// Vitest and Jest say it.
    pub setup_ms: Option<f64>,
    /// Every planned case of the file ended.
    pub finished: bool,
    /// The session fixtures its cases use.
    #[serde(default)]
    pub fixtures: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct End {
    pub(super) lines: u64,
    /// Planned cases, or files when the tool knows no more, that did not run.
    pub left: u64,
}

impl CaseKey {
    /// The file, and the project that runs it.
    pub(super) fn place(&self) -> (String, Option<String>) {
        (self.file.clone(), self.project.clone())
    }

    /// The case's ID in fastgate: its file, a space, its project when it has one, and its name.
    /// A result of the whole file has the file's name alone.
    pub fn id(&self) -> CaseId {
        let mut id = self.file.clone();
        if let Some(project) = &self.project {
            id.push_str(&format!(" |{project}|"));
        }
        if let Some(name) = &self.name {
            id.push(' ');
            id.push_str(name);
        }
        CaseId(id)
    }
}

impl Case {
    /// A case that failed as it was marked to counts as skipped, as in pytest's own report.
    pub fn result(self) -> CaseResult {
        let reported = match self.outcome {
            Outcome::Passed | Outcome::Xpassed => Reported::Passed,
            Outcome::Failed => Reported::Failed,
            Outcome::Skipped | Outcome::Xfailed => Reported::Skipped,
        };
        let took = self.ms.and_then(time);
        let mut result = CaseResult::new(self.key.id(), reported, took);
        result.retries = self.attempts.map(|n| n as usize - 1);
        result.retry_count_unknown = self.attempts.is_none();
        result.earlier = vec![None; result.retries.unwrap_or(0)];
        result.message = self.message;
        result.output = self.output;
        result.output_bytes_dropped = self.dropped;
        result
    }
}

/// `None` for what is no time.
pub(super) fn time(ms: f64) -> Option<Duration> {
    Duration::try_from_secs_f64(ms / 1000.0).ok()
}
