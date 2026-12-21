use super::*;
use std::cell::Cell;

const START_CONFLICT: &str = concat!(
    "Call failed: Transaction for app-parent.slice/stop is destructive ",
    "(app-parent-child.slice has 'start' job queued, but 'stop' is included in transaction).\n",
);

#[test]
fn a_child_start_conflict_retries_the_same_invocation_with_the_same_cutoff() {
    let invocation = "/org/freedesktop/systemd1/unit/invocation/old";
    // No longer than the retry window, so the retry must keep this very deadline.
    let deadline = Instant::now() + STOP_RETRY_WINDOW;
    let mut stops = 0;
    retire_object_with(
        invocation,
        deadline,
        &|| false,
        |address, _| {
            assert_eq!(address, invocation);
            KillAttempt::Addressed
        },
        |address, cutoff| {
            assert_eq!(address, invocation);
            assert_eq!(cutoff, deadline);
            stops += 1;
            if stops == 1 {
                stop_outcome(failed(1, START_CONFLICT))
            } else {
                Ok(())
            }
        },
    )
    .expect("the second Stop can be queued once the child has started");
    assert_eq!(stops, 2);
}

#[test]
fn a_retry_cannot_stop_a_replacement_invocation() {
    let invocation = "/org/freedesktop/systemd1/unit/invocation/old";
    // No longer than the retry window, so the retry must keep this very deadline.
    let deadline = Instant::now() + STOP_RETRY_WINDOW;
    let mut stops = 0;
    let error = retire_object_with(
        invocation,
        deadline,
        &|| false,
        |_, _| KillAttempt::Addressed,
        |address, cutoff| {
            assert_eq!(address, invocation);
            assert_eq!(cutoff, deadline);
            stops += 1;
            if stops == 1 {
                stop_outcome(failed(1, START_CONFLICT))
            } else {
                stop_outcome(failed(
                    1,
                    concat!(
                        "Call failed: No unit with the specified invocation ID ",
                        "0123456789abcdef0123456789abcdef known.\n",
                    ),
                ))
            }
        },
    )
    .expect_err("the old invocation has gone");
    assert_eq!(error.stage, RetirementStage::Stop);
    assert_eq!(stops, 2);
}

#[test]
fn a_child_start_conflict_does_not_retry_after_cancellation_or_cutoff() {
    let now = Instant::now();
    for (deadline, stopped) in [(now, false), (now + Duration::from_secs(5), true)] {
        let mut stops = 0;
        let error = retry_stop(deadline, &|| stopped, |_| {
            stops += 1;
            stop_outcome(failed(1, START_CONFLICT))
        })
        .expect_err("the Stop remains refused");
        assert_eq!(error.stage, RetirementStage::StopChildStarting);
        assert!(!error.stop_may_be_queued());
        assert_eq!(stops, 1);
    }
}

#[test]
fn a_persistent_child_start_conflict_uses_a_short_retry_window() {
    let began = Instant::now();
    let deadline = began + Duration::from_secs(30);
    let mut refused = 0;
    let error = retry_stop(deadline, &|| false, |cutoff| {
        if refused == 0 {
            assert_eq!(cutoff, deadline);
        } else {
            assert!(cutoff < deadline - STOP_RETRY_WINDOW);
        }
        refused += 1;
        stop_outcome(failed(1, START_CONFLICT))
    })
    .expect_err("the manager continued refusing Stop");
    let elapsed = began.elapsed();
    assert!(elapsed >= STOP_RETRY_WINDOW - STOP_RETRY - MIN_STOP_CALL);
    assert!(Instant::now() < deadline, "it took the whole deadline");
    assert!(refused > 1);
    assert_eq!(error.stage, RetirementStage::StopChildStarting);
    assert!(!error.stop_may_be_queued());
    assert!(
        error
            .detail
            .contains(&format!("after {refused} refused attempts")),
        "{error}"
    );
}

#[test]
fn a_tight_cutoff_keeps_the_last_refusal_before_starting_another_call() {
    let deadline = Instant::now() + STOP_RETRY * 2;
    let mut stops = 0;
    let error = retry_stop(deadline, &|| false, |cutoff| {
        assert_eq!(cutoff, deadline);
        stops += 1;
        stop_outcome(failed(1, START_CONFLICT))
    })
    .expect_err("the manager refused Stop");
    assert_eq!(stops, 1);
    assert_eq!(error.stage, RetirementStage::StopChildStarting);
    assert!(error.detail.contains("after 1 refused attempts"), "{error}");
}

#[test]
fn a_cancellation_seen_after_the_retry_pause_suppresses_the_stop() {
    let checks = Cell::new(0);
    let stopped = || {
        let prior = checks.get();
        checks.set(prior + 1);
        prior > 0
    };
    let mut stops = 0;
    let error = retry_stop(Instant::now() + Duration::from_secs(30), &stopped, |_| {
        stops += 1;
        stop_outcome(failed(1, START_CONFLICT))
    })
    .expect_err("the Stop remains refused");
    assert_eq!(checks.get(), 2);
    assert_eq!(stops, 1);
    assert_eq!(error.stage, RetirementStage::StopChildStarting);
}

#[test]
fn a_lost_reply_to_a_retry_can_still_have_queued_stop() {
    let mut stops = 0;
    let error = retry_stop(Instant::now() + Duration::from_secs(30), &|| false, |_| {
        stops += 1;
        if stops == 1 {
            stop_outcome(failed(1, START_CONFLICT))
        } else {
            stop_outcome(Err(RunError::Unconfirmed(std::io::Error::other(
                "lost Stop reply",
            ))))
        }
    })
    .expect_err("the second request may have gone through");
    assert_eq!(stops, 2);
    assert!(error.stop_may_be_queued(), "{error}");
}

#[test]
fn only_a_confirmed_child_unit_start_conflict_is_retryable() {
    assert_eq!(
        stop_stage(failed(1, START_CONFLICT)),
        RetirementStage::StopChildStarting
    );
    let scope_conflict = START_CONFLICT.replace("app-parent-child.slice", "wcn8g53dtedt.scope");
    assert_eq!(
        stop_stage(failed(1, &scope_conflict)),
        RetirementStage::StopChildStarting
    );
    for message in [
        START_CONFLICT.replace("app-parent-child.slice", "app-peer.slice"),
        START_CONFLICT.replace("app-parent-child.slice", "app-parent.slice"),
        START_CONFLICT.replace("app-parent-child.slice", "not a unit.scope"),
        START_CONFLICT.replace("app-parent.slice/stop", "app-parent.scope/stop"),
        START_CONFLICT.replace("app-parent-child.slice", "app-parentx-child.slice"),
        START_CONFLICT.replace("'start' job queued", "'restart' job queued"),
        format!("{START_CONFLICT}Lost the reply\n"),
    ] {
        assert_eq!(
            stop_stage(failed(1, &message)),
            RetirementStage::StopUnconfirmed,
            "{message}"
        );
    }
    assert_eq!(
        stop_stage(failed(42, START_CONFLICT)),
        RetirementStage::StopUnconfirmed
    );
}

#[test]
fn an_unavailable_invocation_kill_refuses_collection_and_has_no_fallback() {
    let invocation = "/org/freedesktop/systemd1/unit/invocation/old";
    let result = retire_object_with(
        invocation,
        Instant::now() + Duration::from_secs(30),
        &|| false,
        |object, _| {
            assert_eq!(object, invocation);
            KillAttempt::Unavailable
        },
        |_, _| panic!("a refused Kill cannot request collection"),
    );
    let error = result.expect_err("retirement must remain unproved");
    assert_eq!(error.stage, RetirementStage::Kill);
    assert!(error.detail.contains("invocation-addressed Kill"));
}

#[test]
fn an_unavailable_invocation_stop_leaves_retirement_unproved() {
    let invocation = "/org/freedesktop/systemd1/unit/invocation/old";
    let result = retire_object_with(
        invocation,
        Instant::now() + Duration::from_secs(30),
        &|| false,
        |object, _| {
            assert_eq!(object, invocation);
            KillAttempt::Addressed
        },
        |object, _| {
            assert_eq!(object, invocation);
            Err(RetirementError::new(
                RetirementStage::Stop,
                "invocation-addressed Stop is unavailable",
            ))
        },
    );
    let error = result.expect_err("retirement must remain unproved");
    assert_eq!(error.stage, RetirementStage::Stop);
    assert!(error.detail.contains("invocation-addressed Stop"));
}

fn exited(code: i32) -> ExitStatus {
    std::os::unix::process::ExitStatusExt::from_raw(code << 8)
}

fn stop_stage(result: Result<(ExitStatus, Vec<u8>), RunError>) -> RetirementStage {
    stop_outcome(result).expect_err("failed Stop").stage
}

fn failed(code: i32, stderr: &str) -> Result<(ExitStatus, Vec<u8>), RunError> {
    Ok((exited(code), stderr.as_bytes().to_vec()))
}

#[test]
fn a_manager_refusal_or_an_unsent_stop_cannot_have_queued_a_job() {
    for stderr in [
        "Call failed: No unit with the specified invocation ID 0123456789abcdef0123456789abcdef known.\n",
        "Call failed: Unit fastgate.slice not loaded.\n",
        "Call failed: Operation refused, unit fastgate-x@1.slice may be requested by dependency \
         only (it is configured to refuse manual start/stop).\n",
    ] {
        assert_eq!(
            stop_stage(failed(1, stderr)),
            RetirementStage::Stop,
            "{stderr}"
        );
    }
    let unsent = RunError::NotSpawned(std::io::Error::other("deadline elapsed"));
    assert_eq!(stop_stage(Err(unsent)), RetirementStage::Stop);
    assert_eq!(stop_outcome(Ok((exited(0), Vec::new()))), Ok(()));
}

#[test]
fn every_other_failed_stop_may_have_queued_a_job() {
    let lost = RunError::Unconfirmed(std::io::Error::other("deadline elapsed"));
    let error = stop_outcome(Err(lost)).expect_err("lost reply");
    assert!(error.stop_may_be_queued(), "{error}");
    let refusal = "Call failed: Unit fastgate.slice not loaded.\n";
    let then_more = format!("{refusal}Failed to dump DBus message to JSON object\n");
    for (code, stderr) in [
        (42, ""),
        (1, ""),
        // busctl prints an accepted reply only after the call has returned.
        (
            1,
            "Failed to dump DBus message to JSON object: Cannot allocate memory\n",
        ),
        (1, "Call failed: Connection timed out\n"),
        (1, "Call failed: Connection reset by peer\n"),
        (1, "Call failed: Remote peer disconnected\n"),
        (1, "Call failed: Cannot allocate memory\n"),
        (1, "Call failed: Access denied\n"),
        (1, "Call failed: Unit fast gate.slice not loaded.\n"),
        (
            1,
            "Call failed: No unit with the specified invocation ID old known.\n",
        ),
        (42, refusal),
        (1, then_more.as_str()),
    ] {
        assert_eq!(
            stop_stage(failed(code, stderr)),
            RetirementStage::StopUnconfirmed,
            "{code} {stderr}"
        );
    }
    let killed = std::os::unix::process::ExitStatusExt::from_raw(9);
    assert_eq!(
        stop_stage(Ok((killed, refusal.as_bytes().to_vec()))),
        RetirementStage::StopUnconfirmed
    );
}

#[test]
fn only_an_unknown_kill_method_reports_that_kill_is_unavailable() {
    assert!(unknown_kill_method(
        b"Call failed: Unknown method Kill or interface org.freedesktop.systemd1.Unit.\n"
    ));
    assert!(!unknown_kill_method(b"Call failed: Unknown object."));
    assert!(!unknown_kill_method(b"Call failed: Access denied."));
}

#[test]
fn an_inactive_slice_placeholder_proves_no_unit_only_without_a_job_or_cgroup() {
    let inactive = "LoadState=loaded\nActiveState=inactive\nInvocationID=\nControlGroupId=0\n";
    assert!(inactive_without_job(&format!("{inactive}Job=\n")));
    assert!(!inactive_without_job(&format!("{inactive}Job=813\n")));
    assert!(!inactive_without_job(inactive));
    assert!(!inactive_without_job(
        "LoadState=not-found
Job=813
"
    ));
    assert!(!inactive_without_job(
        "LoadState=not-found
"
    ));
    assert!(!inactive_without_job(
        &format!("{inactive}Job=\n").replace("ControlGroupId=0", "ControlGroupId=90")
    ));
}

#[test]
fn a_live_runner_needs_manager_kill_only_when_the_pin_cannot_signal_or_prove_unlink() {
    let dir = tempfile::tempdir().unwrap();
    let pin = std::fs::File::open(dir.path()).unwrap().into();
    let control = dir.path().join("cgroup.kill");
    let invoked = "/org/freedesktop/systemd1/unit/fixture";
    let deadline = client::default_deadline();
    let stop = || {
        let calls = std::cell::RefCell::new(Vec::new());
        stop_runner_with(
            invoked,
            &pin,
            deadline,
            |object, end| {
                assert_eq!(object, invoked);
                assert!(end < deadline);
                calls.borrow_mut().push("Kill");
                KillAttempt::Addressed
            },
            |object, end| {
                assert_eq!((object, end), (invoked, deadline));
                calls.borrow_mut().push("Stop");
                Ok(())
            },
        )
        .unwrap();
        calls.into_inner()
    };
    assert_eq!(stop(), ["Kill", "Stop"], "missing control file");
    std::fs::write(&control, "").unwrap();
    assert_eq!(stop(), ["Stop"]);
    assert_eq!(std::fs::read(&control).unwrap(), b"1");
    std::fs::remove_file(&control).unwrap();
    std::fs::create_dir(&control).unwrap();
    assert_eq!(stop(), ["Kill", "Stop"], "cannot write control file");
    dir.close().unwrap();
    assert!(stop().is_empty(), "original pin is unlinked");
}
