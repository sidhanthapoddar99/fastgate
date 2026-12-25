//! I1 and I2: work is placed and recorded before it runs.

use super::harness::{self, SUBJECTS, Subject, folder, made, pid_in, shell};
use crate::isolation::Claim;
use crate::isolation::fake::log::{self, Call};
use crate::isolation::handle::{Handle, Membership};
use crate::producer::Placement;
use std::cell::RefCell;
use std::time::Duration;

#[test]
fn i1_no_workload_runs_before_its_release_or_outside_its_unit() {
    harness::each(
        module_path!(),
        "i1_no_workload_runs_before_its_release_or_outside_its_unit",
        &SUBJECTS,
        held_then_placed,
    );
}

fn held_then_placed(subject: Subject) {
    let made = made(subject, &[]);
    let dir = folder();
    let ran = dir.path().join("ran");
    let mut held = None;
    // The workload's first instruction names it, its second stops it, so what it is a member of
    // can be read before it does anything else.
    let running = made.target.start(
        dir.path(),
        &shell("echo $$ > \"$1\"; kill -STOP $$; exec sleep 150", &[&ran]),
        &[],
        &mut |pid| {
            std::thread::sleep(Duration::from_millis(300));
            assert!(!ran.exists(), "the workload ran before its release");
            assert_eq!(
                made.membership(made.target.handle(), pid),
                Membership::Member,
                "the held process is already in its unit"
            );
            held = Some(pid);
        },
    );
    let pid = pid_in(&ran);
    assert_eq!(Some(pid), held, "the workload runs as the held process");
    assert_eq!(pid, running.id());
    assert!(
        harness::comes(|| stopped(pid)),
        "the workload stopped itself"
    );
    assert_eq!(
        made.membership(made.target.handle(), pid),
        Membership::Member
    );
    made.end(running);
}

fn stopped(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        fastgate_base::proc::Stat::parse(&stat).is_some_and(|f| f.state() == Some("T"))
    })
}

#[test]
fn i2_a_units_name_is_recorded_before_anything_can_run_in_it() {
    harness::each(
        module_path!(),
        "i2_a_units_name_is_recorded_before_anything_can_run_in_it",
        &SUBJECTS,
        recorded_first,
    );
}

fn recorded_first(subject: Subject) {
    let backend = subject.backend(&[]);
    let names = RefCell::new(Vec::new());
    let record = |claim: &Claim<'_>| {
        names.borrow_mut().push(match claim {
            Claim::Slice(claim) => claim.name().to_owned(),
            Claim::Lease(dir) => panic!("no lease holds this process: {}", dir.display()),
            Claim::Handle(handle) => named(handle),
        });
        Ok(())
    };
    let lease = backend
        .create(None, &subject.lease_spec(), &record)
        .expect("the lease's unit");
    assert_eq!(names.borrow().last(), Some(&named(lease.handle())));

    for failing in [1, 2] {
        refused_record_leaves_nothing(subject, failing);
    }
    drop(lease);
    if matches!(subject, Subject::Fake(_)) {
        fake_calls_in_order(subject);
    }
}

/// A record that fails at its `failing`th call leaves nothing on the host: when the record is
/// called, nothing of the unit exists yet, and after the failure nothing of it is left. A backend
/// that made its unit before recording it, or that left it behind, fails here. A unit recorded
/// once has only its first call; a slice is recorded before the manager is asked and again once
/// it is made, and a failure of the second stops what was made.
fn refused_record_leaves_nothing(subject: Subject, failing: usize) {
    let backend = subject.backend(&[]);
    let calls = std::cell::Cell::new(0);
    let group_before = rustix::process::getpgid(None).expect("this process's group");
    let seen = RefCell::new(None);
    let record = |claim: &Claim<'_>| {
        calls.set(calls.get() + 1);
        let host = Host::of(claim);
        if calls.get() == 1 {
            host.assert_absent("before its first record");
        }
        seen.replace(Some(host));
        if calls.get() == failing {
            return Err("the record could not be written".into());
        }
        Ok(())
    };
    // A name of its own, so the lease made above is not taken for what this one left.
    let mut spec = subject.lease_spec();
    spec.name.registration = format!("{}-refused-{failing}", spec.name.registration);
    let made = backend.create(None, &spec, &record);
    if calls.get() < failing {
        // This backend records its unit once, so there is no later call to fail.
        drop(made.expect("the lease's unit"));
        return;
    }
    match made {
        Err(fault) => {
            assert!(fault.why().contains("could not be written"), "{fault:?}");
            assert!(!fault.leaves_unit(), "{fault:?}");
        }
        Ok(_) => panic!("a unit whose name could not be recorded was made"),
    }
    let host = seen.take().expect("the record was called");
    host.assert_absent("after its record failed");
    assert_eq!(
        rustix::process::getpgid(None).expect("this process's group"),
        group_before,
        "a refused unit leaves this process's group as it was"
    );
}

/// What a record names, read back from the host.
enum Host {
    Slice(String),
    Fake(u64),
    Group,
}

impl Host {
    fn of(claim: &Claim<'_>) -> Self {
        match claim {
            Claim::Slice(claim) => Self::Slice(claim.name().to_owned()),
            Claim::Lease(dir) => panic!("no lease holds this process: {}", dir.display()),
            Claim::Handle(Handle::Fake { id }) => Self::Fake(*id),
            Claim::Handle(Handle::Group { .. }) => Self::Group,
            Claim::Handle(Handle::Slice { unit, .. }) => Self::Slice(unit.clone()),
        }
    }

    /// The host holds nothing of the unit: no active systemd unit and no cgroup folder, or no
    /// fake unit's folder and no process tagged for it. A stopped slice may take a moment to go.
    fn assert_absent(&self, when: &str) {
        match self {
            Self::Slice(name) => {
                use crate::isolation::systemd::cgroup;
                let dir = cgroup::dir(&format!(
                    "{}/{name}",
                    cgroup::manager::manager_cgroup_path()
                ));
                let gone = harness::comes(|| !dir.exists() && !active(name));
                assert!(gone, "{name} is on the host {when}: {}", dir.display());
            }
            Self::Fake(id) => {
                let dir = crate::isolation::fake::state::dir(*id).expect("the fake's folder");
                assert!(!dir.exists(), "fake unit {id} is on the host {when}");
                let members = crate::isolation::fake::scan::members(*id).expect("a census");
                assert!(
                    members.is_empty(),
                    "fake unit {id} holds {members:?} {when}"
                );
            }
            // A group is the one this process runs in, which a record cannot change.
            Self::Group => {}
        }
    }
}

/// Whether the user manager shows unit `name` active or on its way to it.
fn active(name: &str) -> bool {
    use crate::isolation::systemd::client::{Capture, run};
    let mut command = crate::isolation::systemd::cgroup::manager::user_command("systemctl");
    command.args([
        "--user",
        "show",
        "--property=ActiveState",
        "--value",
        "--",
        name,
    ]);
    let (_, stdout) =
        run(&mut command, Capture::Stdout, Duration::from_secs(5)).expect("ask the user manager");
    let state = String::from_utf8_lossy(&stdout);
    matches!(
        state.trim(),
        "active" | "activating" | "reloading" | "deactivating"
    )
}

/// The fake's own log shows the order: made, recorded, started, let run, killed, retired, then its
/// evidence read.
fn fake_calls_in_order(subject: Subject) {
    let made = made(subject, &[]);
    let dir = folder();
    let running = made.run(dir.path(), "exec sleep 150", &[]);
    made.end(running);
    let (Handle::Fake { id: lease }, Handle::Fake { id: target }) =
        (made.lease.handle(), made.target.handle())
    else {
        panic!("fake units");
    };
    let (lease, target) = (*lease, *target);
    let calls = log::calls(target);
    let started = match made.target.home().placement() {
        // Creation places the workload at once, so its handoff comes first.
        Placement::Atomic => [Call::Authorize(target), Call::ProducerStart(target)],
        Placement::Marker | Placement::Suspended => {
            [Call::ProducerStart(target), Call::Authorize(target)]
        }
    };
    assert_eq!(calls[..2], [Call::Create(target), Call::Record(target)]);
    assert_eq!(calls[2..4], started, "{calls:?}");
    let ended = [
        Call::Release(target),
        Call::Kill(target),
        Call::Stop(target),
    ];
    assert_eq!(calls[4..7], ended, "{calls:?}");
    assert!(calls[7..].contains(&Call::Retire(target)), "{calls:?}");
    assert_eq!(calls.last(), Some(&Call::Evidence(target)));
    assert_eq!(
        log::calls(lease),
        [Call::Create(lease), Call::Record(lease)]
    );
}

fn named(handle: &Handle) -> String {
    match handle {
        Handle::Slice { unit, .. } => unit.clone(),
        other => format!("{other:?}"),
    }
}
