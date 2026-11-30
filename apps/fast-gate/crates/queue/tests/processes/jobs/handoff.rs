use super::{helper, serial};
use fast_gate_queue::jobs::invocation::Close;
use fast_gate_queue::jobs::lifecycle::{AdmittedJob, Handoff, Job, Phase, Verdict};
use fast_gate_queue::model::Registration;
use fast_gate_queue::store::JobLedger;
use fast_gate_queue::{Class, Ended, JobAdmission, Launch, Queue, Request, RunId, RunState};
use std::path::Path;
use std::time::{Duration, Instant};

fn admitted(root: &Path) -> (Queue, JobLedger, Registration, AdmittedJob) {
    let (mut q, ledger, invocation) = invocation(root);
    q.scopes = false;
    let lease = sibling(&q, &ledger, &invocation, root, "leaf");
    (q, ledger, invocation, lease)
}

fn invocation(root: &Path) -> (Queue, JobLedger, Registration) {
    std::fs::write(root.join("meminfo"), "MemAvailable: 33554432 kB\n").unwrap();
    let mut q = helper::queue(root);
    let ledger = q.store.activate_jobs().unwrap();
    q.store = ledger.store().unwrap();
    let invocation = ledger
        .register_invocation(RunId::new("invocation").unwrap(), root)
        .unwrap();
    (q, ledger, invocation)
}

fn sibling(
    queue: &Queue,
    ledger: &JobLedger,
    invocation: &Registration,
    root: &Path,
    name: &str,
) -> AdmittedJob {
    let (request, ready) = ready(ledger, invocation, root, name);
    queue.admit_job(request, &ready, &mut |_| {}).unwrap()
}

fn ready(ledger: &JobLedger, invocation: &Registration, root: &Path, name: &str) -> (Request, Job) {
    let mut request = helper::request(name, "p", Class::Suite, 1);
    request.worktree = root.to_path_buf();
    let id = request.run.clone();
    ledger
        .register_job(
            id.clone(),
            invocation.clone(),
            "view".into(),
            Instant::now() + Duration::from_secs(20),
        )
        .unwrap();
    let ready = ledger.ready_job(&id, invocation).unwrap();
    (request, ready)
}

#[test]
fn the_live_launcher_checks_the_input_and_consumes_one_handoff() {
    let _one = serial();
    let dir = tempfile::tempdir().unwrap();
    let (queue, ledger, invocation, mut job) = admitted(dir.path());
    let run = job.grant().registration.run;
    let argv = ["touch".into(), dir.path().join("ran").into_os_string()];
    assert!(
        job.launch("other-view", &argv, |_| panic!("foreign view"))
            .is_err()
    );
    assert!(matches!(
        ledger.job(&run, &invocation).unwrap().phase(),
        Phase::Admitted {
            handoff: Handoff::Pending,
            ..
        }
    ));

    let Launch::Started(started) = job.launch("view", &argv, |_| {}).unwrap() else {
        panic!("unexpected cancellation");
    };
    helper::command_pid(&started);
    assert!(
        job.launch("view", &argv, |_| panic!("replayed handoff"))
            .is_err()
    );
    let launch = queue.store.launch_record(&run).unwrap().unwrap();
    let ack = queue.store.root().join("launch").join(launch.ack.unwrap());
    let retired = job.retire(*started).expect("exact worker retirement");
    assert!(matches!(retired.finished().ended, Ended::Exited(exit) if exit.success()));
    assert!(dir.path().join("ran").is_file());
    assert_eq!(
        (
            ack.is_file(),
            queue.store.state(&run).unwrap(),
            ledger.job(&run, &invocation).unwrap().result().cloned(),
            ledger.drain_invocation(&invocation).is_err(),
        ),
        (true, Some(RunState::Running), None, true),
        "the receipt and lease stay with the unsettled job",
    );

    let completed = retired
        .finish(Verdict::Pass)
        .expect("publish judged result");
    assert_eq!(completed.result(), Some(&Verdict::Pass));
    assert!(
        !ack.exists(),
        "a durable verdict releases the launch evidence"
    );
    assert_eq!(ledger.job(&run, &invocation).unwrap(), completed);
    assert!(queue.store.state(&run).unwrap().is_none());
    ledger.drain_invocation(&invocation).unwrap();
}

#[test]
fn closing_a_reserved_but_memory_blocked_handoff_keeps_the_payload_gated() {
    let _one = serial();
    let dir = tempfile::tempdir().unwrap();
    let (q, ledger, invocation, mut job) = admitted(dir.path());
    let run = job.grant().registration.run;
    let marker = dir.path().join("ran");
    let Launch::Started(started) = job
        .launch(
            "view",
            &["touch".into(), marker.clone().into_os_string()],
            |cmd| {
                cmd.env("FGQ_LOWER_MEMORY_AT_HANDOFF", &q.meminfo);
            },
        )
        .unwrap()
    else {
        panic!("unexpected pre-launch cancellation");
    };
    let record = q.store.launch_record(&run).unwrap().unwrap();
    let receipt = q.store.root().join("launch").join(record.ack.unwrap());
    super::super::supervise::await_receipt(&receipt, |line| line == "waiting-memory");
    assert!(matches!(
        ledger.job(&run, &invocation).unwrap().phase(),
        Phase::Admitted {
            handoff: Handoff::Reserved(_),
            ..
        }
    ));
    ledger
        .close_invocation(&invocation, Close::Stop("test closes first".into()))
        .unwrap();
    let retired = job.retire(*started).expect("verified non-start");
    assert!(matches!(retired.finished().ended, Ended::Cancelled(None)));
    let closed = retired.finish(Verdict::Pass).unwrap();
    assert!(matches!(closed.result(), Some(Verdict::NotRun(_))));
    assert!(!marker.exists());
}

#[test]
fn a_handoff_that_won_can_only_be_stopped_as_started() {
    let _one = serial();
    let dir = tempfile::tempdir().unwrap();
    let (_, ledger, invocation, mut job) = admitted(dir.path());
    let Launch::Started(started) = job
        .launch("view", &["sleep".into(), "30".into()], |_| {})
        .unwrap()
    else {
        panic!("unexpected pre-launch cancellation");
    };
    helper::command_pid(&started);
    ledger
        .close_invocation(&invocation, Close::Stop("test closes after exec".into()))
        .unwrap();
    let retired = job.retire(*started).expect("verified stop");
    assert!(matches!(
        retired.finished().ended,
        Ended::Cancelled(Some(_))
    ));
    let closed = retired.finish(Verdict::Pass).unwrap();
    assert!(matches!(closed.result(), Some(Verdict::Stopped(_))));
}

#[test]
fn fail_fast_fences_both_handoff_orders_and_preserves_the_trigger() {
    let _one = serial();
    for sibling_execs_first in [false, true] {
        race_failure(sibling_execs_first);
    }
}

fn race_failure(sibling_execs_first: bool) {
    let dir = tempfile::tempdir().unwrap();
    let (q, ledger, invocation) = invocation(dir.path());
    let mut trigger = sibling(&q, &ledger, &invocation, dir.path(), "leaf");
    let exact = trigger.grant().registration;
    assert!(
        ledger
            .close_invocation(&invocation, Close::FailFast(exact.clone()))
            .is_err(),
        "a grant with no exec is no failure evidence"
    );
    let release = dir.path().join("release");
    let command = [
        "sh".into(),
        "-c".into(),
        r#"while [ ! -f "$1" ]; do sleep .02; done; exit 1"#.into(),
        "trigger".into(),
        release.clone().into_os_string(),
    ];
    let Launch::Started(failing) = trigger.launch("view", &command, |_| {}).unwrap() else {
        panic!("the trigger must start");
    };
    helper::command_pid(&failing);

    let marker = dir.path().join("sibling-executed");
    let (other, started) = racing_sibling(&q, &ledger, &invocation, &marker, sibling_execs_first);
    let mut other_epoch = exact.clone();
    other_epoch.seq += 1;
    assert!(
        ledger
            .close_invocation(&invocation, Close::FailFast(other_epoch))
            .is_err()
    );
    let (request, ready) = ready(&ledger, &invocation, dir.path(), "still-queued");
    let ticket = q.submit_job(request, &ready).unwrap();
    ledger
        .close_invocation(&invocation, Close::FailFast(exact.clone()))
        .unwrap();
    assert_eq!(
        ledger.fence_refused_publication(&invocation).unwrap(),
        Some(exact)
    );
    let JobAdmission::NotRun(queued) = ticket.poll().unwrap() else {
        panic!("the close must fence the published ticket");
    };
    assert!(matches!(queued.result(), Some(Verdict::NotRun(_))));

    check_retired_sibling(other, started, &marker, sibling_execs_first);
    std::fs::write(&release, []).unwrap();
    let retired = trigger
        .retire(*failing)
        .expect("the trigger finishes its evidence");
    assert!(matches!(retired.finished().ended, Ended::Exited(status) if status.code() == Some(1)));
    assert_eq!(
        retired.finish(Verdict::Fail).unwrap().result(),
        Some(&Verdict::Fail)
    );
    ledger.drain_invocation(&invocation).unwrap();
}

fn check_retired_sibling(
    other: AdmittedJob,
    started: Box<fast_gate_queue::Started>,
    marker: &Path,
    sibling_execs_first: bool,
) {
    let retired = other
        .retire(*started)
        .expect("the sibling retires on close");
    assert!(matches!(
        retired.finished().ended,
        Ended::Cancelled(status) if status.is_some() == sibling_execs_first
    ));
    let cancelled = retired.finish(Verdict::Pass).unwrap();
    if sibling_execs_first {
        assert!(matches!(cancelled.result(), Some(Verdict::Stopped(_))));
    } else {
        assert!(matches!(cancelled.result(), Some(Verdict::NotRun(_))));
        assert!(!marker.exists());
    }
}

fn racing_sibling(
    q: &Queue,
    ledger: &JobLedger,
    invocation: &Registration,
    marker: &Path,
    execs_first: bool,
) -> (AdmittedJob, Box<fast_gate_queue::Started>) {
    let root = marker.parent().unwrap();
    let mut other_queue = q.clone();
    other_queue.meminfo = root.join("sibling-meminfo");
    std::fs::write(&other_queue.meminfo, "MemAvailable: 33554432 kB\n").unwrap();
    let mut other = sibling(&other_queue, ledger, invocation, root, "sibling");
    let Launch::Started(started) = other
        .launch(
            "view",
            &[
                "sh".into(),
                "-c".into(),
                r#"touch "$1"; exec sleep 20"#.into(),
                "sibling".into(),
                marker.as_os_str().to_owned(),
            ],
            |cmd| {
                if !execs_first {
                    cmd.env("FGQ_LOWER_MEMORY_AT_HANDOFF", &other_queue.meminfo);
                }
            },
        )
        .unwrap()
    else {
        panic!("the sibling must reach the handoff");
    };
    if execs_first {
        helper::command_pid(&started);
    } else {
        let registration = other.grant().registration;
        let record = q.store.launch_record(&registration.run).unwrap().unwrap();
        let receipt = q.store.root().join("launch").join(record.ack.unwrap());
        super::super::supervise::await_receipt(&receipt, |line| line == "waiting-memory");
    }
    (other, started)
}

#[test]
fn an_unreadable_retirement_cannot_publish_any_worker_verdict() {
    let _one = serial();
    let dir = tempfile::tempdir().unwrap();
    let (q, ledger, invocation, mut job) = admitted(dir.path());
    let run = job.grant().registration.run;
    let Launch::Started(started) = job.launch("view", &["true".into()], |_| {}).unwrap() else {
        panic!("unexpected cancellation");
    };
    helper::command_pid(&started);
    let record = q.store.launch_record(&run).unwrap().unwrap();
    let receipt = q.store.root().join("launch").join(record.ack.unwrap());
    std::fs::write(&receipt, "bad receipt").unwrap();
    let fault = job.retire(*started).expect_err("no verified retirement");
    assert!(fault.cause.contains("acknowledgement"), "{fault}");
    assert!(ledger.job(&run, &invocation).unwrap().result().is_none());
}

#[test]
fn a_closed_grant_with_no_launch_gets_a_verified_non_start() {
    let _one = serial();
    let dir = tempfile::tempdir().unwrap();
    let (q, ledger, invocation, mut job) = admitted(dir.path());
    let run = job.grant().registration.run;
    ledger
        .close_invocation(&invocation, Close::Stop("before launch".into()))
        .unwrap();
    assert!(matches!(
        job.launch("view", &["true".into()], |_| panic!("closed"))
            .unwrap(),
        Launch::Cancelled
    ));
    assert_eq!(q.store.state(&run).unwrap(), Some(RunState::Running));
    let done = job.finish_unstarted("before launch".into()).unwrap();
    assert_eq!(
        done.result(),
        Some(&Verdict::NotRun("before launch".into()))
    );
    assert!(q.store.state(&run).unwrap().is_none());
}
