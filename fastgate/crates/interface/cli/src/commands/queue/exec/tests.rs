use super::*;
use fastgate_base::amount::Amount;
use fastgate_queue::{Probe, Store};
use fastgate_schedule::{Limits, Machine};

#[test]
fn the_command_never_starts_when_json_log_duplication_fails() {
    let dir = tempfile::tempdir().expect("working folder");
    let mut queue = Queue::new(
        Store::at(&dir.path().join("queue")).expect("queue"),
        Limits {
            reserve_cpu: Amount::Count(0),
            reserve_memory: Some(Amount::Count(0)),
            memory_floor: Amount::Count(1),
            disk_floor: Amount::Count(0).into(),
            starve_after: std::time::Duration::from_secs(600),
            lends: false,
        },
    );
    queue.scopes = false;
    queue.probe = Probe::Fixed(Machine::fixed(4, 8 << 30, 8 << 30));
    let mut lease = queue
        .admit(
            Request {
                run: RunId::new("io-error").expect("id"),
                project: "p".into(),
                worktree: dir.path().into(),
                target: "t".into(),
                class: Class::Suite,
                ask: Ask::resources(1, 1 << 20),
                cap: Default::default(),
                expected_ms: None,
                pace: None,
                builds: None,
                checkout_cap: Default::default(),
            },
            Wait::No,
            &mut |_| {},
        )
        .expect("admitted");
    let marker = dir.path().join("ran");
    let argv = ["touch".into(), marker.clone().into_os_string()];
    let path = dir.path().join("out");
    let d = launch(
        &mut lease,
        &queue.limits,
        &argv,
        Some((
            fastgate_store::logs::new_file(&path).expect("fixture log"),
            path,
        )),
        StartWait::No,
        &Interrupt::catch().expect("foreground signal handler"),
        |_| Err(std::io::Error::other("duplicate descriptor failed")),
    )
    .expect_err("log duplication must fail before spawn");
    assert_eq!(d.0[0].code.id, code::QUEUE_IO.id);
    assert!(d.0[0].cause.contains("duplicate descriptor failed"));
    let record = queue
        .store
        .launch_record(lease.run())
        .expect("record")
        .expect("lease");
    assert_eq!(record.stage, fastgate_queue::store::Stage::Admitted);
    assert!(!marker.exists());
}

fn summary(ended: &Ended, exit_code: Option<i32>) -> Outcome {
    let report = Report {
        run: RunId::new("summary").expect("id"),
        project: "p".into(),
        target: "t".into(),
        class: Class::Edit,
        priority: Priority::Normal,
        threads: 2,
        memory: 384 << 20,
        requested: Requested {
            threads_min: 1,
            threads_max: 2,
            memory: 384 << 20,
        },
        waited_ms: 850,
        wall_ms: 4_200,
        ended: "exited",
        exit_code,
        signal: None,
        measured: None,
        expected_ms: None,
        handoff_wait: None,
        left: 0,
        output: None,
    };
    outcome(report, ended, &["/bin/true".into()], Vec::new()).expect("an outcome")
}

#[test]
fn a_kill_at_the_memory_budget_is_named_as_one() {
    let killed = Ended::Retired("memory budget exceeded: 3 GiB over 1 GiB".into());
    let found = summary(&killed, None).all_diagnostics(false);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].code.id, code::MEMORY_BUDGET_KILLED.id);
}

#[test]
fn the_summary_writes_its_waits_and_bytes_in_the_one_shape_every_view_uses() {
    let out = summary(&Ended::Exited(Default::default()), Some(0));
    assert_eq!(
        out.parts().0,
        "run summary ran `true` with 2 threads and 384.0 MiB after waiting 850ms: exited 0 in 4.2s\n"
    );
}
