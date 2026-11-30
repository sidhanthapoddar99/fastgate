use super::*;

const START_CONFLICT: &str = concat!(
    "Call failed: Transaction for app-parent.slice/stop is destructive ",
    "(app-parent-child.slice has 'start' job queued, but 'stop' is included in transaction).\n",
);

#[test]
fn a_child_start_conflict_retries_the_same_invocation_with_the_same_cutoff() {
    let invocation = "/org/freedesktop/systemd1/unit/invocation/old";
    let deadline = Instant::now() + std::time::Duration::from_secs(2);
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
    let deadline = Instant::now() + Duration::from_secs(2);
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
        let error = retry_stop(deadline, &|| stopped, || {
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
fn only_a_confirmed_child_slice_start_conflict_is_retryable() {
    assert_eq!(
        stop_stage(failed(1, START_CONFLICT)),
        RetirementStage::StopChildStarting
    );
    for message in [
        START_CONFLICT.replace("app-parent-child.slice", "app-peer.slice"),
        START_CONFLICT.replace("'start' job queued", "'restart' job queued"),
        format!("{START_CONFLICT}Lost the reply\n"),
    ] {
        assert_eq!(
            stop_stage(failed(1, &message)),
            RetirementStage::StopUnconfirmed,
            "{message}"
        );
    }
}

#[test]
fn an_unavailable_invocation_kill_refuses_collection_and_has_no_fallback() {
    let invocation = "/org/freedesktop/systemd1/unit/invocation/old";
    let result = retire_object_with(
        invocation,
        Instant::now() + Duration::from_secs(1),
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
        Instant::now() + Duration::from_secs(1),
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
        "Call failed: Unit fast-gate.slice not loaded.\n",
        "Call failed: Operation refused, unit fast-gate-x@1.slice may be requested by dependency \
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
    let refusal = "Call failed: Unit fast-gate.slice not loaded.\n";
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
