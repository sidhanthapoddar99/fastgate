use super::*;
use std::time::Duration;

fn claim() -> SliceClaim {
    let name = super::super::name::slice_unit(None, &super::super::name::component('r', "run-1"));
    SliceClaim::new(&name, "run-1").expect("valid claim")
}

/// The exact properties systemd returns when a transient slice has just retired and a D-Bus
/// property query loads an inactive placeholder slice with systemd's synthesized description.
fn inactive_placeholder(name: &str) -> String {
    let stem = name.trim_end_matches(".slice");
    format!(
        "LoadState=loaded\nActiveState=inactive\nJob=\nDescription=Slice /{stem}\nControlGroup=\nControlGroupId=0\nInvocationID=\n"
    )
}

#[test]
fn a_slice_that_retires_during_observation_is_absent_not_another_owner() {
    let claim = claim();
    let root = tempfile::tempdir().expect("parent");
    let dir = root.path().join(claim.name());
    std::fs::create_dir(&dir).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let observed = claim
        .observe_kept_with(&dir, deadline, |_| {
            std::fs::remove_dir(&dir).unwrap();
            Ok(inactive_placeholder(claim.name()))
        })
        .expect("retired slice must not be reported as another owner");
    assert!(matches!(observed, Observed::Absent));
}

#[test]
fn an_inactive_placeholder_waits_for_its_cgroup_unlink_event() {
    let claim = claim();
    let root = tempfile::tempdir().expect("parent");
    let dir = root.path().join(claim.name());
    std::fs::create_dir(&dir).unwrap();
    let dir_bg = dir.clone();
    let collector = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(5));
        std::fs::remove_dir(&dir_bg).unwrap();
    });
    let began = Instant::now();
    let deadline = began + Duration::from_secs(5);
    let observed = claim
        .observe_kept_with(&dir, deadline, |_| Ok(inactive_placeholder(claim.name())))
        .expect("cgroup unlinks during observation");
    collector.join().unwrap();
    assert!(matches!(observed, Observed::Absent));
    assert!(began.elapsed() < COLLECTION_GRACE);
}

#[test]
fn an_inactive_placeholder_whose_cgroup_stays_is_unchecked_not_absent_or_other_owner() {
    let claim = claim();
    let root = tempfile::tempdir().expect("parent");
    let dir = root.path().join(claim.name());
    std::fs::create_dir(&dir).unwrap();
    let deadline = Instant::now() + Duration::from_millis(40);
    let fault = claim
        .observe_kept_with(&dir, deadline, |_| Ok(inactive_placeholder(claim.name())))
        .err()
        .expect("existing cgroup cannot be treated as absent");
    assert_eq!(fault.kind, Kind::Unchecked);
}

#[test]
fn an_active_slice_with_another_description_is_still_refused_as_other_owner() {
    let claim = claim();
    let root = tempfile::tempdir().expect("parent");
    let dir = root.path().join(claim.name());
    std::fs::create_dir(&dir).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let foreign = "LoadState=loaded\nActiveState=active\nJob=\nDescription=some other service\nControlGroup=/other.slice\nControlGroupId=99\nInvocationID=ea4ac4aa40234932a77e7697c100b227\n";
    let fault = claim
        .observe_kept_with(&dir, deadline, |_| Ok(foreign.into()))
        .err()
        .expect("active foreign owner must be refused");
    assert_eq!(fault.kind, Kind::OtherOwner);
    assert!(fault.why.contains("systemd reports another owner"));
}

#[test]
fn a_slice_that_vanishes_before_pinning_is_absent() {
    let claim = claim();
    let root = tempfile::tempdir().expect("parent");
    let dir = root.path().join(claim.name());
    std::fs::create_dir(&dir).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let active = format!(
        "LoadState=loaded\nActiveState=active\nJob=\nDescription={}\nControlGroup=/user.slice/{}\nControlGroupId=99\nInvocationID=ea4ac4aa40234932a77e7697c100b227\n",
        claim.description(),
        claim.name(),
    );
    let observed = claim
        .observe_kept_with(&dir, deadline, |_| {
            std::fs::remove_dir(&dir).unwrap();
            Ok(active)
        })
        .expect("slice that vanished before pinning is absent");
    assert!(matches!(observed, Observed::Absent));
}
