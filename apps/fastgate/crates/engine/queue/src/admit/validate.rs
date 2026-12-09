//! Validate admission requests before they enter the planner.
use super::{Machine, Ticket, above_bound};
use fastgate_schedule::model;
use fastgate_schedule::schedule;

/// Why `t` could never start: wider than its caller may run, past the whole budget, or above a
/// cgroup's limit; `None` when it can.
pub(super) fn never_starts(
    too_wide: Option<String>,
    budget: &model::Budget,
    machine: &Machine,
    t: &Ticket,
) -> fastgate_diag::Result<Option<String>> {
    match too_wide.or_else(|| schedule::never_fits(budget, machine, t)) {
        Some(why) => Ok(Some(why)),
        None => above_bound(t),
    }
}

pub(super) use fastgate_schedule::request::check_ask;
