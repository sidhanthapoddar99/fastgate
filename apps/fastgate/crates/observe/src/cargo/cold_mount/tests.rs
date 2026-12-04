use super::*;
use crate::Outcome;
use std::fs::DirBuilder;
use std::os::unix::fs::DirBuilderExt;

#[test]
fn a_private_mode_on_another_owners_directory_is_not_a_cargo_mount() {
    let fixture = tempfile::tempdir().unwrap();
    let fd = directory(fixture.path()).unwrap();
    let mut identity = CargoTargetIdentity::of(fd).unwrap();
    assert!(identity.protected());
    identity.uid ^= 1;
    assert!(!identity.protected());
}

#[test]
fn a_preexisting_target_does_not_give_the_launcher_creation_credit() {
    let fixture = tempfile::tempdir().unwrap();
    let target = fixture.path().join("target");
    DirBuilder::new().mode(0o700).create(&target).unwrap();
    assert!(ColdCargoMount::create(&target, "debug").is_err());
    std::fs::write(target.join("previous.rmeta"), b"existing").unwrap();
    assert!(ColdCargoMount::create(&target, "debug").is_err());
}

#[test]
fn creation_credit_requires_an_empty_root_at_launch() {
    let fixture = tempfile::tempdir().unwrap();
    let target = fixture.path().join("target");
    let proof = ColdCargoMount::create(&target, "debug").unwrap();
    assert!(proof.verify_start().unwrap());
    std::fs::write(target.join("planted.rmeta"), b"not created by Cargo").unwrap();
    assert!(!proof.verify_start().unwrap());
}

#[test]
fn only_cargos_root_stat_followed_by_its_own_profile_mkdir_is_marked() {
    let fixture = tempfile::tempdir().unwrap();
    let target = fixture.path().join("target");
    let profile = target.join("debug");
    let mut proof = ColdCargoMount::create(&target, "debug").unwrap();
    let setup = Question {
        order: 1,
        pid: 1,
        call: "statx",
        act: Act::Stat,
        base: Base::Root,
        path: target.clone(),
        follow: Follow::Follow,
        flags: "AT_STATX_SYNC_AS_STAT".into(),
        outcome: Outcome::Ok,
        kernel: None,
    };
    let mkdir = Question {
        order: 2,
        call: "mkdir",
        act: Act::Change,
        path: profile.clone(),
        ..setup.clone()
    };
    proof.observe_setup(&setup, &target, true);
    proof.observe_setup(&mkdir, &profile, false);
    assert!(proof.checked_anchor(1, 1, &target).unwrap().is_none());
    proof.observe_setup(&mkdir, &profile, true);
    assert!(proof.checked_anchor(1, 1, &target).unwrap().is_some());
    assert!(proof.checked_anchor(1, 2, &target).unwrap().is_none());
}

#[test]
fn a_rename_away_and_back_cannot_establish_the_root_for_an_earlier_probe() {
    let fixture = tempfile::tempdir().unwrap();
    let target = fixture.path().join("target");
    let moved = fixture.path().join("moved");
    let mut proof = ColdCargoMount::create(&target, "debug").unwrap();
    proof.record_call(0, 1);
    let rename = Question {
        order: 1,
        pid: 2,
        call: "rename",
        act: Act::Change,
        base: Base::Root,
        path: target.clone(),
        follow: Follow::NoFollow,
        flags: String::new(),
        outcome: Outcome::Ok,
        kernel: None,
    };
    std::fs::rename(&target, &moved).unwrap();
    std::fs::rename(&moved, &target).unwrap();
    proof.observe_topology(&rename, &target);
    assert!(proof.checked_anchor(0, 1, &target).is_err());
}

#[test]
fn a_replacement_directory_in_the_same_private_path_loses_authenticated_trust() {
    let fixture = tempfile::tempdir().unwrap();
    let target = fixture.path().join("target");
    let created = ColdCargoMount::create(&target, "debug")
        .unwrap()
        .creation_identity();
    let trusted = TrustedCargoTarget::capture(target.clone(), created).unwrap();
    assert_eq!(trusted.verified(), Some(target.as_path()));

    std::fs::rename(&target, fixture.path().join("previous-target")).unwrap();
    DirBuilder::new().mode(0o700).create(&target).unwrap();
    assert!(trusted.verified().is_none());
    assert!(TrustedCargoTarget::capture(target, created).is_err());
}

#[test]
fn a_traced_rename_away_and_back_invalidates_authenticated_trust() {
    let fixture = tempfile::tempdir().unwrap();
    let target = fixture.path().join("target");
    let created = ColdCargoMount::create(&target, "debug")
        .unwrap()
        .creation_identity();
    let mut trusted = TrustedCargoTarget::capture(target.clone(), created).unwrap();
    let rename = Question {
        order: 1,
        pid: 2,
        call: "rename",
        act: Act::Change,
        base: Base::Root,
        path: target.clone(),
        follow: Follow::NoFollow,
        flags: String::new(),
        outcome: Outcome::Ok,
        kernel: None,
    };
    trusted.observe_topology(&rename, &target);
    assert!(trusted.verified().is_none());
}
