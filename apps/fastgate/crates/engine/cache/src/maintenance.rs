//! Inspect and retire only artifacts whose ownership fastgate can verify.

use fastgate_store::ProjectId;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(not(target_os = "linux"))]
mod portable;

#[cfg(target_os = "linux")]
pub use linux::{RunActivity, prune, results_bytes, status};
#[cfg(target_os = "linux")]
pub(crate) use linux::{record_disable_locked, with_ordinary, write_ordinary};
#[cfg(not(target_os = "linux"))]
pub use portable::{RunActivity, prune, results_bytes, status};
#[cfg(not(target_os = "linux"))]
pub(crate) use portable::{record_disable_locked, with_ordinary, write_ordinary};

pub(crate) const ORDINARY: &str = "ordinary-v2";

/// Answers whether the machine queue whose files sit at the path holds no lease or ticket for
/// the project, so a run folder whose creator has exited may be retired. The caller owns the
/// queue and answers `false` whenever it cannot be sure.
pub type QueueIdle = fn(&Path, &str) -> bool;

#[derive(Clone, Copy)]
pub struct Policy {
    pub keep_days: u32,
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
    pub runs: u64,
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
    TryShared,
    #[cfg(target_os = "linux")]
    TryExclusive,
}

pub(crate) fn target_marker(folder: &Path, target: &str) -> PathBuf {
    folder.join(format!(
        "disabled-{}",
        fastgate_base::hex::encode(Sha256::digest(target.as_bytes()))
    ))
}

pub const PRUNING_RUN_PREFIX: &str = ".pruning-";
