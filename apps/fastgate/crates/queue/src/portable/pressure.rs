//! The status representation of pressure. Portable hosts have no Linux PSI counters.

use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantMemory {
    pub run: String,
    pub registration: u64,
    /// Null while the grant has no verified slice or its counter cannot be read.
    pub memory_current: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutsideMemory {
    pub cgroup: String,
    pub memory_current: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sample {
    pub boot: String,
    pub at_ms: u64,
    pub tick_ms: u64,
    pub memory_available: Option<u64>,
    pub stall: Option<Stall>,
    pub trend: Phase,
    pub grants: Vec<GrantMemory>,
    pub grants_complete: bool,
    pub outside: Vec<OutsideMemory>,
    pub outside_complete: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outside_tick_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trace {
    pub samples: Vec<Sample>,
    pub incomplete_tail: bool,
    /// Malformed complete rows skipped across the recorder's files.
    #[serde(default)]
    pub skipped_rows: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freshness: Option<Freshness>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Freshness {
    pub stale: bool,
    pub newest_sample_age_ms: Option<u64>,
    pub recorder_age_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_write_error: Option<WriteFailure>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteFailure {
    pub file: String,
    pub tick_ms: u64,
    pub cause: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stall {
    pub span_ms: u64,
    pub some_usec: u64,
    pub full_usec: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    /// The host trend is clear or no uninterrupted observation is available.
    #[default]
    Clear,
    Warning,
    Holding,
    Recovering,
}

pub fn read(_: &Path) -> std::io::Result<Option<Trace>> {
    Ok(None)
}
