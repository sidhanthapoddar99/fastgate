//! I3: a target's unit sits inside its lease's, and a nested command's lease inside the unit it
//! was started in.

use super::harness::{self, Made, SUBJECTS, Subject, Target, folder, made, pid_in, shell};
use crate::isolation::fake::Profile;
use crate::isolation::handle::{Handle, Membership};
use crate::isolation::{CreateFault, Unit};
use crate::producer::Sharing;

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
    let running = made.run(
        dir.path(),
        "sleep 150 & echo $! > \"$1\"; wait",
        &[&grandchild],
    );
    belongs_to_each(
        &made,
        pid_in(&grandchild),
        &[made.target.handle(), made.lease.handle()],
    );
    sits_inside(made.target.handle(), made.lease.handle());
    // A process group cannot hold a lease apart from the group it runs in.
    let grouped = matches!(
        subject,
        Subject::Group | Subject::GroupFollower | Subject::Fake(Profile::LinuxGroup)
    );
    match made.nest(&subject.lease_spec()) {
        Err(CreateFault::Unsubmitted(_)) if grouped => {}
        Ok(inner) if !grouped => {
            sits_inside(inner.handle(), made.target.handle());
            nested_target_belongs(&made, &inner);
            inner.close().expect("the nested lease ends");
        }
        Ok(inner) => panic!("a group nested a lease: {:?}", inner.handle()),
        Err(fault) => panic!("the nested lease was not made: {fault:?}"),
    }
    made.end(running);
}

/// A slice's folder lies in the folder of the slice around it. The other units have none, and are
/// told apart by their members.
fn sits_inside(inner: &Handle, outer: &Handle) {
    match (inner, outer) {
        (Handle::Slice { dir: inner, .. }, Handle::Slice { dir: outer, .. }) => {
            assert!(inner.starts_with(outer), "{inner:?} sits in {outer:?}");
        }
        (Handle::Fake { .. }, Handle::Fake { .. })
        | (Handle::Group { .. }, Handle::Group { .. }) => {}
        other => panic!("units of two backends: {other:?}"),
    }
}

fn belongs_to_each(made: &Made, pid: u32, units: &[&Handle]) {
    for unit in units {
        assert_eq!(made.membership(unit, pid), Membership::Member, "{unit:?}");
    }
}

/// A target of the nested lease holds work that belongs to every unit around it.
fn nested_target_belongs(made: &Made, inner: &Unit) {
    let target = Target::of(inner, 0);
    let dir = folder();
    let started = dir.path().join("started");
    let words = shell("echo $$ > \"$1\"; exec sleep 150", &[&started]);
    let running = target.start(dir.path(), &words, &[], &mut |_| {});
    let around = [target.handle(), inner.handle()];
    let units = [&around[..], &[made.target.handle(), made.lease.handle()]].concat();
    belongs_to_each(made, pid_in(&started), &units);
    // The outer target's work still runs beside it.
    target.end(vec![running], Sharing::SeparateCase);
}
