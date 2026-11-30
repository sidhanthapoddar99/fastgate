//! One allowance shared by the native reports of a lint invocation.

use super::invoke;
use crate::unit::Unit;
use fast_gate_diag::codes::lint as code;
use std::sync::Mutex;

/// Bounds native output before parsing and findings before collecting them across jobs.
pub struct ReportBudget {
    capture_bytes: usize,
    remaining: Mutex<(usize, usize)>,
}

impl ReportBudget {
    pub fn new(bytes: usize, findings: usize) -> Self {
        Self {
            capture_bytes: bytes,
            remaining: Mutex::new((bytes, findings)),
        }
    }

    pub(crate) fn capture_bytes(&self) -> usize {
        self.capture_bytes
    }

    pub(super) fn charge(&self, unit: &Unit, bytes: usize, findings: usize) -> invoke::Result<()> {
        let exhausted = || {
            invoke::error(
                &code::REPORT_LIMIT,
                format!(
                    "{}: native reports exceeded the combined output or finding limit",
                    unit.name
                ),
            )
        };
        let mut remaining = self.remaining.lock().map_err(|_| exhausted())?;
        let bytes = remaining.0.checked_sub(bytes).ok_or_else(exhausted)?;
        let findings = remaining.1.checked_sub(findings).ok_or_else(exhausted)?;
        *remaining = (bytes, findings);
        Ok(())
    }
}
