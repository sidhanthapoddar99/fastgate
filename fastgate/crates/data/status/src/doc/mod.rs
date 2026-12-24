//! The machine status document: what `fastgate status --machine --json` prints and what every
//! view draws. Each part is read on its own, so one that fails leaves the others standing, and a
//! part or a number that could not be read says so, never 0 or idle.

mod activity;
mod commands;
mod disks;
mod graph;
mod history;
mod insights;
mod machine;
mod project;
mod queue;
mod vulnerabilities;
mod window;

pub use activity::{Activity, Bucket, StarterSums};
pub use commands::{
    CaseCounts, CausePlace, CauseState, CommandDay, CommandFailure, CommandParts, CommandRun,
    Commands, Cpu, FailureCause, Held, Listed, ReusedPass, Spread, SpreadBucket, TargetCost,
    TargetDay, TargetPhases, Writes,
};
pub use disks::{DiskDay, DiskFolder, DiskView, DiskWear, Disks, OnDisks};
pub use graph::{BuildUser, RunGraph, ScriptCost, SharedBuild, TargetNeeds, UnitCost};
pub use history::{
    CaseFailure, CaseLists, CaseTimes, History, RunResult, TargetResult, TargetTimes, Timings,
};
pub use insights::{
    Insight, InsightProject, ProjectInsights, ShownBy, StatusSet, Tracked, UnitKind,
};
pub use machine::{
    Capability, LocalTime, Machine, Point, Pressure, Remote, Share, ShareRow, Switch, UtcOffset,
};
pub use project::{
    Analytics, Builds, ConfigRow, ConfigView, ProjectStats, TemporaryProjects, WorktreeBuild,
};
pub use queue::{Budget, Clock, Damaged, QueueView, Running, Waiting};
pub use vulnerabilities::{
    AcceptedFinding, FindingKind, KnownVulnerability, NotKnown, PackageVerdict,
    ProjectVulnerabilities, Severity, Vulnerabilities, VulnerabilityList,
};
pub use window::{RunWindow, RunsAnchor, RunsAsk, RunsBy};

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// The document's own format. A reader refuses a format it does not know, because a field read
/// under another meaning would show a wrong number that looks right.
pub const FORMAT: u32 = 1;

/// The whole document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub format: u32,
    /// When it was gathered, in milliseconds since the Unix epoch.
    pub at_ms: u64,
    /// The fastgate version that gathered it.
    #[serde(rename = "fast_gate")]
    pub fastgate: String,
    /// The machine's host name, or `None` when it cannot be read.
    pub host: Option<String>,
    /// The machine's operating system and processor kind, `Ubuntu 24.04 · x86_64`. Older status
    /// documents do not have it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    /// The machine's local time. Older status documents do not have it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local: Option<Part<LocalTime>>,
    /// The folder it was gathered in, which the config part reads.
    pub folder: PathBuf,
    pub machine: Part<Machine>,
    pub queue: Part<QueueView>,
    /// fastgate's own use, from its runs' slices.
    pub share: Part<Share>,
    pub history: Part<History>,
    pub timings: Part<Timings>,
    pub analytics: Part<Analytics>,
    /// Older status documents have no insight part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insights: Option<Part<ProjectInsights>>,
    /// Older status documents have no part for known vulnerabilities.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vulnerabilities: Option<Part<Vulnerabilities>>,
    /// The projects that lie only in folders for temporary files. Older status documents do not
    /// say which.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temporary: Option<Part<TemporaryProjects>>,
    /// Every kept command with its cost and causes. Older status documents have neither this nor
    /// the disks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commands: Option<Part<Commands>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disks: Option<Part<Disks>>,
    /// The kept commands added up per hour, day, starter and project. Older status documents do
    /// not have it, and read as never asked.
    #[serde(default = "activity_absent", skip_serializing_if = "not_asked")]
    pub activity: Part<Activity>,
    /// The window of the list of runs a live view asked for. `None` while none asks; never
    /// written in a document.
    #[serde(skip)]
    pub runs_window: Option<Part<RunWindow>>,
    pub config: Part<ConfigView>,
    /// What fastgate can use on this machine, and the command that turns each on.
    pub capabilities: Vec<Capability>,
    pub remote: Remote,
    /// The machine and fastgate's use over the last minutes, oldest first. A long-lived reader
    /// such as the TUI keeps them; a one-shot command has one point.
    pub recent: Vec<Point>,
}

/// Why a part that the next document will have is not there.
pub const NOT_READ: &str = "not read yet";
/// The same for the build folders, whose first walk runs beside the documents.
pub const BEING_MEASURED: &str = "the build folders are being measured";
/// The same for the case lists, which a live view asks for while it shows them.
pub const CASES_NOT_ASKED: &str = "not read: a live view reads the case lists only while it shows \
                                   them; `fastgate status --machine` reads them";

/// The same for the activity, which a live view asks for while it shows it.
pub const ACTIVITY_NOT_ASKED: &str = "not read: a live view reads the activity only while it shows \
                                      it; `fastgate status --machine --json --activity <days>` reads it";
/// Why a document has no activity: the fastgate that wrote it did not read it.
pub const ACTIVITY_ABSENT: &str =
    "not in this document: the fastgate that wrote it reads no activity";

/// A document whose reader did not ask for the activity leaves it out, so it stays as small as
/// it was before there was one. A reader takes the missing part as never asked.
fn not_asked(part: &Part<Activity>) -> bool {
    part.why() == Some(ACTIVITY_NOT_ASKED)
}

fn activity_absent() -> Part<Activity> {
    Part::None {
        why: ACTIVITY_ABSENT.into(),
    }
}

/// One part of the document: read, nothing there to read, or unknown, each with why.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum Part<T> {
    Read(T),
    /// Nothing to read yet, such as no queue before the first run.
    None {
        why: String,
    },
    /// It could not be read.
    Unknown {
        why: String,
    },
}

impl<T> Part<T> {
    /// The part when it was read.
    pub fn read(&self) -> Option<&T> {
        match self {
            Self::Read(value) => Some(value),
            _ => None,
        }
    }

    /// Why the part is not read, or `None` when it is.
    pub fn why(&self) -> Option<&str> {
        match self {
            Self::Read(_) => None,
            Self::None { why } | Self::Unknown { why } => Some(why),
        }
    }

    /// The part from a reader's result: a failure is unknown, with its cause.
    pub fn from_result<E: std::fmt::Display>(result: Result<T, E>) -> Self {
        match result {
            Ok(value) => Self::Read(value),
            Err(error) => Self::Unknown {
                why: error.to_string(),
            },
        }
    }

    /// Whether a later document of the same reader will have it, so a view can say it is being
    /// read in place of unknown.
    pub fn is_coming(&self) -> bool {
        self.why().is_some_and(|why| {
            [
                NOT_READ,
                BEING_MEASURED,
                CASES_NOT_ASKED,
                ACTIVITY_NOT_ASKED,
            ]
            .contains(&why)
        })
    }

    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Part<U> {
        match self {
            Self::Read(value) => Part::Read(f(value)),
            Self::None { why } => Part::None { why },
            Self::Unknown { why } => Part::Unknown { why },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fixture_reads_and_writes_back_unchanged() {
        let text = include_str!("../../tests/fixtures/status.json");
        let doc: Status = serde_json::from_str(text).expect("the fixture is a status document");
        let original: serde_json::Value = serde_json::from_str(text).expect("JSON");
        assert_eq!(serde_json::to_value(&doc).expect("serialise"), original);
        assert_eq!(doc.format, FORMAT);
    }

    #[test]
    fn an_older_document_without_the_activity_reads_as_never_asked() {
        let text = include_str!("../../tests/fixtures/status.json");
        let mut doc: serde_json::Value = serde_json::from_str(text).expect("JSON");
        doc.as_object_mut().expect("object").remove("activity");
        let doc: Status = serde_json::from_value(doc).expect("an older document");
        assert_eq!(doc.activity.why(), Some(ACTIVITY_ABSENT));
    }

    #[test]
    fn a_part_says_its_state_beside_its_fields() {
        let none: Part<Pressure> = Part::None {
            why: "no queue yet".into(),
        };
        assert_eq!(
            serde_json::to_value(&none).expect("serialise"),
            serde_json::json!({"state": "none", "why": "no queue yet"})
        );
        let read = Part::Read(Pressure {
            cpu_some10: Some(1.5),
            memory_some10: None,
            memory_full10: None,
            io_some10: None,
            io_full10: None,
        });
        let value = serde_json::to_value(&read).expect("serialise");
        assert_eq!(value["state"], "read");
        assert_eq!(value["cpu_some10"], 1.5);
        assert!(
            value["io_full10"].is_null(),
            "an unread number is null, never 0"
        );
        assert_eq!(
            serde_json::from_value::<Part<Pressure>>(value).expect("read back"),
            read
        );
    }
}
