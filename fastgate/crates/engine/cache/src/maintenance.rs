//! Inspect and retire only artifacts whose ownership fastgate can verify.

use fastgate_store::ProjectId;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Whether this backend can verify ownership before removing saved passes and traces.
pub const PRUNES_RESULTS: bool = cfg!(target_os = "linux");

#[cfg(target_os = "linux")]
mod linux;
#[cfg(not(target_os = "linux"))]
mod portable;

#[cfg(target_os = "linux")]
pub use linux::{prune, status};
#[cfg(target_os = "linux")]
pub(crate) use linux::{record_disable_locked, with_ordinary, write_ordinary};
#[cfg(not(target_os = "linux"))]
pub use portable::{prune, status};
#[cfg(not(target_os = "linux"))]
pub(crate) use portable::{record_disable_locked, with_ordinary, write_ordinary};

pub(crate) const IGNORED_PENDING: &str = "ignored-pending.idx";
pub(crate) const ORDINARY: &str = "ordinary-v2";

#[derive(Clone, Copy)]
pub struct Policy {
    pub max_pass_bytes: u64,
    pub max_trace_bytes: u64,
}

#[derive(Serialize)]
pub struct Status {
    pub project: ProjectId,
    pub pass_bytes: u64,
    #[serde(skip_serializing_if = "is_zero")]
    pub trace_bytes: u64,
    pub run_bytes: u64,
    pub disabled: Vec<Disable>,
}

#[derive(Default, Debug, Serialize)]
pub struct Pruned {
    pub passes: u64,
    #[serde(skip_serializing_if = "is_zero")]
    pub traces: u64,
    pub bytes: u64,
    pub busy: bool,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

#[derive(Serialize)]
pub struct Disable {
    pub kind: &'static str,
    pub name: Option<String>,
    pub selector: String,
    pub disabled_at_unix_ms: i64,
    pub reason: String,
}

#[derive(Clone, Copy)]
pub(crate) enum LockMode {
    Shared,
    Exclusive,
}

pub(crate) fn target_marker(folder: &Path, target: &str) -> PathBuf {
    folder.join(format!(
        "disabled-{}",
        fastgate_base::hex::encode(Sha256::digest(target.as_bytes()))
    ))
}
