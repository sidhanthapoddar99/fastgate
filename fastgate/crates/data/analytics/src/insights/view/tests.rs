use super::*;
use crate::Store;
use crate::commands::tests::{command, cost, keep};
use crate::insights::track::{FIXED_AFTER, Status};
use crate::insights::{NativeUnit, Observation, UnitKind, note, read, refresh};
use fastgate_store::{Home, ProjectId};
use std::cell::Cell;

const NOON: i64 = 1_797_076_800_000;

/// Runs a gate of `project` that ends after `at`, with this time of its one lint unit.
fn gate(home: &Home, project: &str, (id, at): (&str, i64), wall_ms: u64) {
    let seen = Observation {
        native_units: vec![NativeUnit {
            name: "unit".into(),
            kind: UnitKind::Lint,
            wall_ms,
        }],
        ..Observation::default()
    };
    note(home, &ProjectId::explicit(project).expect("an ID"), seen);
    let mut gate = command(id, NOON + at);
    gate.project = project.into();
    gate.command = "gate".into();
    gate.targets.push(cost("t", Ok(1)));
    keep(&mut Store::open(home).expect("a store"), &gate);
}

/// Six gates of `project` with a p95 more than twice the median.
fn varied(home: &Home, project: &str) {
    for (n, wall_ms) in (0..).zip([2_000, 2_000, 2_000, 2_000, 5_000, 5_000]) {
        gate(
            home,
            project,
            (&format!("{project}{n}"), n * 10_000),
            wall_ms,
        );
    }
}

fn codes(current: &Current) -> Vec<&str> {
    let found = current.snapshot.suggestions.iter();
    found.map(|one| one.code.as_str()).collect()
}

#[test]
fn a_view_shows_what_a_look_would_find_and_writes_nothing() {
    let dir = tempfile::tempdir().expect("temp");
    let home = Home::fixture(dir.path());
    let mut view = View::default();
    let none = view.read(home.root(), None, &|_| None).expect("read");
    assert!(none.is_empty());
    varied(&home, "p");
    varied(&home, "q");
    let asked = Cell::new(0);
    let config = |worktree: &Path| {
        assert_eq!(worktree, Path::new("/w"));
        asked.set(asked.get() + 1);
        Some(Configured::default())
    };
    let first = view.read(home.root(), None, &config).expect("read");
    let names: Vec<&str> = first.iter().map(|one| one.project.as_str()).collect();
    assert_eq!(names, ["p", "q"]);
    assert_eq!(codes(&first[0]), ["FG6915"]);
    let [entry] = &first[0].tracked[..] else {
        panic!("{:?}", first[0].tracked)
    };
    assert_eq!((entry.seen, entry.missing), (1, 0));
    let last = entry.last.as_ref().expect("the gate that ended last");
    assert_eq!(last.command, "p5");
    assert!(last.short_id.is_some());
    let project = ProjectId::explicit("p").expect("an ID");
    assert!(read(home.root(), &project).expect("read").is_none());

    // Nothing ran since, so nothing is worked out again.
    let again = view.read(home.root(), Some("p"), &config).expect("read");
    assert_eq!((again.len(), asked.get()), (1, 2));
    assert_eq!(again[0].tracked, first[0].tracked);

    // Once a look keeps them, the view shows the same.
    let kept = refresh(&home, &project, Configured::default()).expect("a look");
    let shown = view.read(home.root(), Some("p"), &config).expect("read");
    assert_eq!(asked.get(), 2);
    assert_eq!(shown[0].snapshot.suggestions, kept.suggestions);
    assert_eq!(shown[0].tracked, first[0].tracked);
}

#[test]
fn a_view_calls_one_fixed_when_enough_gates_ended_without_it() {
    let dir = tempfile::tempdir().expect("temp");
    let home = Home::fixture(dir.path());
    varied(&home, "p");
    let project = ProjectId::explicit("p").expect("an ID");
    refresh(&home, &project, Configured::default()).expect("a look");
    let mut view = View::default();
    let mut status = |gates: u32| {
        gate(
            &home,
            "p",
            (&format!("later{gates}"), 60_000 + i64::from(gates) * 10_000),
            5_000,
        );
        let current = view.read(home.root(), None, &|_| None).expect("read");
        (codes(&current[0]).len(), current[0].tracked[0].status)
    };
    let all: Vec<_> = (1..=FIXED_AFTER + 2).map(&mut status).collect();
    assert_eq!(
        all[0],
        (1, Status::NotStarted),
        "one quiet gate says nothing"
    );
    assert_eq!(all.last(), Some(&(0, Status::Fixed)));
}
