//! The guarded scheduler's inputs, live case messages and final receipt.

use crate::case::{CaseId, CaseResult, Reported};
use crate::contract::{Filter, RustCaseEvidence};
use crate::folder::Folder;
use fastgate_config::project::RunIgnored;
use fastgate_process::deadline::MonotonicDeadline;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::Duration;
use std::io::{self, Write};

pub(super) const COMMAND: &str = "__fastgate-native-nextest";
pub(super) const REQUEST: &str = "fork.request.json";
pub(super) const ORDER: &str = "fork.order.json";
pub(super) const EXECUTABLES: &str = "fork.executables.json";
pub(super) const CASES: &str = "fork.cases.json";
pub(super) const REPLY: &str = "fork.reply.json";
pub(super) const CASE_LINE: &str = "fastgate-native-case ";
pub(super) const MAX_RECORD: usize = 32 * 1024 * 1024;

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

struct CaseBytes(Vec<u8>);

impl Write for CaseBytes {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_RECORD.saturating_sub(self.0.len()) {
            return Err(io::Error::other("the Rust case receipt exceeded its record limit"));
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
    pub case_recording: Option<std::path::PathBuf>,
    pub config_filter: Option<String>,
    pub filter: Option<Filter>,
    pub run_ignored: RunIgnored,
    pub fail_fast: bool,
    pub around: Option<Vec<CaseId>>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(super) enum Reply {
    Unavailable {
        reason: String,
    },
    Unbuilt {
        reason: String,
    },
    Completed {
        exit: i32,
        selected: Vec<CaseId>,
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
            Self::Unavailable { .. } => super::super::SETUP_ERROR,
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
}

impl Event {
    pub fn case(self) -> CaseResult {
        let mut result = CaseResult::new(self.id, self.reported, self.duration);
        result.message = self.message;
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
