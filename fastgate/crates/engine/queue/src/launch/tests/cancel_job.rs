use super::*;

#[test]
fn a_cancel_after_manager_acceptance_retires_the_slice_before_releasing_the_lease() {
    let root = tempfile::tempdir().expect("private store");
    let (store, mut lease, slice) = planned(root.path());
    let registration = lease.registration();
    let marker = root.path().join("unexpected-payload");
    let mut monitor = None;
    let mut receipt = None;
    let outcome = lease
        .launch_with_creator(
            &["touch".into(), marker.clone().into_os_string()],
            StartWait::For(Duration::from_secs(60)),
            |_| panic!("the cancelled lease must not spawn its launcher"),
            |planned, ack, cap, weight| {
                assert_eq!(planned.dir(), slice.dir());
                let accepted = Monitor::accepted(&slice, ack, cap, weight);
                let owner = accepted.owner.clone();
                monitor = Some(accepted);
                receipt = Some(store.dir("launch").join(ack));
                store
                    .mark_cancel(&registration.run, Some(registration.seq))
                    .unwrap();
                Ok(owner)
            },
        )
        .expect("retire a cancelled launch");
    assert!(matches!(outcome, Launch::Cancelled));
    assert!(!slice.dir().exists());
    assert!(!marker.exists());
    assert!(!receipt.unwrap().exists());
    drop(monitor);
    lease.release().unwrap();
    assert!(store.scan().unwrap().charged_leases().next().is_none());
}

#[test]
fn a_failed_unstarted_stop_keeps_the_slice_charged() {
    use fastgate_exec::isolation::systemd::scope::RetirementStage;

    let root = tempfile::tempdir().unwrap();
    let (store, lease, slice) = planned(root.path());
    let registration = lease.registration();
    let receipt = reserve_ack(&store, &registration).unwrap();
    let ack = ack_name(&receipt);
    assert!(
        lease
            .mark_launching(Some(&slice), &registration, ack, None)
            .unwrap()
    );
    let mut monitor = None;
    lease
        .submit_slice(&slice, &registration, ack, None, || {
            let accepted = Monitor::accepted(
                &slice,
                ack,
                lease.memory(),
                fastgate_exec::isolation::systemd::lease::EDIT_WEIGHT,
            );
            let owner = accepted.owner.clone();
            monitor = Some(accepted);
            Ok(owner)
        })
        .unwrap();
    let monitor = monitor.unwrap();
    store
        .mark_cancel(&registration.run, Some(registration.seq))
        .unwrap();

    let fault = lease
        .retire_unstarted_slice(&slice, &registration, ack, &monitor.owner, |_, _| {
            Err(RetirementError::new(
                RetirementStage::Stop,
                "injected Stop failure",
            ))
        })
        .expect_err("manager cannot prove retirement");
    assert!(fault.cause.contains("injected Stop failure"));
    let pending = store.dir("cleanup").join(format!("{ack}.monitor"));
    assert_pending_charge(&store, lease, &pending);
    removed(&store, &slice, &pending);
    assert!(store.scan().unwrap().charged_leases().next().is_none());
}
