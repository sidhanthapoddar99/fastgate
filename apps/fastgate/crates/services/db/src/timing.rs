//! Timings of broker operations. The clock is monotonic and each field names one operation.

use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Instant;

pub(crate) const HANDOUT_DIR: &str = "handout-timings";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopyTimings {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pool_hit: bool,
    pub admission_us: u64,
    pub management_connect_us: u64,
    pub lease_write_us: u64,
    pub create_us: u64,
    pub prepare_schemas_us: u64,
    pub role_acl_us: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropTimings {
    pub management_connect_us: u64,
    pub drop_database_us: u64,
    pub drop_role_us: u64,
    pub lease_remove_us: u64,
}

/// Record an operation even if it fails. Retries add their elapsed time to the same field.
pub(crate) fn elapsed<T>(field: &mut u64, operation: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let result = operation();
    *field = field.saturating_add(start.elapsed().as_micros() as u64);
    result
}

#[derive(Serialize)]
pub(crate) struct HandoutCopy<'a> {
    pub case: Option<&'a str>,
    pub copy_ms: u64,
    pub after_copy_ms: u64,
    pub copy_timings: CopyTimings,
}

#[derive(Serialize)]
pub(crate) struct HandoutDrop {
    pub before_drop_ms: u64,
    pub drop_ms: u64,
    pub drop_timings: DropTimings,
}

/// Handouts have no child result. Keep their timings separate from the case result records.
pub(crate) fn write_handout(
    cases_dir: &Path,
    copy: &str,
    phase: &str,
    timings: impl Serialize,
) -> fastgate_diag::Result<()> {
    let path = cases_dir
        .join(HANDOUT_DIR)
        .join(format!("{copy}.{phase}.json"));
    let bytes = serde_json::to_vec(&timings).expect("handout timings serialise");
    fastgate_base::fs::atomic::write(&path, &bytes).map(|_| ())
}
