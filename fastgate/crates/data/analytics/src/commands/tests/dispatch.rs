use super::*;
use crate::timings::{
    Completion, dispatch_stats,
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
    ] {
        insert(&mut store, (id, tests(id)), wall, cpu);
    }
    let reader = Reader::open(&dir.path().join("store.sqlite"), MIGRATIONS).unwrap();
    let hints = dispatch_stats(&reader, "p", ["t", "busy", "idle", "untimed", "missing"]).unwrap();
    assert_eq!(hints.len(), 4);
    assert_eq!(hints["t"].wall, Duration::from_secs(5));
    assert_eq!(hints["t"].cpu_share.unwrap().get(), 2);
    assert_eq!(hints["busy"].cpu_share.unwrap().get(), 3);
    assert_eq!(hints["idle"].cpu_share.unwrap().get(), 1);
    assert_eq!(hints["untimed"].cpu_share, None);
    assert_eq!(hints["t"].cases.unwrap().get(), 3, "the most of a full run");
    assert_eq!(hints["busy"].cases, None);
    assert!(
        dispatch_stats(&reader, "unrelated", ["t"])
            .unwrap()
            .is_empty()
    );
}

fn insert(store: &mut Store, (id, tests): (&str, u64), wall: u64, cpu: Option<u64>) {
    let cases: Vec<_> = (0..tests).map(|n| case(&format!("c{n}"), n)).collect();
    let mut ran = run(id, NOON);
    let mut row = target(wall);
    match id {
        "partial" => row.completion = Completion::Stopped,
        "filtered" => ran.filter = Some("one".into()),
        "failed" => row.status = "failed".into(),
        "busy" | "idle" | "untimed" => row.target = id.into(),
        _ => {}
    }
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
    assert_eq!((hints["t"].cpu_share, hints["t"].cases), (None, None));
}
