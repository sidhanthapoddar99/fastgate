use super::*;
use crate::timings::{
    CaseRow, Completion, dispatch_stats, filtered_pass,
    fixtures::{case, run, target},
};

#[test]
fn dispatch_stats_join_only_measured_full_passes_of_this_target() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path());
    // A run of a filter and a stopped one have only a part of the tests.
    let tests = |id: &str| match id {
        "service" => 3,
        "failed" => 2,
        "partial" | "filtered" => 9,
        "sleeps" => 5,
        _ => 0,
    };
    for (id, wall, cpu) in [
        ("service", 5, Some(6)),
        ("busy", 3, Some(9)),
        ("partial", 90, Some(900)),
        ("filtered", 90, Some(900)),
        ("failed", 6, Some(70)),
        ("unknown", 4, None),
        ("idle", 3, Some(0)),
        ("untimed", 3, None),
        ("sleeps", 4, Some(1)),
    ] {
        insert(&mut store, (id, tests(id)), wall, cpu);
    }
    let reader = Reader::open(&dir.path().join("store.sqlite"), MIGRATIONS).unwrap();
    let targets = ["t", "busy", "idle", "untimed", "sleeps", "missing"].map(|name| (name, false));
    let hints = dispatch_stats(&reader, "p", targets).unwrap();
    assert_eq!(hints.len(), 5);
    assert_eq!(hints["t"].wall, Duration::from_secs(5));
    let work = |target: &str| hints[target].work.as_secs();
    assert_eq!(work("t"), 6, "the middle one of 4, 6 and 6");
    assert_eq!(work("busy"), 9, "its core time");
    assert_eq!((work("idle"), work("untimed")), (3, 3), "its wall time");
    assert_eq!(
        work("sleeps"),
        1 + 2 + 3 + 4,
        "its tests, which ran at once"
    );
    assert_eq!(hints["t"].cases.unwrap().get(), 3, "the most of a full run");
    assert_eq!(hints["busy"].cases, None);
    assert!(
        dispatch_stats(&reader, "unrelated", [("t", false)])
            .unwrap()
            .is_empty()
    );
}

#[test]
fn filtered_pass_pairs_cpu_with_the_fastest_complete_matching_run() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path());
    insert(&mut store, ("whole", 0), 1, Some(1));
    insert(&mut store, ("filtered", 0), 4, Some(48));
    insert(&mut store, ("narrow", 0), 38, Some(37));
    insert(&mut store, ("cut", 0), 2, Some(9));
    insert(&mut store, ("no_cpu", 0), 3, None);
    let reader = Reader::open(&dir.path().join("store.sqlite"), MIGRATIONS).unwrap();
    let got = |p, t, f| filtered_pass(&reader, p, t, f).unwrap();
    let secs = Duration::from_secs;
    assert_eq!(got("p", "t", "one"), Some((secs(4), secs(48))));
    assert_eq!(got("p", "t", "two"), None);
    assert_eq!(got("p", "else", "one"), None);
    assert_eq!(got("q", "t", "one"), None);
}

fn insert(store: &mut Store, (id, tests): (&str, u64), wall: u64, cpu: Option<u64>) {
    let mut ran = run(id, NOON);
    let mut row = target(wall);
    match id {
        "partial" => row.completion = Completion::Stopped,
        "filtered" | "narrow" | "no_cpu" => ran.filter = Some("one".into()),
        "cut" => {
            ran.filter = Some("one".into());
            row.completion = Completion::Stopped;
        }
        "failed" => row.status = "failed".into(),
        "busy" | "idle" | "untimed" | "sleeps" => row.target = id.into(),
        _ => {}
    }
    let cases = (0..tests).map(|n| CaseRow {
        target: row.target.clone(),
        ..case(&format!("c{n}"), 1000 * n)
    });
    let cases: Vec<_> = cases.collect();
    let mut cmd = command(id, NOON);
    let mut t = cost(&row.target, Ok(0));
    // The command's JSON duration may be rounded independently of the run ledger.
    t.wall = row.wall + Duration::from_nanos(1);
    if let Some(cpu) = cpu {
        t.cpu = Ok(Busy {
            cpu: Duration::from_secs(cpu),
            waiting: None,
        });
    }
    cmd.targets.push(t);
    let runs = [(ran, std::slice::from_ref(&row), cases.as_slice())];
    record_ended(
        store,
        Ended {
            runs: &runs,
            command: Some(&cmd),
            ..Ended::default()
        },
    )
    .unwrap();
}

#[test]
fn dispatch_stats_before_command_costs_still_have_wall_time() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.sqlite");
    let mut store = Store::open_at(&path, &MIGRATIONS[..8]).unwrap();
    store
        .batch(|tx| {
            tx.execute_batch(
                "INSERT INTO run (id, project, started_ms, worktree, width, over_full, fast_gate)
         VALUES ('r', 'p', 1, '/w', 4, 0, '0');
         INSERT INTO target_run (run_id, target, status, wall_ns, completion)
         VALUES ('r', 't', 'passed', 123, 'complete');",
            )
        })
        .unwrap();
    let reader = Reader::open(&path, MIGRATIONS).unwrap();
    let hints = dispatch_stats(&reader, "p", [("t", false)]).unwrap();
    assert_eq!(hints["t"].wall, Duration::from_nanos(123));
    assert_eq!((hints["t"].work, hints["t"].cases), (hints["t"].wall, None));
}

/// The numbers are those of a real run, whose one target took 153 s.
#[test]
fn a_part_takes_as_long_as_its_tests() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path());
    let test = |name: &str, ms| CaseRow {
        target: "t".into(),
        ..case(name, ms)
    };
    let cases = [
        test("helpers::helpers", 153_000),
        test("controllers::one", 50_000),
        test("controllers::a::two", 6_000),
        test("origin::origin", 100),
    ];
    let rows = [target(153)];
    let runs = [(run("r", NOON), rows.as_slice(), cases.as_slice())];
    let ended = Ended {
        runs: &runs,
        ..Ended::default()
    };
    record_ended(&mut store, ended).unwrap();
    let reader = Reader::open(&dir.path().join("store.sqlite"), MIGRATIONS).unwrap();
    let hint = |has_parts| {
        let mut hints = dispatch_stats(&reader, "p", [("t", has_parts)]).unwrap();
        hints.remove("t").unwrap()
    };
    assert_eq!(hint(true).work.as_millis(), 209_100);
    let parts = hint(true).parts.into_iter();
    let parts: Vec<_> = parts.map(|(name, time)| (name, time.as_millis())).collect();
    let expected = [
        ("controllers", 56_000),
        ("helpers", 153_000),
        ("origin", 100),
    ];
    assert_eq!(parts, expected.map(|(name, ms)| (name.to_owned(), ms)));
    assert!(
        hint(false).parts.is_empty(),
        "a test may have `::` in its name"
    );
}
