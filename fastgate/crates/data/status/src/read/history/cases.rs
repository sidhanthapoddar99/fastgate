//! The case lists. They are a read of their own, because it walks every case row the store keeps.

use super::ms;
use crate::doc::{CaseLists, CaseTimes};
use crate::read::count;
use fastgate_analytics::Reader;
use fastgate_analytics::timings::{CaseStats, all_case_stats};
use std::collections::BTreeMap;

/// How many cases each case list keeps.
const CASES: usize = 25;
/// How many of its own slowest cases every target has in the list, also when the machine's
/// slowest are all in other targets.
const OF_TARGET: usize = 7;

/// The slowest cases and the ones getting slower, across every project, in one pass over the
/// store's case rows.
pub(crate) fn read_cases(reader: &Reader, now_ms: u64) -> fastgate_diag::Result<CaseLists> {
    let cases = all_case_stats(reader)?
        .iter()
        .map(|(project, case)| case_times(project, case))
        .collect();
    Ok(case_lists(cases, now_ms))
}

fn case_lists(mut cases: Vec<CaseTimes>, now_ms: u64) -> CaseLists {
    cases.sort_by_key(|c| std::cmp::Reverse(c.last_ms));
    let slowest = slowest(&cases);
    // Growth against the median, for cases with at least three runs, so one noisy run of a new
    // case does not lead the list.
    let growth = |c: &CaseTimes| c.last_ms as f64 / c.p50_ms.max(1) as f64;
    cases.retain(|c| c.runs >= 3 && c.last_ms > c.p50_ms);
    cases.sort_by(|a, b| growth(b).total_cmp(&growth(a)));
    cases.truncate(CASES);
    CaseLists {
        slowest,
        slowing: cases,
        read_at_ms: now_ms,
    }
}

/// The slowest of the machine and the slowest of each target, as one list. `cases` come slowest
/// first.
fn slowest(cases: &[CaseTimes]) -> Vec<CaseTimes> {
    let mut of_target: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    let kept = cases.iter().enumerate().filter(|(at, c)| {
        let before = of_target.entry((&c.project, &c.target)).or_default();
        *before += 1;
        *at < CASES || *before <= OF_TARGET
    });
    kept.map(|(_, c)| c.clone()).collect()
}

fn case_times(project: &str, c: &CaseStats) -> CaseTimes {
    CaseTimes {
        project: project.to_owned(),
        target: c.target.clone(),
        case_id: if c.whole {
            "(the whole command)".to_owned()
        } else {
            c.case_id.clone()
        },
        runs: count(c.stats.runs),
        last_ms: ms(c.stats.last_ms),
        previous_ms: c.stats.previous_ms.map(ms),
        p50_ms: ms(c.stats.p50_ms),
        p95_ms: ms(c.stats.p95_ms),
        last_status: c.last_status.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timed(project: &str, target: &str, last_ms: u64) -> CaseTimes {
        CaseTimes {
            project: project.into(),
            target: target.into(),
            case_id: format!("case {last_ms}"),
            runs: 3,
            last_ms,
            previous_ms: None,
            p50_ms: last_ms,
            p95_ms: last_ms,
            last_status: "passed".into(),
        }
    }

    #[test]
    fn a_fast_target_has_its_own_slowest_cases_beside_those_of_the_machine() {
        // Thirty slow cases in one target, ten fast ones in the target of the same name in
        // another project, and two in a small one.
        let mut cases: Vec<CaseTimes> = (0..30).map(|n| timed("p", "t", 9_000 + n)).collect();
        cases.extend((0..10).map(|n| timed("q", "t", 100 + n)));
        cases.extend([timed("q", "small", 5), timed("q", "small", 7)]);
        let list = case_lists(cases, 1).slowest;
        assert!(list.is_sorted_by_key(|c| std::cmp::Reverse(c.last_ms)));
        let of = |project: &str, target: &str| -> Vec<u64> {
            let mine = list
                .iter()
                .filter(|c| c.project == project && c.target == target);
            mine.map(|c| c.last_ms).collect()
        };
        assert_eq!(of("p", "t").len(), CASES, "its own are among the machine's");
        assert_eq!(of("q", "t"), [109, 108, 107, 106, 105, 104, 103]);
        assert_eq!(of("q", "small"), [7, 5], "all it has");
        // With many targets the list grows by a few for each, and by no more.
        let targets = 300;
        let names = (0..targets).flat_map(|n| (0..20).map(move |at| (n, at)));
        let mut many: Vec<CaseTimes> = names
            .map(|(n, at)| timed("p", &format!("t{n}"), 1_000 + n * 20 + at))
            .collect();
        many.reverse();
        let length = case_lists(many, 1).slowest.len();
        assert!((300 * OF_TARGET..=CASES + 300 * OF_TARGET).contains(&length));
    }
}
