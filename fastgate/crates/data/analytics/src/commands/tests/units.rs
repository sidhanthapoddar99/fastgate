//! The units of a gate's steps, and how many uncommitted files a command had, in a store that an
//! older build shares.

use super::*;
use crate::commands::{UnitCost, WhyRan, unit_times};
use crate::store::UNITS_SCHEMA;

fn unit(name: &str, status: &str, seconds: Option<u64>) -> UnitCost {
    UnitCost {
        step: "lint".into(),
        unit: name.into(),
        status: status.into(),
        reused: false,
        time: seconds.map(Duration::from_secs),
        why_ran: None,
    }
}

fn answered(name: &str) -> UnitCost {
    UnitCost {
        reused: true,
        ..unit(name, "passed", None)
    }
}

fn gate(id: &str, at: i64, units: Vec<UnitCost>) -> Command {
    let mut c = command(id, at);
    c.command = "gate".into();
    c.uncommitted = Some(0);
    c.units = units;
    c
}

/// Each command with its uncommitted files and its units, the newest first.
fn kept(dir: &Path) -> Vec<(String, Option<u32>, Vec<UnitCost>)> {
    let reader = Reader::open(&dir.join("store.sqlite"), MIGRATIONS).expect("reader");
    let read = read(&reader, NOW, (Listing::all(20), 5)).expect("read");
    let commands = read.expect("kept").commands.into_iter();
    commands.map(|c| (c.id, c.uncommitted, c.units)).collect()
}

#[test]
fn a_unit_that_a_pass_answered_has_the_time_of_its_last_green_run() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let why = WhyRan {
        why: WhyRan::CHANGED.into(),
        changed: vec!["environment".into(), "files".into()],
        name: Some("PATH".into()),
    };
    let first = vec![
        UnitCost {
            why_ran: Some(why),
            ..unit("py", "passed", Some(9))
        },
        UnitCost {
            step: "typecheck".into(),
            ..unit("web", "passed", Some(4))
        },
    ];
    keep(&mut store, &gate("1", NOON, first.clone()));
    let red = vec![unit("py", "failed", Some(2)), unit("web", "not_run", None)];
    keep(&mut store, &gate("2", NOON + 1, red.clone()));
    keep(
        &mut store,
        &gate("3", NOON + 2, vec![answered("py"), answered("web")]),
    );
    keep(&mut store, &gate("4", NOON + 3, vec![answered("py")]));
    let py = UnitCost {
        time: Some(Duration::from_secs(9)),
        ..answered("py")
    };
    // Nobody ran the lint of `web` green, and its typecheck is another unit.
    let web = answered("web");
    let named = |id: &str, units: Vec<UnitCost>| (id.to_owned(), Some(0), units);
    let all = [
        named("4", vec![py.clone()]),
        named("3", vec![py, web]),
        named("2", red),
        named("1", first),
    ];
    assert_eq!(kept(dir.path()), all);
}

#[test]
fn a_units_time_is_that_of_its_step_in_the_newest_gate_that_ran_it_green() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let typed = UnitCost {
        step: "typecheck".into(),
        ..unit("web", "passed", Some(4))
    };
    let first = vec![unit("py", "passed", Some(9)), typed];
    keep(&mut store, &gate("1", NOON, first));
    keep(
        &mut store,
        &gate("2", NOON + 1, vec![unit("py", "passed", Some(7))]),
    );
    let later = vec![unit("py", "failed", Some(1)), unit("web", "not_run", None)];
    keep(&mut store, &gate("3", NOON + 2, later));
    let reader = Reader::open(&dir.path().join("store.sqlite"), MIGRATIONS).expect("reader");
    for (project, step, seconds) in [
        ("p", "lint", [None, Some(7)]),
        ("p", "typecheck", [Some(4), None]),
        ("another", "lint", [None, None]),
    ] {
        let times = unit_times(&reader, (project, step), ["web", "py"]).expect("times");
        let known = seconds.map(|time| time.map(Duration::from_secs));
        assert_eq!(times, known, "{project} {step}");
    }
}

#[test]
fn an_older_build_shares_the_store_and_its_gates_do_not_say() {
    let steps = MIGRATIONS.split_at(UNITS_SCHEMA as usize - 1).0;
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("store.sqlite");
    let old = || Store::open_at(&path, steps).expect("the build before");
    let units = || vec![unit("py", "passed", Some(9))];
    keep(&mut old(), &gate("old", NOON, units()));
    let silent = |id: &str| (id.to_owned(), None, Vec::new());
    assert_eq!(kept(dir.path()), [silent("old")], "read without a change");
    keep(&mut open(dir.path()), &gate("ours", NOON + 1, units()));
    keep(&mut old(), &gate("theirs", NOON + 2, units()));
    let ours = ("ours".to_owned(), Some(0), units());
    assert_eq!(kept(dir.path()), [silent("theirs"), ours, silent("old")]);
    let reader = Reader::open(&path, steps).expect("the build before reads");
    let read = read(&reader, NOW, (Listing::all(5), 5)).expect("read");
    assert_eq!(read.expect("kept").commands.len(), 3);
}
