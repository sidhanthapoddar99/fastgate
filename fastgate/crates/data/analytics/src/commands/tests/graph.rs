//! What the run graph would have done beside the passes: a row for each case that somebody has to
//! look at, sums for all others, and nothing in a store of an older build.

use super::*;
use crate::commands::{Added, Alike, Beside, GraphBeside, graphs_beside};
use crate::store::GRAPH_SCHEMA;
use std::collections::BTreeMap;

fn secs(n: u64) -> Option<Duration> {
    Some(Duration::from_secs(n))
}

/// A target of which both say `result`, which ran so many seconds.
pub(super) fn beside(target: &str, result: &str, ran: Option<u64>) -> Beside {
    Beside {
        kind: "test".into(),
        target: target.into(),
        result: result.into(),
        ran: ran.is_some(),
        time: ran.map(Duration::from_secs),
        core: ran.map(|n| Duration::from_secs(2 * n)),
        ..Beside::default()
    }
}

pub(super) fn ended(target: &str, result: &str, ended: &str) -> Beside {
    Beside {
        origin: Some("0-1".into()),
        ended: Some(ended.into()),
        ..beside(target, result, Some(5))
    }
}

fn not_compared(target: &str, ran: Option<u64>, why: &str) -> Beside {
    Beside {
        why: Some(why.into()),
        ..beside(target, Beside::NOT_COMPARED, ran)
    }
}

fn write(store: &mut Store, command: &Command, beside: &[Beside]) {
    let ended = Ended {
        command: Some(command),
        beside,
        ..Ended::default()
    };
    record_ended(store, ended).expect("record");
}

fn kept(dir: &Path) -> BTreeMap<String, GraphBeside> {
    let reader = Reader::open(&dir.join("store.sqlite"), MIGRATIONS).expect("reader");
    graphs_beside(&reader, (0, NOON + DAY)).expect("read")
}

fn added(seconds: u64, times: u64) -> Added {
    Added {
        known: Duration::from_secs(seconds),
        times,
    }
}

fn alike(result: &str, ran: bool, times: u64, time: Added, core: Added) -> Alike {
    Alike {
        kind: "test".into(),
        result: result.into(),
        ran,
        why: None,
        times,
        time,
        core,
    }
}

#[test]
fn only_what_somebody_has_to_look_at_has_a_row_of_its_own() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let checked = ended("sampled", Beside::BOTH_REUSE, Beside::SAME);
    let wrong = Beside {
        part: Some("one".into()),
        why: Some("another tools".into()),
        ..ended("wrong", Beside::ONLY_GRAPH_REUSES, Beside::WRONG_GREEN)
    };
    let slower = beside("slower", Beside::ONLY_PASSES_REUSE, None);
    let stopped = Beside {
        time: None,
        core: None,
        ..beside("stopped", Beside::BOTH_RUN, Some(0))
    };
    let rows = [
        beside("a", Beside::BOTH_RUN, Some(3)),
        Beside {
            why: Some("nobody has run it".into()),
            ..beside("b", Beside::BOTH_RUN, Some(4))
        },
        stopped,
        Beside {
            kind: "lint".into(),
            ..beside("ruff", Beside::BOTH_RUN, Some(1))
        },
        wrong.clone(),
        slower.clone(),
        checked.clone(),
        not_compared("c", Some(7), "chosen cases"),
        not_compared("d", Some(8), "chosen cases"),
        not_compared("e", None, "chosen cases"),
        not_compared("f", Some(9), "no answer"),
    ];
    write(&mut store, &command("a", NOON), &rows);
    write(&mut store, &command("silent", NOON), &[]);
    let kept = kept(dir.path());
    assert_eq!(kept.len(), 1, "a command that says nothing has none");
    let lint = Alike {
        kind: "lint".into(),
        ..alike(Beside::BOTH_RUN, true, 1, added(1, 1), added(2, 1))
    };
    let because = |why: &str, of: Alike| Alike {
        why: Some(why.into()),
        ..of
    };
    let none = Beside::NOT_COMPARED;
    let expected = GraphBeside {
        alone: vec![checked, slower, wrong],
        alike: vec![
            lint,
            alike(Beside::BOTH_RUN, true, 3, added(7, 2), added(14, 2)),
            because(
                "chosen cases",
                alike(none, false, 1, added(0, 0), added(0, 0)),
            ),
            because(
                "chosen cases",
                alike(none, true, 2, added(15, 2), added(30, 2)),
            ),
            because("no answer", alike(none, true, 1, added(9, 1), added(18, 1))),
        ],
    };
    assert_eq!(kept["a"], expected);
}

#[test]
fn a_red_row_is_never_lost_to_another_one_of_the_same_name() {
    let dir = tempfile::tempdir().expect("temp");
    let red = ended("t", Beside::ONLY_GRAPH_REUSES, Beside::WRONG_GREEN);
    let green = ended("t", Beside::ONLY_GRAPH_REUSES, Beside::SAME);
    let mut store = open(dir.path());
    write(&mut store, &command("a", NOON), &[red.clone(), green]);
    assert_eq!(kept(dir.path())["a"].alone, [red]);
}

#[test]
fn what_never_started_took_no_time_and_asks_no_pass_for_it() {
    let dir = tempfile::tempdir().expect("temp");
    let never = Beside {
        ran: false,
        ..beside("t", Beside::BOTH_RUN, Some(0))
    };
    write(&mut open(dir.path()), &command("a", NOON), &[never]);
    let none = alike(Beside::BOTH_RUN, false, 1, added(0, 1), added(0, 1));
    assert_eq!(kept(dir.path())["a"].alike, [none]);
}

#[test]
fn what_a_pass_answered_is_worth_the_time_that_it_took_when_it_ran() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let mut fresh = command("a", NOON);
    fresh.command = "gate".into();
    fresh.targets.push(cost("t", Ok(5)));
    let unit = UnitCost {
        step: "lint".into(),
        unit: "t".into(),
        status: "passed".into(),
        reused: false,
        time: secs(9),
        why_ran: None,
    };
    fresh.units = vec![unit.clone()];
    keep(&mut store, &fresh);
    let mut again = command("b", NOON + 1);
    again.command = "gate".into();
    again.reused = vec![Reused {
        target: "t".into(),
        origin: "a".into(),
        saved: None,
    }];
    again.units = vec![UnitCost {
        reused: true,
        time: None,
        ..unit
    }];
    let of_lint = Beside {
        kind: "lint".into(),
        ..beside("t", Beside::ONLY_PASSES_REUSE, None)
    };
    let of_part = Beside {
        part: Some("one".into()),
        ..beside("t", Beside::ONLY_PASSES_REUSE, None)
    };
    let rows = [beside("t", Beside::BOTH_REUSE, None), of_lint, of_part];
    write(&mut store, &again, &rows);
    let kept = &kept(dir.path())["b"];
    assert_eq!(
        kept.alike,
        [alike(
            Beside::BOTH_REUSE,
            false,
            1,
            added(3, 1),
            added(0, 0)
        )]
    );
    let times: Vec<_> = (kept.alone.iter())
        .map(|row| (row.kind.as_str(), row.time))
        .collect();
    let known = [("lint", secs(9)), ("test", None)];
    assert_eq!(times, known, "nobody knows the time of one part");
}

#[test]
fn an_older_build_shares_the_store_and_says_nothing_of_the_graph() {
    let steps = MIGRATIONS.split_at(GRAPH_SCHEMA as usize - 1).0;
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("store.sqlite");
    let old = || Store::open_at(&path, steps).expect("the build before");
    let rows = [
        beside("a", Beside::BOTH_RUN, Some(3)),
        ended("b", Beside::ONLY_GRAPH_REUSES, Beside::RED),
    ];
    write(&mut old(), &command("old", NOON), &rows);
    assert!(kept(dir.path()).is_empty(), "read without a change");
    write(&mut open(dir.path()), &command("ours", NOON + 1), &rows);
    write(&mut old(), &command("theirs", NOON + 2), &rows);
    let said: Vec<String> = kept(dir.path()).into_keys().collect();
    assert_eq!(said, ["ours"]);
}

#[test]
fn the_rows_go_with_their_command_and_an_export_carries_them() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let rows = [
        beside("a", Beside::BOTH_RUN, Some(3)),
        ended("b", Beside::ONLY_GRAPH_REUSES, Beside::RED),
    ];
    write(&mut store, &command("a", NOON), &rows);
    let reader = Reader::open(&dir.path().join("store.sqlite"), MIGRATIONS).expect("reader");
    let (theirs, unknown) = periods::imported(&periods::dumped(&reader));
    assert_eq!(unknown, [""; 0]);
    let there = graphs_beside(&theirs, (0, i64::MAX)).expect("read");
    assert_eq!(there, kept(dir.path()));
    assert_eq!(there["a"].alone.len() + there["a"].alike.len(), 2);

    for day in 1..=i64::from(KEEP_DAYS) {
        keep(&mut store, &command(&day.to_string(), NOON + day * DAY));
    }
    cleared(&mut store, i64::from(KEEP_DAYS));
    let left = "SELECT (SELECT count(*) FROM command_graph)
                    || ' ' || (SELECT count(*) FROM command_graph_alike)";
    assert_eq!(one::<String>(dir.path(), left), "0 0");
}

#[test]
fn a_period_holds_what_started_in_it() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let rows = [beside("a", Beside::BOTH_RUN, Some(3))];
    for (id, at) in [("a", NOON), ("b", NOON + 10), ("c", NOON + 20)] {
        write(&mut store, &command(id, at), &rows);
    }
    let reader = Reader::open(&dir.path().join("store.sqlite"), MIGRATIONS).expect("reader");
    let found = graphs_beside(&reader, (NOON + 1, NOON + 20)).expect("read");
    assert_eq!(found.into_keys().collect::<Vec<_>>(), ["b"]);
}
