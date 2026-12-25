//! A time limit far above what the target needs. It says nothing of a test that hangs or that got
//! ten times slower until all of it has passed. Only a limit that the project wrote itself counts:
//! nobody has to write one because fastgate's own is wide.

use super::*;
use crate::insights::{TargetSettings, TimeLimit};

/// A rare slow run has to be among those that say what the target needs.
const MIN_RUNS: usize = 10;
/// A limit below ten times the longest run is room for a slower machine.
const FAR_ABOVE: u64 = 10;
/// The new limit leaves four times the longest run.
const ROOM: u64 = 4;
/// The new limit is at most a third of the old one, or the change is not worth a line.
const MIN_CUT: u64 = 3;
/// Whatever hangs for less than a minute costs little.
const MIN_LIMIT_MS: u64 = 60_000;
/// No case limit below this is proposed: one slow disk is enough to pass it.
const LEAST_CASE_MS: u64 = 10_000;
/// The limit of a target counts its wait in the queue too, which no full run may have met yet.
const LEAST_TARGET_MS: u64 = 10 * 60_000;

/// The subjects of the suggestions, which stay as they are: a kept answer names them.
pub(super) const TIMEOUT: &str = "timeout";
pub(super) const BUDGET: &str = "budget";
/// The key of the config that a subject stands for.
pub(super) fn key(subject: &str) -> &'static str {
    match subject {
        BUDGET => "case-limit",
        _ => "limit",
    }
}

/// Evidence: the limit now, and the proposed one.
pub(super) const LIMIT: &str = "limit_ms";
pub(super) const PROPOSED: &str = "proposed_ms";

/// The times a person would write.
const SECONDS: [u64; 4] = [10, 15, 20, 30];
const MINUTES: [u64; 8] = [1, 2, 3, 5, 10, 15, 20, 30];

pub(super) fn detect(target: &Target) -> impl Iterator<Item = Insight> + '_ {
    let runs = target.latest().as_slice();
    // A project with very many tests has the times of its tests from fewer runs.
    let timed = &runs[..runs.len().min(target.case_runs)];
    let case = target.cases.iter();
    let case = case.filter_map(|case| case.timings_ms.iter().max()).max();
    let seen = [
        (TIMEOUT, runs, target.wall_ms.iter().max(), LEAST_TARGET_MS),
        (BUDGET, timed, case, LEAST_CASE_MS),
    ];
    let known = target.settings.as_ref();
    known.into_iter().flat_map(move |set| {
        let enough = seen
            .into_iter()
            .filter(|(_, runs, ..)| runs.len() >= MIN_RUNS);
        enough.filter_map(|(setting, runs, longest, least)| {
            let TargetSettings {
                timeout, budget, ..
            } = set;
            let limit = if setting == BUDGET { budget } else { timeout };
            far_above(target, (setting, limit.as_ref()?), runs, (*longest?, least))
        })
    })
}

fn far_above(
    target: &Target,
    (setting, limit): (&str, &TimeLimit),
    runs: &[Ran],
    (longest, least): (u64, u64),
) -> Option<Insight> {
    let proposed = rounded_up(longest.saturating_mul(ROOM).max(least));
    let far = limit.ms >= longest.saturating_mul(FAR_ABOVE)
        && limit.ms >= proposed.saturating_mul(MIN_CUT)
        && limit.ms >= MIN_LIMIT_MS;
    let word = key(setting);
    let (what, then) = match setting {
        BUDGET => (
            "the longest test",
            "A test is stopped at three times this limit, so one that hangs holds a run up for",
        ),
        _ => ("the longest", "So a target that hangs holds a run up for"),
    };
    let stops = if setting == BUDGET { 3 } else { 1 };
    far.then(|| {
        Insight::new(
            LIMITS,
            target.unit(),
            Some(setting),
            [
                (LIMIT, limit.ms),
                (PROPOSED, proposed),
                ("longest_ms", longest),
                ("runs", count(runs.len())),
            ],
            limit.ms,
            format!(
                "Set `{word}: {}` for {}. It is {} now, in {}, and {what} of {} took {}. \
                 {then} {}.",
                written(proposed),
                printable(&target.name),
                written(limit.ms),
                printable(&limit.place),
                over(runs.iter()),
                duration(longest),
                duration(limit.ms.saturating_mul(stops)),
            ),
        )
    })
}

fn rounded_up(ms: u64) -> u64 {
    let minutes = MINUTES.map(|n| n * 60);
    let mut all = SECONDS.into_iter().chain(minutes).map(|s| s * 1_000);
    const HOUR: u64 = 3_600_000;
    all.find(|one| *one >= ms)
        .unwrap_or_else(|| ms.div_ceil(HOUR).saturating_mul(HOUR))
}

/// As the config writes it, with one unit.
fn written(ms: u64) -> String {
    for (unit, name) in [(3_600_000, "h"), (60_000, "m"), (1_000, "s")] {
        if ms.is_multiple_of(unit) {
            return format!("{}{name}", ms / unit);
        }
    }
    format!("{ms}ms")
}
