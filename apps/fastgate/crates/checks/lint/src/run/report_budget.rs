//! One allowance shared by the native reports of a lint invocation.

use super::invoke;
use fastgate_diag::codes::lint as code;
use fastgate_exec::process::capture::ByteBudget;
use fastgate_workspace::check::Unit;
use std::sync::Mutex;

/// Bounds native output before parsing and findings before collecting them across jobs.
pub struct ReportBudget {
    bytes: ByteBudget,
    remaining: Mutex<usize>,
}

impl ReportBudget {
    pub fn new(bytes: usize, findings: usize) -> Self {
        Self {
            bytes: ByteBudget::new(bytes),
            remaining: Mutex::new(findings),
        }
    }

    pub(crate) fn capture_budget(&self) -> ByteBudget {
        self.bytes.clone()
    }

    /// Counts the unit's findings against the run's report limit; `Err` once it is spent.
    pub fn charge(&self, unit: &Unit, findings: usize) -> invoke::Result<()> {
        let exhausted = || {
            invoke::error(
                &code::REPORT_LIMIT,
                format!(
                    "{}: native reports exceeded the combined finding limit",
                    unit.name
                ),
            )
        };
        let mut remaining = self.remaining.lock().map_err(|_| exhausted())?;
        *remaining = remaining.checked_sub(findings).ok_or_else(exhausted)?;
        Ok(())
    }
}
