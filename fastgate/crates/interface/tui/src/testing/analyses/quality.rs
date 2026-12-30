//! A small example with one shrinking week and one part without enough runs to time an edit.

use super::WEEK_MS;
use crate::analysis::{Analyzed, Others, Period, Says};
use fastgate_quality::{Amount, Code, Pair, Place, Week};
use std::collections::BTreeMap;

const FIRST: &str = "engine/src/tasks/dispatch/decisions/worker/queue/next_job.rs";
const SECOND: &str = "client/src/request.rs";

pub(super) fn answer(period: Period, empty: bool) -> Analyzed {
    let code = if empty {
        Code::default()
    } else {
        example(period)
    };
    let waits = BTreeMap::from([("engine".to_owned(), 41_000)]);
    Analyzed {
        says: Says::Code {
            period,
            code,
            waits,
        },
        skipped: Vec::new(),
        others: Others::default(),
    }
}

fn example(period: Period) -> Code {
    let mut places = vec![
        Place {
            path: FIRST.into(),
            part: "engine".into(),
            lines: 1_309,
            changes: 247,
            weeks: weeks(period, &[100, 700, -24, 22, 500]),
        },
        Place {
            path: SECOND.into(),
            part: "client".into(),
            lines: 1_237,
            changes: 255,
            weeks: weeks(period, &[600, -53]),
        },
    ];
    places.extend((1..=9).map(|n| Place {
        path: format!("engine/src/task_{n}.rs"),
        part: "engine".into(),
        lines: 100,
        changes: 1,
        weeks: weeks(period, &[10]),
    }));
    Code {
        commits: 358,
        parts: vec!["client".into(), "engine".into()],
        places,
        pairs: vec![Pair {
            paths: [FIRST.into(), SECOND.into()],
            together: 21,
            changes: [39, 25],
        }],
        code: amount(period, 315, 33_460, &[100, 700, -24, 622, 537]),
        tests: amount(period, 87, 9_152, &[320, -47]),
        ..Code::default()
    }
}

fn amount(period: Period, files: usize, lines: u64, changes: &[i64]) -> Amount {
    Amount {
        files,
        lines,
        weeks: weeks(period, changes),
    }
}

fn weeks((from, until): Period, changes: &[i64]) -> Vec<Week> {
    let mut end = until;
    let mut newest = changes.iter().rev();
    let mut weeks = Vec::new();
    while end > from {
        end = (end - WEEK_MS).max(from);
        let change = newest.next().copied().unwrap_or(0);
        weeks.push(Week {
            start_ms: end,
            added: change.max(0) as u64,
            removed: change.min(0).unsigned_abs(),
        });
    }
    weeks.reverse();
    weeks
}
