//! Everything a target's verdict rests on, gathered in one value before anything is judged: how
//! each producer ended, the report, the cases selected, what streamed, and every fault any step
//! or observation met. [`crate::verdict::decide`] reads only this, so no path can judge on part
//! of it.

use crate::case::CaseResult;
use crate::contract::{Listing, RunEnd};
use fast_gate_diag::Diagnostic;
use std::time::Duration;

/// One target's evidence, by private case IDs; masking is for display, after the verdict.
#[derive(Debug, Clone)]
pub struct Evidence {
    pub target: String,
    /// The cases selected after the name filter, or why they are not known.
    pub selection: Listing,
    /// How the run step ended; `None` when it never started.
    pub end: Option<RunEnd>,
    /// What the runner streamed as cases ended.
    pub streamed: Vec<CaseResult>,
    /// Every fault of every producer, step and observation, in the order met. A later fault is
    /// added beside an earlier one, never put in its place.
    pub faults: Vec<Diagnostic>,
    /// What the output says that does not change the verdict.
    pub warnings: Vec<Diagnostic>,
    pub budget: Option<Duration>,
    /// The machine was over-full while the target ran, or its load could not be read.
    pub over_full: bool,
}

impl Evidence {
    /// The evidence of a target that stopped with `fault` before anything of it ran.
    pub fn stopped(target: &str, fault: Diagnostic) -> Self {
        Self::new(target, Listing::Unknown(fault), None)
    }

    /// The evidence of `selection` and `end` alone, with no fault met yet.
    pub fn new(target: &str, selection: Listing, end: Option<RunEnd>) -> Self {
        Self {
            target: target.to_owned(),
            selection,
            end,
            streamed: Vec::new(),
            faults: Vec::new(),
            warnings: Vec::new(),
            budget: None,
            over_full: false,
        }
    }
}
