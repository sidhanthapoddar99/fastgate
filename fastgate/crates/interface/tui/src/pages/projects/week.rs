//! The last 7 days of every project, summed in one pass over the days.

use crate::model::totals::{Outcomes, Range, commands_of};
use fastgate_status::{Commands, Spread};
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
