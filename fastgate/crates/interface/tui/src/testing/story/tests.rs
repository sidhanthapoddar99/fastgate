//! What the model makes of the story, whose numbers can be checked by hand.

use super::*;
use crate::model::causes::{cause_rows, failing};
use crate::model::speed::{Change, speed_rows};
use crate::model::totals::{Range, days, parts, target_threads, threads_busy, total};
use fastgate_status::CauseState;

const WEEK: Range = Range::Week;

#[test]
fn each_target_has_its_usual_time_and_its_change() {
    let rows = speed_rows(&commands(), None, WEEK);
    let row = |target: &str| rows.iter().find(|r| r.target == target).expect("a row");
    let usual = |target: &str| {
        let r = row(target);
        (
            r.usual.unwrap() / 1000,
            r.slow.unwrap() / 1000,
            r.totals.runs,
            r.totals.saved_ms.known / 60_000,
        )
    };
    assert_eq!(usual("fastgate"), (172, 250, 63, 125));
    assert_eq!(usual("api"), (140, 185, 52, 70));
    assert_eq!(usual("vector"), (104, 122, 14, 48));
    assert_eq!(usual("web"), (58, 91, 31, 22));
    assert_eq!(usual("build"), (8, 9, 12, 10));
    let slower = |by: u64, pct| Change::Slower { by: by * 1000, pct };
    assert_eq!(row("fastgate").change, slower(41, 31));
    assert_eq!(row("api").change, slower(25, 22));
    assert_eq!(row("vector").change, Change::Faster { by: 7_000, pct: 6 });
    assert_eq!(row("web").change, Change::Same);
    let threads = target_threads(&row("fastgate").totals).show(crate::fmt::threads);
    assert_eq!(threads, "14.2");
}

#[test]
fn what_was_saved_and_how_busy_the_threads_were() {
    let c = commands();
    let week = total(days(&c, None, WEEK.window()));
    assert_eq!(week.saved_ms.known, 24_000_000, "6h 40m");
    let (p, unknown) = parts(&c, None, WEEK.window());
    assert_eq!(
        threads_busy(&week, &p, unknown).show(crate::fmt::threads),
        "8.9"
    );
}

#[test]
fn the_causes_stand_as_the_errors_page_counts_them() {
    let c = commands();
    let rows = cause_rows(c.causes.iter());
    assert_eq!((c.causes.len(), rows.len(), failing(&rows)), (18, 18, 2));
    let state = |now| rows.iter().filter(|r| r.now() == now).count();
    assert_eq!(
        (state(CauseState::NotRun), state(CauseState::Sometimes)),
        (1, 2)
    );
}
