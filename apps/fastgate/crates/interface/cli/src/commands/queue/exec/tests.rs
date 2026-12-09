use super::*;
use fastgate_base::amount::Amount;
use fastgate_queue::{Probe, Queue, Store};
use fastgate_schedule::Machine;
use fastgate_schedule::Request;
use fastgate_schedule::{Limits, Wait};

#[test]
fn the_command_never_starts_when_json_log_duplication_fails() {
    let dir = tempfile::tempdir().expect("working folder");
    let mut queue = Queue::new(
        Store::at(&dir.path().join("queue")).expect("queue"),
        Limits {
            reserve_cpu: Amount::Count(0),
            reserve_memory: Some(Amount::Count(0)),
            memory_floor: Amount::Count(1),
            disk_floor: Amount::Count(0),
            starve_after: std::time::Duration::from_secs(600),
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
                priority: Priority::Normal,
                ask: Ask {
                    threads_min: 1,
                    threads_max: 1,
                    memory: 1 << 20,
                    temp: None,
                    slots: Default::default(),
                    locks: Default::default(),
                    alone: false,
                },
                cap: Default::default(),
                expected_ms: None,
                memory_estimate: None,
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
        &argv,
        Destination::Log(
            &path,
            fastgate_store::logs::new_file(&path).expect("fixture log"),
        ),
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
