//! Rung status and elapsed time.

use super::Row;
use std::{fmt::Write, time::Duration};

pub(super) fn rung(out: &mut String, name: &str, row: &Row) {
    let status = serde_json::json!(row.status);
    let _ = write!(
        out,
        "{name}: {}",
        status.as_str().expect("rung status is text")
    );
    if let Some(elapsed) = row.elapsed_ms {
        let seconds = Duration::from_millis(elapsed).as_secs_f64();
        let _ = write!(out, " ({seconds:.3} s)");
    }
    let targets = row.details.as_ref().map(|details| &details["targets"]);
    if let Some(reused) = targets.and_then(crate::runview::reused::text) {
        let _ = write!(out, " · {reused}");
    }
    out.push('\n');
}
