//! The run model's scenarios at the unit level, once per backend: leaves of one lease run at
//! once and retire apart except in a process group, and a failing leaf stops its siblings.

use super::harness::{self, SUBJECTS, Subject, alive, ends, folder, made, pid_in};
use crate::isolation::fake::Profile;
use crate::isolation::handle::{Census, Membership, Retirement};
use crate::isolation::stop::StopReason;

/// A workload that names itself and sleeps.
const SLEEPS: &str = "echo $$ > \"$1\"; exec sleep 30";

#[test]
fn leaves_run_apart_except_in_a_group() {
    harness::each(
        module_path!(),
        "leaves_run_apart_except_in_a_group",
        &SUBJECTS,
        apart,
    );
}

fn in_a_group(subject: Subject) -> bool {
    matches!(
        subject,
        Subject::Group | Subject::GroupFollower | Subject::Fake(Profile::LinuxGroup)
    )
}

/// Two targets of one lease each run a leaf at the same time. Where the backend holds them apart,
/// retiring one leaves the other running; a group holds one tree, so retiring one ends both,
/// which is why a group runs its leaves one at a time.
fn apart(subject: Subject) {
    let made = made(subject, &[]);
    let second = made
        .backend
        .create(Some(&made.lease), &harness::target_spec(1), &|_| Ok(()))
        .expect("the second target's unit");
    assert_eq!(made.target.parallel(), !in_a_group(subject));
    assert_eq!(second.parallel(), !in_a_group(subject));
    let dir = folder();
    let (one, two) = (dir.path().join("one"), dir.path().join("two"));
    let mut first = made.run(dir.path(), SLEEPS, &[&one]);
    let mut other = made
        .backend
        .spawn(&second, &sleeping(&two), &dir.path().join("marker-two"))
        .expect("held")
        .release()
        .expect("released");
    let (one, two) = (pid_in(&one), pid_in(&two));
    assert!(alive(one) && alive(two), "both leaves run at once");
    assert_eq!(made.membership(&second, two), Membership::Member);
    made.retire_target();
    assert!(ends(one));
    after_one_retired(subject, &second, two);
    assert!(matches!(
        second.retire(StopReason::Cancel, harness::GRACE),
        Retirement::Proved(_)
    ));
    assert!(ends(two));
    first.child.wait().expect("reap the first leaf");
    other.child.wait().expect("reap the second leaf");
}

/// Where the backend holds the leaves apart, the second runs on once the first is retired; in a
/// real group, whose targets share one tree, it ended with the first.
fn after_one_retired(subject: Subject, second: &crate::isolation::Unit, two: u32) {
    if second.parallel() {
        assert!(alive(two), "the other leaf runs on");
        assert!(matches!(second.census(), Census::Populated { .. }));
    } else if matches!(subject, Subject::Group | Subject::GroupFollower) {
        assert!(ends(two), "a group's targets share one tree");
    }
}

#[test]
fn a_failing_leaf_stops_its_siblings() {
    harness::each(
        module_path!(),
        "a_failing_leaf_stops_its_siblings",
        &SUBJECTS,
        fail_fast,
    );
}

/// One leaf fails while a sibling runs; the sibling's unit is stopped, as fail-fast does, and
/// shown empty before its room comes back.
fn fail_fast(subject: Subject) {
    let made = made(subject, &[]);
    let sibling = made
        .backend
        .create(Some(&made.lease), &harness::target_spec(1), &|_| Ok(()))
        .expect("the sibling's unit");
    let dir = folder();
    let started = dir.path().join("sibling");
    let mut running = made
        .backend
        .spawn(
            &sibling,
            &sleeping(&started),
            &dir.path().join("marker-sibling"),
        )
        .expect("held")
        .release()
        .expect("released");
    let pid = pid_in(&started);
    let mut failing = made.run(dir.path(), "exit 3", &[]);
    let status = failing.child.wait().expect("the failing leaf ends");
    assert_eq!(status.code(), Some(3));
    match sibling.retire(StopReason::Cancel, harness::GRACE) {
        Retirement::Proved(proof) => assert!(proof.meets(sibling.kind().retirement())),
        Retirement::Unknown(why) => panic!("the sibling was not shown retired: {why}"),
    }
    assert!(ends(pid), "fail-fast ends the sibling");
    assert!(matches!(sibling.census(), Census::Empty(_)));
    running.child.wait().expect("reap the sibling");
    made.retire_target();
}

fn sleeping(file: &std::path::Path) -> std::process::Command {
    let mut command = std::process::Command::new("/bin/sh");
    command.args(["-c", SLEEPS, "scenario"]).arg(file);
    command
}
