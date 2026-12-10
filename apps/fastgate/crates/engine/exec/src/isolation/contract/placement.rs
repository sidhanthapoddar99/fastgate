//! I1 and I2: work is placed and recorded before it runs.

use super::harness::{self, SUBJECTS, Subject, folder, made, pid_in};
use crate::isolation::fake::log::{self, Call};
use crate::isolation::handle::{Handle, Membership};
use crate::isolation::{Claim, CreateFault};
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
    // The workload's first instruction names it, its second stops it, so what it is a member of
    // can be read before it does anything else.
    let held = made.spawn(
        dir.path(),
        "echo $$ > \"$1\"; kill -STOP $$; exec sleep 30",
        &[&ran],
    );
    std::thread::sleep(Duration::from_millis(300));
    assert!(!ran.exists(), "the workload ran before its release");
    assert_eq!(
        made.backend
            .membership(made.target.handle(), held.identity()),
        Membership::Member,
        "the held process is already in its unit"
    );
    let running = held.release().expect("released");
    let pid = pid_in(&ran);
    assert_eq!(
        pid, running.identity.pid,
        "the workload runs as the held process"
    );
    assert!(
        crate::isolation::poll::wait(Duration::from_secs(5), || stopped(pid)),
        "the workload stopped itself"
    );
    assert_eq!(made.membership(&made.target, pid), Membership::Member);
    made.retire_target();
    let mut child = running.child;
    child.wait().expect("reap the workload");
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
            Claim::Handle(handle) => named(handle),
        });
        Ok(())
    };
    let lease = backend
        .create(None, &subject.lease_spec(), &record)
        .expect("the lease's unit");
    assert_eq!(names.borrow().last(), Some(&named(lease.handle())));
    let target = backend
        .create(Some(&lease), &harness::target_spec(0), &record)
        .expect("the target's unit");
    assert_eq!(names.borrow().last(), Some(&named(target.handle())));

    let refused = backend.create(None, &subject.lease_spec(), &|_| {
        Err("the record could not be written".into())
    });
    match refused {
        Err(fault @ CreateFault::Unsubmitted(_)) => {
            assert!(fault.why().contains("could not be written"), "{fault:?}");
            assert!(!fault.leaves_unit());
        }
        other => panic!(
            "a unit whose name could not be recorded was made: {:?}",
            other.err()
        ),
    }
    drop(target);
    drop(lease);
    if matches!(subject, Subject::Fake(_)) {
        fake_calls_in_order(subject);
    }
}

/// The fake's own log shows the order: made, recorded, started, let run, retired and stopped,
/// then its evidence read.
fn fake_calls_in_order(subject: Subject) {
    let made = made(subject, &[]);
    let dir = folder();
    let mut running = made.run(dir.path(), "exec sleep 30", &[]);
    made.retire_target();
    let _ = made.target.seen(made.target.kind().retirement());
    running.child.wait().expect("reap the workload");
    let (Handle::Fake { id: lease }, Handle::Fake { id: target }) =
        (made.lease.handle(), made.target.handle())
    else {
        panic!("fake units");
    };
    let (lease, target) = (*lease, *target);
    let calls = log::calls(target);
    assert_eq!(
        calls[..5],
        [
            Call::Create(target),
            Call::Record(target),
            Call::Spawn(target),
            Call::Release(target),
            Call::Retire(target),
        ],
        "{calls:?}"
    );
    assert!(calls[5..].contains(&Call::Stop(target)), "{calls:?}");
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
