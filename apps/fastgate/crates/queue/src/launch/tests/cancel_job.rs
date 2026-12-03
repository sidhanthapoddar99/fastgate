use super::*;
use crate::jobs::invocation::Close;
use crate::jobs::lifecycle::{AdmittedJob, Handoff, Phase, Verdict};
use crate::store::JobLedger;

fn admitted(root: &Path) -> (Store, JobLedger, Registration, AdmittedJob, Instant) {
    let store = Store::at(root).unwrap();
    let ledger = store.activate_jobs().unwrap();
    let store = ledger.store().unwrap();
    let invocation = ledger
        .register_invocation(RunId::new("cancel-invocation").unwrap(), root)
        .unwrap();
    let id = RunId::new(&format!(
        "cancel-job-{}",
        root.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .trim_start_matches('.')
    ))
    .unwrap();
    let end = Instant::now() + Duration::from_secs(60);
    ledger
        .register_job(id.clone(), invocation.clone(), "view".into(), end)
        .unwrap();
    let ready = ledger.ready_job(&id, &invocation).unwrap();
    let queue = fixture_queue(&store);
    let grant = queue
        .admit_job(fixture_request(root, id, 1), &ready, &mut |_| {})
        .unwrap();
    (store, ledger, invocation, grant, end)
}

fn close_reserved(
    store: &Store,
    ledger: &JobLedger,
    invocation: &Registration,
    registration: &Registration,
    ack: &str,
) {
    let job = ledger.job(&registration.run, invocation).unwrap();
    assert!(matches!(job.phase(), Phase::Admitted {
        handoff: Handoff::Reserved(receipt), ..
    } if receipt == ack));
    ledger
        .close_invocation(invocation, Close::Stop("stop during slice submit".into()))
        .unwrap();
    assert!(
        store
            .record_job_without_launch(registration, "early".into())
            .is_err()
    );
}

#[test]
fn cancel_job_after_the_manager_accepts_the_reserved_slice() {
    let root = tempfile::tempdir().expect("private store");
    let (store, ledger, invocation, mut grant, end) = admitted(root.path());
    let registration = grant.grant().registration;
    let slice = Slice::for_run(&registration.run);
    grant.0.slice = Some(slice.clone());

    let marker = root.path().join("unexpected-payload");
    let mut monitor = None;
    let mut receipt = None;
    let outcome = grant
        .0
        .launch_with_creator(
            &["touch".into(), marker.clone().into_os_string()],
            StartWait::Until(MonotonicDeadline::from_instant(end).unwrap()),
            Some("view"),
            |_| panic!("the closed invocation must not spawn its launcher"),
            |planned, ack, cap, weight| {
                assert_eq!(planned.dir(), slice.dir());
                let accepted = Monitor::accepted(&slice, ack, cap, weight);
                let owner = accepted.owner.clone();
                monitor = Some(accepted);
                receipt = Some(store.dir("launch").join(ack));
                close_reserved(&store, &ledger, &invocation, &registration, ack);
                Ok(owner)
            },
        )
        .expect("retire a cancelled launch");
    assert!(matches!(outcome, Launch::Cancelled));
    let retired = !slice.dir().exists();
    let settled = grant.finish_unstarted("cancelled before launch".into());
    drop(monitor);
    let job = settled.expect("finish the exact reserved job");
    assert!(matches!(job.result(), Some(Verdict::NotRun(_))));
    assert!(
        retired,
        "the scope was not retired before releasing the grant"
    );
    assert!(!marker.exists());
    assert!(!receipt.unwrap().exists());
    ledger.drain_invocation(&invocation).unwrap();
    assert_eq!(
        store.lease_liveness(&store.lease_path(&registration.run)),
        Liveness::Gone
    );
    assert!(store.scan().unwrap().charged_leases().next().is_none());
}

#[test]
fn a_failed_unstarted_stop_keeps_the_slice_charged() {
    use fastgate_process::process::scope::RetirementStage;

    let root = tempfile::tempdir().unwrap();
    let (store, ledger, invocation, grant, _) = admitted(root.path());
    let registration = grant.grant().registration;
    let slice = Slice::for_run(&registration.run);
    let receipt = reserve_ack(&store, &registration).unwrap();
    let ack = ack_name(&receipt);
    let monitor = submit_monitor(&grant.0, &registration, &slice, ack);
    close_reserved(&store, &ledger, &invocation, &registration, ack);

    let fault = grant
        .0
        .retire_unstarted_slice(&slice, &registration, ack, &monitor.owner, |_, _| {
            Err(RetirementError::new(
                RetirementStage::Stop,
                "injected Stop failure",
            ))
        })
        .expect_err("manager cannot prove retirement");
    assert!(fault.cause.contains("injected Stop failure"));
    let pending = store.dir("cleanup").join(format!("{ack}.monitor"));
    assert_pending_charge(&store, *grant.0, &pending);
    removed(&store, &slice, &pending);
    ledger.drain_invocation(&invocation).unwrap();
    assert!(store.scan().unwrap().charged_leases().next().is_none());
}

fn submit_monitor<'a>(
    lease: &Lease,
    registration: &Registration,
    slice: &'a Slice,
    ack: &str,
) -> Monitor<'a> {
    assert!(
        lease
            .mark_launching(Some(slice), registration, ack, None, Some("view"))
            .unwrap()
    );
    let mut monitor = None;
    lease
        .submit_slice(slice, registration, ack, None, None, || {
            let accepted = Monitor::accepted(slice, ack, lease.memory(), scope::EDIT_WEIGHT);
            let owner = accepted.owner.clone();
            monitor = Some(accepted);
            Ok(owner)
        })
        .unwrap();
    monitor.unwrap()
}
