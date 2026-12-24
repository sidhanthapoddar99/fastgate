//! A test target that was never red in many runs, with what it costs. That it never failed does not
//! say that it guards nothing, so this only names the way to run it less often, which fastgate has
//! for a target and not for one test of it.

use super::*;

/// With no red run in 100, a run is red in fewer than 3 of 100 cases, with 95 percent certainty.
const MIN_RUNS: u64 = 100;
/// A single busy week can be one change that never touched what the target guards.
const MIN_DAYS: u64 = 7;
/// Less than ten minutes a week is not worth a look at what a target guards.
const MIN_WEEK_MS: u64 = 10 * 60_000;

pub(super) fn detect(target: &Target) -> Option<Insight> {
    // Without its settings nobody knows whether it runs less often already.
    let set = target.settings.as_ref()?;
    let record = target.record.as_ref()?;
    let week_ms = record.wall_ms.saturating_mul(7).checked_div(record.days)?;
    let rare = record.red > 0 || target.red || set.opt_in;
    if rare || record.passed < MIN_RUNS || record.days < MIN_DAYS || week_ms < MIN_WEEK_MS {
        return None;
    }
    let name = printable(&target.name);
    Some(Insight::new(
        NEVER_RED,
        target.unit(),
        None,
        [
            ("runs", record.passed),
            ("days", record.days),
            ("week_ms", week_ms),
        ],
        week_ms,
        format!(
            "Look at what {name} guards, and run it less often if that seldom changes. It was \
             never red in {} full runs over {} days, and costs {} a week. That does not show that \
             it guards nothing. `selection = \"opt-in\"` leaves it out of a plain `fastgate run` \
             and of the gate, and `fastgate run {name}` still runs it.",
            record.passed,
            record.days,
            duration(week_ms),
        ),
    ))
}
