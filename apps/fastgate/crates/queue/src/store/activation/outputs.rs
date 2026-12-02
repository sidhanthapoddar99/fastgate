use super::*;
use crate::model::RunId;
use crate::{Wait, model::Amount};
use std::process::Command;

#[test]
fn an_outer_run_upgrades_the_layout_after_its_older_coordinators_have_drained() {
    let dir = tempfile::tempdir().expect("private queue");
    let v2 = Store::at(dir.path()).unwrap().activate_jobs().unwrap();
    let invocation = v2
        .register_invocation(RunId::new("preparing").unwrap(), dir.path())
        .unwrap();
    assert_eq!(v2.outputs(false).unwrap().root(), v2.root());
    v2.drain_invocation(&invocation).unwrap();
    let v3 = v2.outputs(false).unwrap();
    assert!(v3.outputs_enabled());
    assert!(v2.admission().is_err());
    assert_eq!(v2.outputs_for_outer_run().unwrap().root(), v3.root());
}

#[test]
fn output_activation_drains_the_old_layout_and_fences_its_handles() {
    let dir = tempfile::tempdir().expect("private queue");
    let v1 = Store::at(dir.path()).expect("legacy layout");
    let v2 = v1.activate_jobs().expect("job layout");
    let mut old = super::tests::legacy_queue(&v2.store().unwrap());
    old.limits.disk_floor = Amount::Count(0);
    let req = super::tests::request(RunId::new("old-holder").unwrap(), dir.path());
    let held = old.admit(req, Wait::No, &mut |_| {}).expect("old grant");
    let refused = v2.activate_outputs().expect_err("live old lease");
    assert!(
        refused.cause.contains("format 2 still holds the lease"),
        "{refused}"
    );

    held.release().expect("retire old grant");
    let v3 = v2.activate_outputs().expect("activate funding layout");
    assert_eq!(v3.root(), v1.root().with_file_name(OUTPUT_LEDGER));
    assert!(old.store.admission().is_err());
    assert!(Store::for_launcher(v2.root()).is_err());
    assert_eq!(Store::for_launcher(v3.root()).unwrap().root(), v3.root());
    let req = super::tests::request(RunId::new("new-holder").unwrap(), dir.path());
    let mut new = old;
    new.store = v1.activate_jobs().unwrap().store().unwrap();
    let lease = new.admit(req, Wait::No, &mut |_| {}).expect("routed grant");
    lease.release().expect("retire new grant");
}

#[test]
#[ignore = "requires the pinned fast-gate 0.1.22 binary"]
fn the_released_v2_planner_refuses_the_output_ledger() {
    let binary = std::env::var_os("FG_TEST_OLD_OUTPUT_QUEUE_BIN").expect("pinned 0.1.22");
    let version = Command::new(&binary).arg("--version").output().unwrap();
    assert!(version.status.success());
    assert_eq!(
        String::from_utf8_lossy(&version.stdout).trim(),
        "fast-gate 0.1.22"
    );

    let fixture = tempfile::tempdir().expect("private queue");
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(fixture.path())
            .status()
            .unwrap()
            .success()
    );
    let runtime = fixture.path().join("fastgate");
    make_dir(&runtime).unwrap();
    let store = Store::at(&runtime.join("queue")).unwrap();
    let v2 = store.activate_jobs().unwrap();
    let control = old_plan(&binary, fixture.path(), "v2-payload-ran");
    assert!(control.status.success(), "{control:?}");
    assert!(fixture.path().join("v2-payload-ran").is_file());
    v2.activate_outputs().unwrap();
    let run = old_plan(&binary, fixture.path(), "old-payload-ran");
    let diagnostic = String::from_utf8_lossy(&run.stderr);
    assert_eq!(run.status.code(), Some(3), "{diagnostic}");
    assert!(
        diagnostic.contains("outputs") && diagnostic.contains("variant"),
        "{diagnostic}"
    );
    assert!(!fixture.path().join("old-payload-ran").exists());
}

fn old_plan(binary: &std::ffi::OsStr, root: &Path, marker: &str) -> std::process::Output {
    Command::new(binary)
        .env("FASTGATE_PRIVATE_QUEUE", root)
        .env("FASTGATE_HOME", root.join("home"))
        .env_remove(crate::LEASE_ENV)
        .current_dir(root)
        .args([
            "queue",
            "exec",
            "--no-wait",
            "--threads",
            "1",
            "--memory",
            "128MiB",
            "--",
            "touch",
            marker,
        ])
        .output()
        .unwrap()
}

#[test]
fn an_exported_v2_token_cannot_close_or_cancel_its_v3_namesake() {
    let dir = tempfile::tempdir().expect("private queue");
    let legacy = Store::at(dir.path()).unwrap();
    let v2 = legacy.activate_jobs().unwrap();
    let (old_invocation, old_queue, old) = queued_job(&v2, dir.path());
    let exported = serde_json::to_vec(old.registration()).unwrap();
    let old_registration: crate::model::Registration = serde_json::from_slice(&exported).unwrap();

    let v3 = v2.activate_outputs().unwrap();
    assert!(old_queue.store.admission().is_err());
    let (new_invocation, new_queue, new) = queued_job(&v3, dir.path());
    assert_eq!(old_invocation.seq, new_invocation.seq);
    assert_eq!(old_registration.seq, new.registration().seq);
    assert_eq!(old_registration.run, new.registration().run);
    assert_ne!(old_registration.ledger_root, new.registration().ledger_root);
    assert!(
        v3.close_invocation(
            &old_invocation,
            crate::jobs::invocation::Close::Stop("fixture stop".into())
        )
        .is_err()
    );
    assert!(new_queue.cancel_job(&old_registration).is_err());

    let crate::JobAdmission::Granted(grant) = new.poll().unwrap() else {
        panic!("the stale token did not cancel the waiting job");
    };
    assert!(new_queue.cancel_job(&old_registration).is_err());
    assert!(grant.finish_unstarted("fixture finished".into()).is_ok());
}

fn queued_job(
    ledger: &JobLedger,
    root: &Path,
) -> (crate::model::Registration, crate::Queue, crate::QueuedJob) {
    let mut queue = super::tests::legacy_queue(&ledger.store().unwrap());
    queue.limits.disk_floor = Amount::Count(0);
    let invocation = ledger
        .register_invocation(RunId::new("invocation").unwrap(), root)
        .unwrap();
    let run = RunId::new("job").unwrap();
    let deadline = Instant::now() + std::time::Duration::from_secs(10);
    ledger
        .register_job(run.clone(), invocation.clone(), "proof".into(), deadline)
        .unwrap();
    let ready = ledger.ready_job(&run, &invocation).unwrap();
    let ticket = queue
        .submit_job(super::tests::request(run, root), &ready)
        .unwrap();
    (invocation, queue, ticket)
}

#[test]
fn a_ready_tickets_stalled_flush_does_not_hold_admission() {
    use crate::bounded_io::stalls::{self, Point};
    use std::time::Duration;
    let dir = tempfile::tempdir().unwrap();
    let ledger = Store::at(dir.path()).unwrap().activate_jobs().unwrap();
    let mut queue = super::tests::legacy_queue(&ledger.store().unwrap());
    queue.limits.disk_floor = Amount::Count(0);
    let invocation = ledger
        .register_invocation(RunId::new("flush-proof").unwrap(), dir.path())
        .unwrap();

    let job = |name, duration| {
        let run = RunId::new(name).unwrap();
        let ask = super::tests::request(run.clone(), dir.path());
        ledger
            .register_job(
                run.clone(),
                invocation.clone(),
                "proof".into(),
                Instant::now() + duration,
            )
            .unwrap();
        (ask, ledger.ready_job(&run, &invocation).unwrap())
    };
    let ((result, stalled, other_request, other), held) = stalls::with(Point::StageFlush, || {
        // Start the job's deadline once this test owns the shared stall fixture.
        let (other_request, other) = job("other", Duration::from_secs(20));
        let (request, stalled) = job("stalled", Duration::from_secs(1));
        (
            queue.submit_job(request, &stalled),
            stalled,
            other_request,
            other,
        )
    });
    let fault =
        result.expect_err("the caller must return while the filesystem worker is still stalled");
    assert!(fault.cause.contains("staged durably"), "{fault}");
    assert!(queue.store.state(stalled.id()).unwrap().is_none());
    let other = queue.submit_job(other_request, &other).unwrap();
    let crate::JobAdmission::Granted(grant) = other.poll().unwrap() else {
        panic!("another ready job can grant with the first flush still held");
    };
    grant.finish_unstarted("fixture finished".into()).unwrap();
    held.release();
    assert!(queue.store.state(stalled.id()).unwrap().is_none());
}

#[test]
fn a_ready_grant_does_not_hold_admission_while_its_file_flush_stalls() {
    ready_grant_flush(crate::bounded_io::stalls::Point::GrantFlush, false);
}

#[test]
fn an_unproved_grant_stays_charged_until_recovery_flushes_its_renames() {
    ready_grant_flush(crate::bounded_io::stalls::Point::GrantDirFlush, true);
}

fn ready_grant_flush(point: crate::bounded_io::stalls::Point, installed: bool) {
    use crate::bounded_io::stalls;
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    let ledger = Store::at(dir.path()).unwrap().activate_jobs().unwrap();
    let mut queue = super::tests::legacy_queue(&ledger.store().unwrap());
    queue.limits.disk_floor = Amount::Count(0);
    let invocation = ledger
        .register_invocation(RunId::new("grant-flush-proof").unwrap(), dir.path())
        .unwrap();
    let submit = |name, duration| {
        let run = RunId::new(name).unwrap();
        let ask = super::tests::request(run.clone(), dir.path());
        ledger
            .register_job(
                run.clone(),
                invocation.clone(),
                "proof".into(),
                Instant::now() + duration,
            )
            .unwrap();
        let ready = ledger.ready_job(&run, &invocation).unwrap();
        queue.submit_job(ask, &ready).unwrap()
    };

    let ((result, path, other), held) = stalls::with(point, || {
        let stalled = submit("stalled", Duration::from_secs(1));
        let other = submit("other", Duration::from_secs(20));
        let path = queue.store.lease_path(&stalled.registration().run);
        (stalled.poll(), path, other)
    });
    match result {
        Err(fault) if installed => {
            assert!(fault.cause.contains("synced after admission"), "{fault}")
        }
        Ok(crate::JobAdmission::NotRun(job)) if !installed => {
            assert!(
                matches!(job.result(), Some(crate::jobs::lifecycle::Verdict::NotRun(reason)) if reason.contains("staged durably"))
            );
        }
        other => panic!("a grant cannot escape without verified storage: {other:?}"),
    }
    if installed {
        assert_eq!(queue.store.lease_liveness(&path), Liveness::Retiring);
        let scan = queue.store.scan().unwrap();
        assert!(scan.retiring.contains(&path));
        assert!(
            scan.leases
                .iter()
                .any(|lease| lease.lease.run().as_str() == "stalled")
        );
    } else {
        assert!(!path.exists());
    }
    let crate::JobAdmission::Granted(grant) = other.poll().unwrap() else {
        panic!("another job must acquire a physical lease while the first flush is held");
    };
    grant.finish_unstarted("fixture finished".into()).unwrap();
    held.release();
    if installed {
        queue.store.recover_uncommitted_grants();
        assert_eq!(queue.store.lease_liveness(&path), Liveness::Dead);
    }
}
