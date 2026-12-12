use super::*;
use crate::Store;
use crate::timings::read::tests::{case, run, target};

#[test]
fn case_growth_and_width_use_only_comparable_complete_runs_of_one_project() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut store = Store::open_at(&Area::Store.path(dir.path()), MIGRATIONS).expect("store");
    let mut other_width = run("other-width", 2);
    other_width.width = 8;
    let mut filtered = run("filtered", 3);
    filtered.filter = Some("partial".into());
    let mut other_project = run("other-project", 5);
    other_project.project = "other".into();
    for row in [
        run("old", 1),
        other_width,
        filtered,
        run("new", 4),
        other_project,
    ] {
        let duration = if row.id == "new" { 8 } else { 3 };
        crate::timings::record(
            &mut store,
            &row,
            &[target(duration)],
            &[case("current", duration)],
            20,
        )
        .expect("record");
    }
    let sampled = read(
        dir.path(),
        "p",
        Instant::now() + Duration::from_secs(1),
        false,
        &[],
    )
    .expect("history");
    let [target] = sampled.targets.as_slice() else {
        panic!("one target")
    };
    assert_eq!(target.width, Some(4));
    assert_eq!(
        target
            .runs
            .iter()
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>(),
        ["new", "old"]
    );
    assert_eq!(target.cases[0].millis, [8, 3]);
}

#[test]
fn a_checked_live_sample_is_newest_and_never_writes_or_credits_a_duplicate() {
    let dir = tempfile::tempdir().unwrap();
    let targets = [target(6)];
    let cases = [case("case", 6_000)];
    let pending = [CurrentRun {
        id: "fresh",
        width: 4,
        filtered: false,
        over_full: false,
        targets: &targets,
        cases: &cases,
    }];
    let check = || {
        read(
            dir.path(),
            "p",
            Instant::now() + Duration::from_secs(2),
            false,
            &pending,
        )
        .unwrap()
    };
    let current = check();
    assert_eq!(current.targets[0].cases[0].millis, [6_000]);
    assert!(!Area::Store.path(dir.path()).exists());

    let mut store = Store::open_at(&Area::Store.path(dir.path()), MIGRATIONS).unwrap();
    for run in [run("old", 1), run("fresh", 2)] {
        crate::timings::record(&mut store, &run, &[target(2)], &[case("case", 2_000)], 20).unwrap();
    }
    let with_store = check();
    assert_eq!(with_store.targets[0].cases[0].millis, [6_000, 2_000]);
}
