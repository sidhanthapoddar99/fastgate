//! I8: an answer that could not be read is `Unknown` with its reason, which keeps the room, and the
//! next ask reads the unit again instead of keeping the old answer.

use super::harness::{self, SUBJECTS, Subject, folder, made};
use crate::isolation::fake::Fault;
use crate::isolation::handle::{Handle, Presence};
use fastgate_base::process::{Birth, BootToken, Identity};

#[test]
fn i8_an_unknown_answer_carries_its_reason_and_is_read_again() {
    harness::each(
        module_path!(),
        "i8_an_unknown_answer_carries_its_reason_and_is_read_again",
        &SUBJECTS,
        read_again,
    );
}

fn read_again(subject: Subject) {
    match subject {
        Subject::Systemd => slice_read_again(subject),
        Subject::Group => group_unknown(subject),
        Subject::Fake(_) => fake_read_again(subject),
    }
}

/// A slice whose process list cannot be read is unknown; once it can be, the same name answers
/// from what it reads now.
fn slice_read_again(subject: Subject) {
    let backend = subject.backend(&[]);
    let root = folder();
    let dir = root.path().join("fixture.slice");
    std::fs::create_dir(&dir).expect("a fixture cgroup folder");
    let handle = Handle::Slice {
        unit: "fixture.slice".into(),
        dir: dir.clone(),
    };
    assert_unknown(backend.presence(&handle, None));
    std::fs::write(dir.join("cgroup.procs"), "").expect("no processes");
    assert_eq!(backend.presence(&handle, None), Presence::Absent);
    std::fs::write(dir.join("cgroup.procs"), "1\n").expect("one process");
    assert_eq!(backend.presence(&handle, None), Presence::Present);
}

/// A group whose leader cannot be named is unknown; a group this process leads is present.
fn group_unknown(subject: Subject) {
    let backend = subject.backend(&[]);
    let nobody = Handle::Group {
        leader: Identity {
            pid: 0,
            birth: Birth::LinuxTicks {
                ticks: 0,
                boot: BootToken::new("fixture"),
            },
        },
    };
    assert_unknown(backend.presence(&nobody, None));
    let leader = Handle::Group {
        leader: Identity::this().expect("this process"),
    };
    assert_eq!(backend.presence(&leader, None), Presence::Present);
}

/// A fake whose census cannot be read is unknown; the same unit asked through a fake that can read
/// it answers from what runs now.
fn fake_read_again(subject: Subject) {
    let made = made(subject, &[]);
    let dir = folder();
    let mut running = made.run(dir.path(), "exec sleep 30", &[]);
    let blind = subject.backend(&[Fault::RetireUnknown]);
    assert_unknown(blind.presence(made.target.handle(), None));
    assert_eq!(
        made.backend.presence(made.target.handle(), None),
        Presence::Present
    );
    made.retire_target();
    running.child.wait().expect("reap the workload");
    assert_unknown(blind.presence(made.target.handle(), None));
    assert_eq!(
        made.backend.presence(made.target.handle(), None),
        Presence::Absent
    );
}

fn assert_unknown(presence: Presence) {
    match presence {
        Presence::Unknown(why) => assert!(!why.trim().is_empty(), "an unknown names its reason"),
        other => panic!("an unreadable unit answered {other:?}"),
    }
}
