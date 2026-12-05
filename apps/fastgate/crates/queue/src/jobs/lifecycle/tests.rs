use super::*;
use std::os::unix::process::ExitStatusExt;

fn registration(name: &str, seq: u64) -> Registration {
    Registration {
        run: RunId::new(name).expect("valid name"),
        seq,
        ledger_root: None,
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
        payload_timing: None,
        measured: None,
        left,
        warnings: Vec::new(),
        cap_at_peak: None,
        hard_memory_limit: false,
        memory_max_events: 0,
        payload_status: None,
        kernel_memory_peak: None,
        write_cap: None,
        handoff_wait: None,
        temp: None,
        unmeasured: None,
    }
}

fn running() -> (Job, Registration) {
    let (mut job, lease) = fixture();
    let registration = lease.registration.clone();
    assert!(job.advance(Move::Ready, 1));
    assert!(job.advance(Move::PrepareGrant(lease.clone()), 2));
    assert!(job.advance(Move::Grant(&lease), 2));
    assert!(job.advance(Move::Reserve(&registration, "view", "receipt"), 3));
    assert!(job.advance(Move::Authorize(&registration, "receipt"), 4));
    assert!(job.advance(Move::Started(&registration, "receipt"), 5));
    (job, registration)
}

#[test]
fn grant_requires_the_ready_job_and_its_live_deadline() {
    let (mut job, lease) = fixture();
    let other_name = OwnedGrant {
        registration: registration("other", 3),
        ..lease.clone()
    };
    assert!(!job.advance(Move::PrepareGrant(lease.clone()), 2));
    assert!(!job.advance(Move::Ready, 20));
    assert!(job.advance(Move::Ready, 3));
    assert!(!job.advance(Move::PrepareGrant(other_name.clone()), 4));
    assert!(!job.advance(Move::PrepareGrant(lease.clone()), 20));
    assert!(!job.advance(Move::Grant(&lease), 4));
    assert!(job.advance(Move::PrepareGrant(lease.clone()), 5));
    assert!(!job.advance(Move::Grant(&other_name), 6));
    assert!(!job.advance(Move::Grant(&lease), 20));
    assert!(job.advance(Move::Grant(&lease), 6));
}

fn granted() -> (Job, Registration) {
    let (mut job, lease) = fixture();
    assert!(job.advance(Move::Ready, 3));
    assert!(job.advance(Move::PrepareGrant(lease.clone()), 4));
    assert!(job.advance(Move::Grant(&lease), 5));
    (job, lease.registration)
}

#[test]
fn a_grant_reserves_the_exact_input_and_receipt_once() {
    let (mut job, grant) = granted();
    assert!(!job.advance(Move::Started(&grant, "receipt"), 6));
    assert!(!job.advance(
        Move::Reserve(&registration("leaf", 4), "view", "receipt"),
        7
    ));
    assert!(!job.advance(Move::Reserve(&grant, "other-view", "receipt"), 7));
    assert!(!job.advance(Move::Reserve(&grant, "view", "receipt"), 20));
    assert!(job.advance(Move::Reserve(&grant, "view", "receipt"), 8));
    assert!(!job.advance(Move::Reserve(&grant, "view", "other"), 9));
}

#[test]
fn the_reserved_grant_opens_only_its_matching_gate_once() {
    let (mut job, grant) = granted();
    assert!(job.advance(Move::Reserve(&grant, "view", "receipt"), 8));
    assert!(!job.advance(Move::Authorize(&grant, "other"), 9));
    assert!(!job.advance(Move::Authorize(&grant, "receipt"), 20));
    assert!(job.advance(Move::Authorize(&grant, "receipt"), 10));
    assert!(!job.advance(Move::Authorize(&grant, "receipt"), 11));
    assert!(!job.advance(Move::Started(&grant, "other"), 12));
    assert!(job.advance(Move::Started(&grant, "receipt"), 12));
}

#[test]
fn proof_of_unstarted_retirement_is_bound_to_the_reserved_receipt() {
    let (mut job, grant) = granted();
    let retire = |receipt| Move::RetireUnstarted(&grant, receipt, "cancelled".into());
    assert!(!job.advance(retire("receipt"), 6));
    assert!(job.advance(Move::Reserve(&grant, "view", "receipt"), 7));
    assert!(!job.advance(Move::NoLaunch(&grant, "pristine".into()), 8));
    assert!(!job.advance(retire("other"), 8));
    let mut authorized = job.clone();
    assert!(authorized.advance(Move::Authorize(&grant, "receipt"), 9));
    assert!(!authorized.advance(retire("receipt"), 10));
    assert!(job.advance(retire("receipt"), 10));
    assert_eq!(job.result(), Some(&Verdict::NotRun("cancelled".into())));
}

#[test]
fn a_report_pass_is_provisional_until_its_exact_lease_retires() {
    let (mut job, registration) = running();
    let success = finished(Ended::Exited(std::process::ExitStatus::from_raw(0)), 0);
    let replacement = Registration {
        seq: registration.seq + 1,
        ..registration.clone()
    };
    assert!(job.result().is_none());
    assert!(!job.advance(Move::Complete(&replacement, Verdict::Pass, &success), 20));
    assert!(job.advance(Move::Complete(&registration, Verdict::Pass, &success), 21));
    assert_eq!(job.result(), Some(&Verdict::Pass));
    assert!(!job.advance(Move::Complete(&registration, Verdict::Pass, &success), 22));
}

#[test]
fn recovery_of_a_lost_grant_requires_the_exact_registration() {
    let (mut job, lease) = fixture();
    let registration = lease.registration.clone();
    assert!(job.advance(Move::Ready, 1));
    assert!(job.advance(Move::PrepareGrant(lease), 2));
    assert!(!job.advance(Move::Close("cancelled".into()), 3));
    assert!(job.result().is_none());
    assert!(!job.advance(
        Move::Recover(&self::registration("leaf", 4), Recovery::UnpublishedLaunch),
        3
    ));
    assert!(job.advance(Move::Recover(&registration, Recovery::UnpublishedLaunch), 4));
    assert_eq!(
        job.result(),
        Some(&Verdict::NotRun("the grant never launched".into()))
    );
}

#[test]
fn closing_before_the_grant_is_terminal_without_a_worker() {
    for ready in [false, true] {
        let (mut job, lease) = fixture();
        if ready {
            assert!(job.advance(Move::Ready, 1));
        }
        assert!(job.advance(Move::Close("deadline elapsed".into()), 20));
        assert!(matches!(job.result(), Some(Verdict::NotRun(_))));
        assert!(!job.advance(Move::PrepareGrant(lease), 21));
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
        assert!(job.advance(Move::Complete(&registration, Verdict::Pass, &ended), 22));
        assert!(matches!(job.result(), Some(Verdict::Unjudged(_))));
    }
}

#[test]
fn a_failed_verdict_survives_a_verified_nonzero_exit() {
    let (mut job, registration) = running();
    let failure = finished(Ended::Exited(std::process::ExitStatus::from_raw(1 << 8)), 0);
    assert!(job.advance(Move::Complete(&registration, Verdict::Fail, &failure), 21));
    assert_eq!(job.result(), Some(&Verdict::Fail));
}

#[test]
fn lost_retirement_cannot_reconstruct_a_pass_or_a_non_start() {
    let (mut job, registration) = running();
    assert!(!job.advance(Move::Recover(&registration, Recovery::UnpublishedLaunch), 6));
    assert!(job.advance(Move::Recover(&registration, Recovery::Retired), 7));
    assert!(matches!(job.result(), Some(Verdict::Unjudged(_))));
}
