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
        Subject::Group | Subject::GroupFollower => group_read_again(subject),
        Subject::Fake(_) => fake_read_again(subject),
    }
}

/// A slice whose `populated` flag cannot be read is unknown; once it can be, the same name answers
/// from what it reads now, every time it is asked, and unknown again once it cannot.
fn slice_read_again(subject: Subject) {
    let backend = subject.backend(&[]);
    let root = folder();
    let dir = root.path().join("fixture.slice");
    std::fs::create_dir(&dir).expect("a fixture cgroup folder");
    let handle = Handle::Slice {
        unit: "fixture.slice".into(),
        dir: dir.clone(),
        ownership: Default::default(),
    };
    let twice = || {
        [
            backend.presence(&handle, None),
            backend.presence(&handle, None),
        ]
    };
    twice().into_iter().for_each(assert_unknown);
    std::fs::write(dir.join("cgroup.events"), "populated 0\n").expect("no processes");
    assert_eq!(twice(), [Presence::Absent, Presence::Absent]);
    std::fs::write(dir.join("cgroup.events"), "populated 1\n").expect("one process");
    assert_eq!(twice(), [Presence::Present, Presence::Present]);
    std::fs::remove_file(dir.join("cgroup.events")).expect("unreadable again");
    twice().into_iter().for_each(assert_unknown);
}

/// A group whose leader cannot be named is unknown each time it is asked. A live group answers
/// present each time, and absent each time once it ends. The group a run's unit names is the one
/// this process runs in, whether or not it leads it, and it is present.
fn group_read_again(subject: Subject) {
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
    let twice = |handle: &Handle| {
        [
            backend.presence(handle, None),
            backend.presence(handle, None),
        ]
    };
    twice(&nobody).into_iter().for_each(assert_unknown);

    let mut command = std::process::Command::new("/bin/sleep");
    command.arg("30");
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = fastgate_base::reaper::spawn(&mut command).expect("a group of its own");
    let live = Handle::Group {
        leader: Identity::of(child.id())
            .expect("read the leader")
            .expect("the leader lives"),
    };
    assert_eq!(twice(&live), [Presence::Present, Presence::Present]);
    child.kill().expect("end the group");
    child.wait().expect("reap the group's leader");
    assert_eq!(twice(&live), [Presence::Absent, Presence::Absent]);

    let lease = backend
        .create(None, &subject.lease_spec(), &|_| Ok(()))
        .expect("the run's group");
    let Handle::Group { leader } = lease.handle() else {
        panic!("a group's handle");
    };
    let group = rustix::process::getpgid(None).expect("this process's group");
    assert_eq!(leader.pid as i32, group.as_raw_nonzero().get());
    assert_eq!(
        leader.pid == std::process::id(),
        subject == Subject::Group,
        "the follower runs in a group it does not lead"
    );
    assert_eq!(
        twice(lease.handle()),
        [Presence::Present, Presence::Present]
    );
    assert_eq!(
        backend.current().expect("this process's group").as_ref(),
        Some(lease.handle()),
        "the unit this process runs in is the run's group"
    );
}

/// A fake whose census cannot be read is unknown; the same unit asked through a fake that can read
/// it answers from what runs now.
fn fake_read_again(subject: Subject) {
    let made = made(subject, &[]);
    let dir = folder();
    let mut running = made.run(dir.path(), "exec sleep 30", &[]);
    let blind = subject.backend(&[Fault::RetireUnknown]);
    assert_unknown(blind.presence(made.target.handle(), None));
    for _ in 0..2 {
        assert_eq!(
            made.backend.presence(made.target.handle(), None),
            Presence::Present
        );
    }
    made.retire_target();
    running.child.wait().expect("reap the workload");
    assert_unknown(blind.presence(made.target.handle(), None));
    for _ in 0..2 {
        assert_eq!(
            made.backend.presence(made.target.handle(), None),
            Presence::Absent
        );
    }
}

fn assert_unknown(presence: Presence) {
    match presence {
        Presence::Unknown(why) => assert!(!why.trim().is_empty(), "an unknown names its reason"),
        other => panic!("an unreadable unit answered {other:?}"),
    }
}
