use super::*;
use crate::timings::{
    CaseRow, Completion, dispatch_stats,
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
    let targets = ["t", "busy", "idle", "untimed", "sleeps", "missing"];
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
        dispatch_stats(&reader, "unrelated", ["t"])
            .unwrap()
            .is_empty()
    );
}

fn insert(store: &mut Store, (id, tests): (&str, u64), wall: u64, cpu: Option<u64>) {
    let mut ran = run(id, NOON);
    let mut row = target(wall);
    match id {
        "partial" => row.completion = Completion::Stopped,
        "filtered" => ran.filter = Some("one".into()),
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
    let hints = dispatch_stats(&reader, "p", ["t"]).unwrap();
    assert_eq!(hints["t"].wall, Duration::from_nanos(123));
    assert_eq!((hints["t"].work, hints["t"].cases), (hints["t"].wall, None));
}
