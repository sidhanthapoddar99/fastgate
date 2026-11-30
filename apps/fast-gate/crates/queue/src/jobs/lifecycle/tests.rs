use super::*;
use std::os::unix::process::ExitStatusExt;

fn registration(name: &str, seq: u64) -> Registration {
    Registration {
        run: RunId::new(name).expect("valid name"),
        seq,
    }
}

fn fixture() -> (Job, OwnedGrant) {
    let registration = registration("leaf", 3);
    let job = Job::new(
        registration.run.clone(),
        self::registration("run", 1),
        "view".into(),
        "boot".into(),
        20,
    );
    let lease = OwnedGrant {
        registration,
        grant: Grant {
            threads: 1,
            memory: 1 << 30,
            at_ms: 10,
            order: Some(5),
        },
    };
    (job, lease)
}

fn finished(ended: Ended, left: usize) -> Finished {
    Finished {
        ended,
        wall_ms: 1,
        measured: None,
        left,
        warnings: Vec::new(),
        temp: None,
        unmeasured: None,
    }
}

fn running() -> (Job, Registration) {
    let (mut job, lease) = fixture();
    let registration = lease.registration.clone();
    assert!(job.advance(Move::Ready, 1));
    assert!(job.advance(Move::Grant(lease), 2));
    assert!(job.advance(Move::Authorize(&registration, "view"), 3));
    assert!(job.advance(Move::Started(&registration), 4));
    (job, registration)
}

#[test]
fn only_the_exact_grant_can_open_the_gate_once_and_before_the_deadline() {
    let (mut job, lease) = fixture();
    let other_name = OwnedGrant {
        registration: registration("other", 3),
        ..lease.clone()
    };
    let other_lease = registration("leaf", 4);
    assert!(!job.advance(Move::Grant(lease.clone()), 2));
    assert!(!job.advance(Move::Ready, 20));
    assert!(job.advance(Move::Ready, 3));
    assert!(!job.advance(Move::Grant(other_name), 4));
    assert!(!job.advance(Move::Grant(lease.clone()), 20));
    assert!(job.advance(Move::Grant(lease.clone()), 5));
    assert!(!job.advance(Move::Started(&lease.registration), 6));
    assert!(!job.advance(Move::Authorize(&other_lease, "view"), 7));
    assert!(!job.advance(Move::Authorize(&lease.registration, "other-view"), 7));
    assert!(!job.advance(Move::Authorize(&lease.registration, "view"), 20));
    assert!(job.advance(Move::Authorize(&lease.registration, "view"), 8));
    assert!(!job.advance(Move::Authorize(&lease.registration, "view"), 9));
    assert!(job.advance(Move::Started(&lease.registration), 10));
}

#[test]
fn a_report_pass_is_provisional_until_its_exact_lease_retires() {
    let (mut job, registration) = running();
    let success = finished(Ended::Exited(std::process::ExitStatus::from_raw(0)), 0);
    let replacement = Registration {
        seq: registration.seq + 1,
        ..registration.clone()
    };
    assert!(!job.advance(Move::Retired(&registration, &success), 18));
    assert!(!job.advance(Move::Report(&replacement, Verdict::Pass), 18));
    assert!(job.advance(Move::Report(&registration, Verdict::Pass), 18));
    assert!(job.result().is_none());
    assert!(!job.advance(Move::Retired(&replacement, &success), 20));
    assert!(job.advance(Move::Retired(&registration, &success), 21));
    assert_eq!(job.result(), Some(&Verdict::Pass));
    assert!(!job.advance(Move::Retired(&registration, &success), 22));
}

#[test]
fn closing_an_admitted_job_fences_the_gate_and_keeps_the_grant_until_retired() {
    let (mut job, lease) = fixture();
    let registration = lease.registration.clone();
    assert!(job.advance(Move::Ready, 1));
    assert!(job.advance(Move::Grant(lease.clone()), 2));
    assert!(job.advance(Move::Close("cancelled".into()), 3));
    assert!(matches!(job.phase(), Phase::Ending { lease: held, .. } if held == &lease));
    assert!(!job.advance(Move::Authorize(&registration, "view"), 4));
    assert!(!job.advance(Move::Started(&registration), 4));
    let proof = finished(Ended::Cancelled(None), 0);
    assert!(job.advance(Move::Retired(&registration, &proof), 5));
    assert_eq!(job.result(), Some(&Verdict::Unjudged("cancelled".into())));
}

#[test]
fn closing_before_the_grant_is_terminal_without_a_worker() {
    for ready in [false, true] {
        let (mut job, lease) = fixture();
        if ready {
            assert!(job.advance(Move::Ready, 1));
        }
        assert!(job.advance(Move::Close("deadline elapsed".into()), 20));
        assert!(matches!(job.result(), Some(Verdict::Unjudged(_))));
        assert!(!job.advance(Move::Grant(lease), 21));
    }
}

#[test]
fn a_stopped_or_unclean_worker_never_certifies_a_pass() {
    let cases = [
        finished(Ended::Retired("machine memory low".into()), 0),
        finished(Ended::Exited(std::process::ExitStatus::from_raw(0)), 1),
        finished(Ended::Exited(std::process::ExitStatus::from_raw(1 << 8)), 0),
    ];
    for ended in cases {
        let (mut job, registration) = running();
        assert!(job.advance(Move::Report(&registration, Verdict::Pass), 18));
        assert!(job.advance(Move::Retired(&registration, &ended), 22));
        assert!(matches!(job.result(), Some(Verdict::Unjudged(_))));
    }
}

#[test]
fn a_failed_verdict_survives_a_verified_nonzero_exit() {
    let (mut job, registration) = running();
    let failure = finished(Ended::Exited(std::process::ExitStatus::from_raw(1 << 8)), 0);
    assert!(job.advance(Move::Report(&registration, Verdict::Fail), 18));
    assert!(job.advance(Move::Retired(&registration, &failure), 21));
    assert_eq!(job.result(), Some(&Verdict::Fail));
}

#[test]
fn close_supersedes_a_passing_report_before_retirement() {
    let (mut job, registration) = running();
    assert!(job.advance(Move::Report(&registration, Verdict::Pass), 5));
    assert!(job.advance(Move::Close("invocation closed".into()), 6));
    let success = finished(Ended::Exited(std::process::ExitStatus::from_raw(0)), 0);
    assert!(job.advance(Move::Retired(&registration, &success), 7));
    assert_eq!(
        job.result(),
        Some(&Verdict::Unjudged("invocation closed".into()))
    );
}
