use super::*;
use crate::Store;
use crate::store::{MIGRATIONS, TEST_TIMES_SCHEMA};
use crate::timings::read::tests::{case, run, target};
use crate::timings::{CaseRow, Setup, SetupPart, TargetRow, TestTimes};
use fastgate_store::Area;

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
    let until = Instant::now() + Duration::from_secs(1);
    let sampled = read(dir.path(), "p", until).expect("history");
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
fn a_home_without_a_store_has_no_history_and_an_unreadable_one_says_so() {
    let dir = tempfile::tempdir().expect("temp dir");
    let until = Instant::now() + Duration::from_secs(1);
    let none = read(dir.path(), "p", until).expect("no store");
    assert!(none.targets.is_empty());
    let path = Area::Store.path(dir.path());
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("a home");
    std::fs::write(&path, b"this is not a SQLite store").expect("a file");
    assert!(read(dir.path(), "p", until).is_err());
}

#[test]
fn a_run_says_what_its_target_waited_and_an_older_store_says_nothing() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = Area::Store.path(dir.path());
    let before = MIGRATIONS.split_at(WAITS_SCHEMA as usize - 1).0;
    let waits = || {
        let until = Instant::now() + Duration::from_secs(1);
        let sampled = read(dir.path(), "p", until).expect("history");
        let runs = sampled.targets.first().map(|target| target.runs.clone());
        let runs = runs.unwrap_or_default().into_iter();
        runs.map(|run| (run.id, run.waits)).collect::<Vec<_>>()
    };
    let mut old = Store::open_at(&path, before).expect("the build before");
    old.batch(|tx| {
        tx.execute_batch(
            "INSERT INTO run (id, project, started_ms, worktree, width, over_full, fast_gate)
             VALUES ('old', 'p', 1, '/w', 4, 0, '0.7.0');
             INSERT INTO target_run (run_id, target, status, wall_ns)
             VALUES ('old', 't', 'passed', 2000000000);",
        )
    })
    .expect("an old row");
    drop(old);
    let old = ("old".to_owned(), Waits::default());
    assert_eq!(waits(), std::slice::from_ref(&old));

    let known = Waits {
        others: Some(Duration::from_millis(1_500)),
        broker: Some(Duration::ZERO),
    };
    let mut row = target(2);
    row.waits = known;
    let mut store = Store::open_at(&path, MIGRATIONS).expect("store");
    crate::timings::record(&mut store, &run("new", 2), &[row], &[], 20).expect("record");
    assert_eq!(waits(), [("new".to_owned(), known), old]);
}

/// Each part of it is kept or not by itself, and a store from before says none of them.
#[test]
fn a_run_says_where_the_time_of_its_tests_went_and_an_older_store_says_nothing() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = Area::Store.path(dir.path());
    let before = MIGRATIONS.split_at(TEST_TIMES_SCHEMA as usize - 1).0;
    let times = || {
        let until = Instant::now() + Duration::from_secs(1);
        let sampled = read(dir.path(), "p", until).expect("history");
        let runs = sampled.targets.first().map(|target| target.runs.clone());
        let runs = runs.unwrap_or_default().into_iter();
        runs.map(|run| (run.started_ms, run.tests))
            .collect::<Vec<_>>()
    };
    let mut old = Store::open_at(&path, before).expect("the build before");
    old.batch(|tx| {
        tx.execute_batch(
            "INSERT INTO run (id, project, started_ms, worktree, width, over_full, fast_gate)
             VALUES ('old', 'p', 1, '/w', 4, 0, '0.8.0');
             INSERT INTO target_run (run_id, target, status, wall_ns)
             VALUES ('old', 't', 'passed', 2000000000);",
        )
    })
    .expect("an old row");
    drop(old);
    let old = (1, TestTimes::default());
    assert_eq!(times(), std::slice::from_ref(&old));

    let setup = |most| Setup {
        setup: Duration::from_secs(9),
        tests: Duration::from_secs(3),
        most,
    };
    let last = Some(("a::last".to_owned(), Duration::ZERO));
    let most = SetupPart {
        name: "the fixture `db`".into(),
        took: Duration::from_secs(7),
        times: 40,
    };
    let known = [
        (last.clone(), None),
        (None, Some(setup(None))),
        (last, Some(setup(Some(most)))),
    ];
    let known = known.map(|(last, setup)| TestTimes { last, setup });
    let mut store = Store::open_at(&path, MIGRATIONS).expect("store");
    let mut expected = vec![old];
    for (at, tests) in (2..).zip(known) {
        let mut row = target(2);
        row.tests = tests.clone();
        let of = run(&format!("new {at}"), at);
        crate::timings::record(&mut store, &of, &[row], &[], 20).expect("record");
        expected.insert(0, (of.started_ms, tests));
    }
    assert_eq!(times(), expected);
}

#[test]
fn with_too_many_cases_each_target_keeps_the_times_of_its_newest_runs() {
    let of = |name: &str, secs| TargetRow {
        target: name.into(),
        ..target(secs)
    };
    let targets = [of("large", 9), of("small", 9)];
    let named = |target: &str, name: &str, ms| CaseRow {
        target: target.into(),
        ..case(name, ms)
    };
    let cases = |ms| {
        let large = ["a", "b", "c"].map(|name| named("large", name, ms));
        large.into_iter().chain([named("small", "d", ms)])
    };
    let dir = tempfile::tempdir().expect("temp dir");
    let mut store = Store::open_at(&Area::Store.path(dir.path()), MIGRATIONS).expect("store");
    // The newest run took 3 ms for each case, and the oldest 1 ms.
    for (id, at) in [("oldest", 1), ("old", 2), ("new", 3)] {
        let cases: Vec<CaseRow> = cases(at).collect();
        let of = run(id, i64::try_from(at).expect("small"));
        crate::timings::record(&mut store, &of, &targets, &cases, 20).expect("record");
    }
    let reader = open_reader_within(dir.path(), Duration::ZERO).expect("read");
    let reader = reader.expect("a store");
    let times = |room| {
        let targets = by_target(target_history(&reader, "p").expect("rows"));
        let until = Instant::now() + Duration::from_secs(20);
        let all = collect_cases(targets, &reader, (room, until)).expect("cases");
        all.into_iter()
            .map(|t| (t.case_runs, t.cases.into_iter().map(|c| c.millis).collect()))
            .collect::<Vec<(usize, Vec<Vec<u64>>)>>()
    };
    let every = vec![3, 2, 1];
    assert_eq!(
        times(12),
        [(3, vec![every.clone(); 3]), (3, vec![every.clone()])]
    );
    // One row less than all of them: only the large target has the times of one run less, and
    // the small one still has all of its own.
    assert_eq!(times(10), [(2, vec![vec![3, 2]; 3]), (3, vec![every])]);
    assert_eq!(times(3), [(1, vec![vec![3]; 3]), (0, vec![])]);
}
