//! The allowance each unit's native reports get.
//!
//! Every unit gets its own, made when the unit starts, so a run with many units never lets one
//! unit's clean output use up another's room. Memory stays bounded: a lane runs one unit at a time,
//! so captured bytes peak at one allowance per lane, and the findings a run keeps grow with its
//! configured units, each held to its own count.

use super::invoke;
use fastgate_diag::codes::lint as code;
use fastgate_exec::process::capture::ByteBudget;
use fastgate_workspace::check::Unit;
use std::sync::Mutex;

/// What one unit's native reports may hold: the bytes its tool prints over every invocation, and
/// the findings fastgate keeps from them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReportLimits {
    pub bytes: usize,
    pub findings: usize,
}

/// One unit's running allowance under its [`ReportLimits`].
pub struct ReportBudget {
    bytes: ByteBudget,
    findings: usize,
    remaining: Mutex<usize>,
}

impl ReportBudget {
    pub(crate) fn new(limits: ReportLimits) -> Self {
        Self {
            bytes: ByteBudget::new(limits.bytes),
            findings: limits.findings,
            remaining: Mutex::new(limits.findings),
        }
    }

    pub(crate) fn capture_budget(&self) -> ByteBudget {
        self.bytes.clone()
    }

    /// Room for the extra lines requested for these operands.
    pub fn allow_extra(&self, bytes: usize) {
        self.bytes.allow_extra(bytes);
    }

    /// Counts the unit's findings against its limit; `Err` once it is spent.
    pub fn charge(&self, unit: &Unit, findings: usize) -> invoke::Result<()> {
        let exhausted = || {
            invoke::error(
                &code::REPORT_LIMIT,
                format!(
                    "{}: native reports passed the unit's limit of {} findings",
                    unit.name, self.findings
                ),
            )
        };
        let mut remaining = self.remaining.lock().map_err(|_| exhausted())?;
        *remaining = remaining.checked_sub(findings).ok_or_else(exhausted)?;
        Ok(())
    }
}
