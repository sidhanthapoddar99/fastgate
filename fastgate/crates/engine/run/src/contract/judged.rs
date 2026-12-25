//! Which cases of a run must give a result: the one rule of every runner whose cases can skip
//! themselves.

use super::Filter;
use crate::case::{CaseId, CaseResult, Reported};
use std::collections::BTreeSet;

/// When a case that skipped itself must give a result all the same, because then nothing else
/// proves what was asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipCounts {
    /// The run asks for that one case by its name.
    ByName,
    /// The run has a filter, and every case that it takes skipped itself.
    AllFiltered,
    /// Every case that the run asks for skipped itself, with a filter or without one.
    AllAsked,
}

/// The cases that must give a result, for a runner that learns of its cases from their `rows`. One
/// that skipped itself is counted apart, unless `when` says that it counts.
pub fn judged_rows(rows: &[CaseResult], filter: Option<&Filter>, when: SkipCounts) -> Vec<CaseId> {
    let cases = rows.iter().map(|row| (&row.id, skipped(row)));
    judged(cases, filter, when)
}

/// The same for a runner that knows its `cases` apart from their rows.
pub fn judged_cases(
    cases: &[CaseId],
    rows: &[CaseResult],
    filter: Option<&Filter>,
    when: SkipCounts,
) -> Vec<CaseId> {
    let skips = rows.iter().filter(|row| skipped(row));
    let skips: BTreeSet<&CaseId> = skips.map(|row| &row.id).collect();
    let cases = cases.iter().map(|id| (id, skips.contains(id)));
    judged(cases, filter, when)
}

fn skipped(row: &CaseResult) -> bool {
    row.reported == Reported::Skipped
}

/// `cases` holds each case with whether it skipped itself.
fn judged<'a>(
    cases: impl Iterator<Item = (&'a CaseId, bool)> + Clone,
    filter: Option<&Filter>,
    when: SkipCounts,
) -> Vec<CaseId> {
    let all_skipped = || {
        let mut asked = cases
            .clone()
            .filter(|(id, _)| filter.is_none_or(|filter| filter.matches(id)));
        asked.all(|(_, skipped)| skipped)
    };
    let counts = match when {
        SkipCounts::ByName => matches!(filter, Some(Filter::Case(_))),
        SkipCounts::AllFiltered => filter.is_some() && all_skipped(),
        SkipCounts::AllAsked => all_skipped(),
    };
    cases
        .filter(|(_, skipped)| counts || !skipped)
        .map(|(id, _)| id.clone())
        .collect()
}

#[cfg(test)]
mod tests;
