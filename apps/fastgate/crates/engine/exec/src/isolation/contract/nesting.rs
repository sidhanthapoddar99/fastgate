//! I3: a target's unit sits inside its lease's, and a nested command's lease inside the unit it
//! was started in.

use super::harness::{self, SUBJECTS, Subject, folder, made, pid_in};
use crate::isolation::CreateFault;
use crate::isolation::fake::Profile;
use crate::isolation::handle::{Handle, Membership};

#[test]
fn i3_target_and_nested_lease_units_sit_inside_their_parent() {
    harness::each(
        module_path!(),
        "i3_target_and_nested_lease_units_sit_inside_their_parent",
        &SUBJECTS,
        nested,
    );
}

fn nested(subject: Subject) {
    let made = made(subject, &[]);
    let dir = folder();
    let grandchild = dir.path().join("grandchild");
    let mut running = made.run(
        dir.path(),
        "sleep 30 & echo $! > \"$1\"; wait",
        &[&grandchild],
    );
    let pid = pid_in(&grandchild);
    for unit in [&made.target, &made.lease] {
        assert_eq!(
            made.membership(unit, pid),
            Membership::Member,
            "the target's grandchild belongs to {:?}",
            unit.handle()
        );
    }
    if let (Handle::Slice { dir: target, .. }, Handle::Slice { dir: lease, .. }) =
        (made.target.handle(), made.lease.handle())
    {
        assert!(target.starts_with(lease), "{target:?} sits in {lease:?}");
    }
    let inner = made
        .backend
        .create(Some(&made.target), &subject.lease_spec(), &|_| Ok(()));
    match (subject, inner) {
        // A process group cannot hold a lease apart from the group it runs in.
        (
            Subject::Group | Subject::GroupFollower | Subject::Fake(Profile::LinuxGroup),
            Err(CreateFault::Unsubmitted(_)),
        ) => {}
        (Subject::Group | Subject::GroupFollower | Subject::Fake(Profile::LinuxGroup), other) => {
            panic!("a group nested a lease: {:?}", other.err())
        }
        (_, Ok(inner)) => {
            match (inner.handle(), made.target.handle()) {
                (Handle::Slice { dir: inner, .. }, Handle::Slice { dir: outer, .. }) => {
                    assert!(inner.starts_with(outer), "{inner:?} sits in {outer:?}");
                }
                (Handle::Fake { .. }, Handle::Fake { .. }) => {}
                other => panic!("a nested lease of another backend: {other:?}"),
            }
            nested_target_belongs(&made, &inner);
            inner.close().expect("the nested lease ends");
        }
        (_, Err(fault)) => panic!("the nested lease was not made: {fault:?}"),
    }
    made.retire_target();
    running.child.wait().expect("reap the workload");
}

/// A target of the nested lease holds work that belongs to every unit around it.
fn nested_target_belongs(made: &harness::Made, inner: &crate::isolation::Unit) {
    let target = made
        .backend
        .create(Some(inner), &harness::target_spec(0), &|_| Ok(()))
        .expect("the nested lease's target");
    let dir = folder();
    let started = dir.path().join("started");
    let mut command = std::process::Command::new("/bin/sh");
    command
        .args(["-c", "echo $$ > \"$1\"; exec sleep 30", "contract"])
        .arg(&started);
    let mut running = made
        .backend
        .spawn(&target, &command, &dir.path().join("marker"))
        .expect("held")
        .release()
        .expect("released");
    let pid = pid_in(&started);
    for unit in [&target, inner, &made.target, &made.lease] {
        assert_eq!(
            made.membership(unit, pid),
            Membership::Member,
            "{:?}",
            unit.handle()
        );
    }
    assert!(matches!(
        target.retire(crate::isolation::stop::StopReason::Cancel, harness::GRACE),
        crate::isolation::handle::Retirement::Proved(_)
    ));
    running.child.wait().expect("reap the nested workload");
}
