//! The result of a target whose recipe failed, which starts nothing of its own.

use super::{TargetReport, faulted};
use crate::recipes::Blocked as By;
use fastgate_diag::blocked::{Blocked, Failed};
use fastgate_diag::{Diagnostic, codes::run as code};

/// The report of the target `name`, which the failed recipe in `by` keeps from its start.
pub(super) fn behind_recipe(name: &str, by: By) -> TargetReport {
    let log = by.log.to_string_lossy();
    let failed = Failed {
        step: &by.block,
        why: by.why.as_deref(),
        log: Some(&log),
    };
    let blocked = Blocked {
        target: name,
        by: failed,
    };
    let d = Diagnostic::error(&code::STEP_FAILED, blocked.to_string());
    faulted(name, by.log.clone(), d)
}
