//! Everything a target's verdict rests on, gathered in one value before anything is judged: how
//! each producer ended, the report, the cases selected, what streamed, and every fault any step
//! or observation met. [`crate::verdict::decide`] reads only this, so no path can judge on part
//! of it.

use crate::case::{CaseId, CaseResult};
use crate::contract::{Listing, RunEnd, ToolObservation};
use crate::running::Long;
use fastgate_diag::Diagnostic;
use std::time::Duration;

/// One target's evidence, by private case IDs; masking is for display, after the verdict.
#[derive(Debug, Clone)]
pub struct Evidence {
    pub target: String,
    /// The cases selected after the name filter, or why they are not known.
    pub selection: Listing,
    /// The texts of a filter of several that took none of the cases listed, which another target
    /// of the run may still take. Empty when the cases are not known.
    pub unmatched: Vec<String>,
    /// How the run step ended; `None` when it never started.
    pub end: Option<RunEnd>,
    pub tool: ToolObservation,
    pub tool_required: bool,

    /// What the runner streamed as cases ended.
    pub streamed: Vec<CaseResult>,
    /// Every fault of every producer, step and observation, in the order met. A later fault is
    /// added beside an earlier one, never put in its place.
    pub faults: Vec<Diagnostic>,
    /// What the output says that does not change the verdict.
    pub warnings: Vec<Diagnostic>,
    /// The tests that had not ended when the process that ran them was stopped, the longest first.
    pub cut: Vec<Long>,
    pub budget: Option<Duration>,
    /// The pressure sample for this target. Preparatory steps have no case budget.
    pub pressure: Pressure,
}

#[derive(Debug, Clone)]
pub enum Pressure {
    NotApplicable,
    Measured(bool),
    Unread(Box<Diagnostic>),
}

impl Pressure {
    pub fn might_be_over_full(&self) -> bool {
        !matches!(self, Self::NotApplicable | Self::Measured(false))
    }
}

impl Evidence {
    /// Whether the runner gave a result of this case.
    pub(crate) fn has_result(&self, id: &CaseId) -> bool {
        let report = self.end.as_ref().and_then(|end| end.report.rows());
        let report = report.into_iter().flatten();
        report.chain(&self.streamed).any(|row| row.id == *id)
    }

    /// The evidence of a target that stopped with `fault` before anything of it ran.
    pub fn stopped(target: &str, fault: Diagnostic) -> Self {
        Self::new(target, Listing::Unknown(fault), None)
    }

    /// The evidence of `selection` and `end` alone, with no fault met yet.
    pub fn new(target: &str, selection: Listing, end: Option<RunEnd>) -> Self {
        Self {
            target: target.to_owned(),
            selection,
            unmatched: Vec::new(),
            end,
            tool: ToolObservation::NotApplicable,
            tool_required: false,

            streamed: Vec::new(),
            faults: Vec::new(),
            warnings: Vec::new(),
            cut: Vec::new(),
            budget: None,
            pressure: Pressure::NotApplicable,
        }
    }
}
