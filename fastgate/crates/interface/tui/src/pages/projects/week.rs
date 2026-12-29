//! The last 7 days of every project, summed in one pass over the days.

use crate::model::totals::{Outcomes, Range, commands_of};
use fastgate_status::{CommandParts, Commands, Spread};
use std::collections::BTreeMap;

pub(super) const DAYS: usize = 7;

#[derive(Default)]
pub(super) struct Week {
    pub(super) outcomes: Outcomes,
    /// The whole times of its commands.
    pub(super) wholes: Spread,
    /// How many commands each day had, today last.
    pub(super) days: [u64; DAYS],
}

pub(super) fn weeks(c: &Commands) -> BTreeMap<&str, Week> {
    let window = Range::Week.window();
    let mut out: BTreeMap<&str, Week> = BTreeMap::new();
    for day in c.days.iter().filter(|day| window.holds(day.age)) {
        let week = out.entry(&day.project).or_default();
        week.outcomes.add(day);
        week.wholes.add(&day.whole);
        let at = usize::try_from(day.age).unwrap_or(0);
        if let Some(of) = (DAYS - 1).checked_sub(at) {
            week.days[of] += commands_of(day);
        }
    }
    out
}

/// How long the whole runs of a project took: in the last 7 days, in the 7 before, and on each of
/// those days, today last.
#[derive(Default)]
pub(super) struct Pace {
    pub(super) now: Spread,
    pub(super) before: Spread,
    pub(super) days: [Spread; DAYS],
}

pub(super) fn paces(c: &Commands) -> BTreeMap<&str, Pace> {
    let (window, before) = (Range::Week.window(), Range::Week.before());
    let mut out: BTreeMap<&str, Pace> = BTreeMap::new();
    for day in &c.days {
        if before.holds(day.age) {
            let pace = out.entry(&day.project).or_default();
            pace.before.add(&day.whole);
        }
        if window.holds(day.age) {
            let pace = out.entry(&day.project).or_default();
            pace.now.add(&day.whole);
            let at = usize::try_from(day.age).unwrap_or(DAYS);
            if let Some(of) = (DAYS - 1).checked_sub(at) {
                pace.days[of].add(&day.whole);
            }
        }
    }
    out
}

/// Where the time of each project's runs went in the last 7 days.
pub(super) fn splits(c: &Commands) -> BTreeMap<&str, CommandParts> {
    let window = Range::Week.window();
    let mut out: BTreeMap<&str, CommandParts> = BTreeMap::new();
    for day in c.days.iter().filter(|day| window.holds(day.age)) {
        add_parts(out.entry(&day.project).or_default(), &day.parts);
    }
    out
}

pub(super) fn add_parts(sum: &mut CommandParts, parts: &CommandParts) {
    sum.waited_ms += parts.waited_ms;
    sum.ready_ms += parts.ready_ms;
    sum.built_ms += parts.built_ms;
    sum.tested_ms += parts.tested_ms;
    sum.finished_ms += parts.finished_ms;
}
