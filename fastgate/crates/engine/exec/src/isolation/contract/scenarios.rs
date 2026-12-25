//! The run model's scenario at the unit level, once per backend: leaves of one lease run at once
//! and retire apart except in a process group.

use super::harness::{self, SUBJECTS, Subject, Target, alive, ends, folder, made, pid_in, shell};
use crate::capabilities::Kind;
use crate::isolation::fake::Profile;
use crate::isolation::handle::{Census, Membership};
use crate::producer::Sharing;

/// A workload that names itself and sleeps.
const SLEEPS: &str = "echo $$ > \"$1\"; exec sleep 150";

/// As [`SLEEPS`], and it ignores a polite stop, so only a hard one ends it.
const STAYS: &str = "trap '' TERM; echo $$ > \"$1\"; exec sleep 150";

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
/// ending one leaves the other running; a real group holds one tree, so ending one ends both,
/// which is why a group runs its leaves one at a time.
fn apart(subject: Subject) {
    let made = made(subject, &[]);
    let second = Target::of(&made.lease, 1);
    assert_eq!(made.backend.declared().parallel, !in_a_group(subject));
    assert_eq!(made.lease.parallel(), !in_a_group(subject));
    for target in [&made.target, &second] {
        assert_eq!(target.home().kind() == Kind::Group, in_a_group(subject));
    }
    let dir = folder();
    let (one, two) = (dir.path().join("one"), dir.path().join("two"));
    let first = made.run(dir.path(), SLEEPS, &[&one]);
    let other = second.start(dir.path(), &shell(STAYS, &[&two]), &[], &mut |_| {});
    let (one, two) = (pid_in(&one), pid_in(&two));
    assert!(alive(one) && alive(two), "both leaves run at once");
    assert_eq!(made.membership(second.handle(), two), Membership::Member);
    if matches!(subject, Subject::Group | Subject::GroupFollower) {
        made.target.end(vec![first, other], Sharing::Exclusive);
    } else {
        made.target.end(vec![first], Sharing::SeparateCase);
        assert!(ends(one));
        assert!(alive(two), "the other leaf runs on");
        assert!(matches!(second.census(), Census::Populated { .. }));
        second.end(vec![other], Sharing::Exclusive);
    }
    assert!(ends(one) && ends(two), "a hard stop ends every leaf");
    assert!(second.empty());
}
