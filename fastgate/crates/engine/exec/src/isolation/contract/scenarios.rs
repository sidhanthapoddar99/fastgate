//! The run model's scenario at the unit level, once per backend: leaves of one lease run at once
//! and retire apart except in a process group.

use super::harness::{self, SUBJECTS, Subject, alive, ends, folder, made, pid_in};
use crate::capabilities::Kind;
use crate::isolation::fake::Profile;
use crate::isolation::handle::{Census, Membership, Retirement};
use crate::isolation::stop::{StopReason, StopSent, StopStep};
use std::path::Path;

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
    assert_eq!(made.backend.declared().parallel, !in_a_group(subject));
    for unit in [&made.lease, &made.target, &second] {
        assert_eq!(unit.parallel(), !in_a_group(subject));
        assert_eq!(unit.kind() == Kind::Group, in_a_group(subject));
    }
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
    // A run over a limit is killed at once, with no polite step first.
    match second.retire(StopReason::OverLimit, harness::GRACE) {
        Retirement::Proved(proof) => assert!(proof.meets(second.kind().retirement())),
        Retirement::Unknown(why) => panic!("the second target was not shown retired: {why}"),
    }
    assert!(ends(two));
    assert!(matches!(second.census(), Census::Empty(_)));
    first.child.wait().expect("reap the first leaf");
    other.child.wait().expect("reap the second leaf");
    if matches!(subject, Subject::Group | Subject::GroupFollower) {
        hard_stop(&made, dir.path());
    }
}

/// Sends the hard step alone to a leaf of a real group that ignores the polite one: in `apart` the
/// first retire already ended the group's whole tree, so no step was left to send there.
fn hard_stop(made: &harness::Made, dir: &Path) {
    let file = dir.join("three");
    let mut last = made.run(dir, &format!("trap '' TERM; {SLEEPS}"), &[&file]);
    let pid = pid_in(&file);
    let sent = made.target.stop(StopStep::Hard);
    assert_eq!(sent, Ok(StopSent::Sent(StopStep::Hard)));
    assert!(ends(pid), "a hard stop ends a group's leaf");
    last.child.wait().expect("reap the last leaf");
    made.retire_target();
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

fn sleeping(file: &Path) -> std::process::Command {
    let mut command = std::process::Command::new("/bin/sh");
    command.args(["-c", SLEEPS, "scenario"]).arg(file);
    command
}
