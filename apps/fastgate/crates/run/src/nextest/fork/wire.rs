//! The guarded scheduler's inputs, live case messages and final receipt.

use crate::case::{CaseId, CaseResult, Reported};
use crate::contract::{CaseSubset, Filter, RustCaseEvidence};
use crate::folder::Folder;
use fastgate_config::project::RunIgnored;
use fastgate_process::deadline::MonotonicDeadline;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{self, Write};
use std::time::{Duration, Instant};

pub(super) const COMMAND: &str = "__fastgate-native-nextest";
pub(super) const REQUEST: &str = "fork.request.json";
pub(super) const ORDER: &str = "fork.order.json";
pub(super) const EXECUTABLES: &str = "fork.executables.json";
pub(super) const CASES: &str = "fork.cases.json";
pub(super) const REPLY: &str = "fork.reply.json";
pub(super) const CASE_LINE: &str = "fastgate-native-case ";
pub(super) const MAX_RECORD: usize = 32 * 1024 * 1024;
/// The most of one failed case's captured text its live line carries. The final report still
/// holds the whole text when the run completes.
pub(super) const LIVE_OUTPUT: usize = 64 * 1024;

pub(super) fn write_cases(
    folder: &Folder,
    name: &str,
    evidence: &RustCaseEvidence,
) -> Result<[u8; 32], String> {
    let mut bytes = CaseBytes(Vec::new());
    serde_json::to_writer(&mut bytes, evidence).map_err(|why| why.to_string())?;
    let digest = Sha256::digest(&bytes.0).into();
    folder.replace(name, &bytes.0)?;
    Ok(digest)
}

pub(super) fn read_cases(folder: &Folder, expected: [u8; 32]) -> Option<RustCaseEvidence> {
    let bytes = folder.read_bounded(CASES, MAX_RECORD).ok()??;
    let digest: [u8; 32] = Sha256::digest(&bytes).into();
    if digest != expected {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

/// Wait only for an optional receipt. Without its digest the scheduler's completion cannot
/// authorize the file, even if its writer finishes after the wait ends.
pub(super) fn write_cases_before(
    folder: Folder,
    until: Instant,
    build: impl FnOnce() -> Option<RustCaseEvidence> + Send + 'static,
) -> Option<[u8; 32]> {
    fastgate_observe::probe::remaining(until).ok()?;
    let (completed, receive) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("fastgate Rust case receipt".into())
        .spawn(move || {
            let digest = build().and_then(|evidence| {
                fastgate_observe::probe::remaining(until).ok()?;
                write_cases(&folder, CASES, &evidence).ok()
            });
            let _ = completed.send(digest);
        })
        .ok()?;
    receive
        .recv_timeout(fastgate_observe::probe::remaining(until).ok()?)
        .ok()
        .flatten()
}

struct CaseBytes(Vec<u8>);

impl Write for CaseBytes {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_RECORD.saturating_sub(self.0.len()) {
            return Err(io::Error::other(
                "the Rust case receipt exceeded its record limit",
            ));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    pub cargo: super::build::Cargo,
    pub artifact_root: Option<std::path::PathBuf>,
    pub deadline: MonotonicDeadline,
    pub case_cap: Duration,
    pub width: usize,
    pub capacity: Option<crate::nextest::capacity::Plan>,
    pub case_recording: Option<RecordCases>,
    pub config_filter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presubmit: Option<fastgate_config::RustPresubmit>,
    pub filter: Option<Filter>,
    pub subset: Option<CaseSubset>,
    pub run_ignored: RunIgnored,
    pub fail_fast: bool,
    pub around: Option<Vec<CaseId>>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RecordCases {
    pub root: std::path::PathBuf,
    pub directory: crate::folder::RustProducerDirectory,
    pub deadline: MonotonicDeadline,
    pub verdict_timeout: Duration,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(super) enum Reply {
    RecordingUnavailable {
        reason: String,
    },
    Unavailable {
        reason: String,
    },
    Unbuilt {
        reason: String,
    },
    Completed {
        exit: i32,
        selected: Vec<CaseId>,
        subset_applied: Option<Box<CaseSubset>>,
        first_failure: Option<CaseId>,
        warning: Option<String>,
        case_evidence: Option<[u8; 32]>,
    },
    Incomplete {
        reason: String,
    },
}

impl Reply {
    pub fn exit(&self) -> i32 {
        match self {
            Self::RecordingUnavailable { .. } | Self::Unavailable { .. } => {
                super::super::SETUP_ERROR
            }
            Self::Unbuilt { .. } => super::super::BUILD_FAILED,
            Self::Completed { exit, .. } => *exit,
            Self::Incomplete { .. } => 125,
        }
    }
}

#[derive(Deserialize, Serialize)]
pub(super) struct Event {
    pub id: CaseId,
    pub reported: Reported,
    pub duration: Option<Duration>,
    pub message: Option<String>,
    /// A failed case's captured text, cut at [`LIVE_OUTPUT`].
    #[serde(default)]
    pub output: String,
    #[serde(default)]
    pub output_bytes_dropped: usize,
}

impl Event {
    pub fn new(id: CaseId, reported: Reported, duration: Option<Duration>) -> Self {
        Self {
            id,
            reported,
            duration,
            message: None,
            output: String::new(),
            output_bytes_dropped: 0,
        }
    }

    pub fn case(self) -> CaseResult {
        let mut result = CaseResult::new(self.id, self.reported, self.duration);
        result.message = self.message;
        result.output = self.output;
        result.output_bytes_dropped = self.output_bytes_dropped;
        result
    }
}

pub(super) fn write<T: Serialize + ?Sized>(
    folder: &Folder,
    name: &str,
    value: &T,
) -> Result<(), String> {
    let bytes = serde_json::to_vec(value).map_err(|why| why.to_string())?;
    if bytes.len() > MAX_RECORD {
        return Err(format!("{name} exceeded the record limit"));
    }
    folder.replace(name, &bytes)
}

pub(super) fn read<T: serde::de::DeserializeOwned>(
    folder: &Folder,
    name: &str,
) -> Result<T, String> {
    read_optional(folder, name)?.ok_or_else(|| format!("missing {name}"))
}

pub(super) fn read_optional<T: serde::de::DeserializeOwned>(
    folder: &Folder,
    name: &str,
) -> Result<Option<T>, String> {
    folder
        .read_bounded(name, MAX_RECORD)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(|why| why.to_string()))
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_observe::QuestionLog;

    #[test]
    fn a_blocked_case_receipt_does_not_block_scheduler_completion() {
        let root = tempfile::tempdir().unwrap();
        let folder = Folder::claim(&root.path().join("receipt")).unwrap();
        let (release, writer) = std::sync::mpsc::channel::<()>();
        // The simulated writer cannot proceed before this call returns.
        let digest = write_cases_before(
            folder,
            Instant::now() + Duration::from_millis(25),
            move || {
                let _ = writer.recv();
                None
            },
        );
        assert_eq!(digest, None);
        drop(release);
    }

    #[test]
    fn a_replaced_case_receipt_does_not_match_its_completion() {
        let root = tempfile::tempdir().unwrap();
        let folder = Folder::claim(&root.path().join("receipt")).unwrap();
        let mut evidence = RustCaseEvidence {
            started_unix_ns: 1,
            producer_workspace: root.path().to_owned(),
            discovery_execs: Vec::new(),
            producer_directory: None,
            producer: QuestionLog::from_parts(
                root.path().to_owned(),
                root.path().to_owned(),
                Vec::new(),
                Vec::new(),
                0,
            ),
            executables: Vec::new(),
            cohort_digests: Default::default(),
            cases: Vec::new(),
        };
        let digest = write_cases(&folder, CASES, &evidence).unwrap();
        assert_eq!(read_cases(&folder, digest), Some(evidence.clone()));
        evidence.started_unix_ns = 2;
        let replacement = write_cases(&folder, CASES, &evidence).unwrap();
        assert_eq!(read_cases(&folder, digest), None);
        assert_eq!(read_cases(&folder, replacement), Some(evidence));
    }
}
