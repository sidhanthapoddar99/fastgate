//! Each fault a fake profile can show: the lease stays charged until its retirement is proved,
//! and what the unit shows names the cause.

use super::harness::{self, FAKES, GRACE, ROLE_ENV, Subject, alive, folder, made, pid_in};
use crate::capabilities::{CapEvent, Escape, Limit, NotApplied, Probed, Proof};
use crate::isolation::fake::{Driver, Fault, Profile, reported};
use crate::isolation::handle::{Presence, Retirement};
use crate::isolation::stop::StopReason;
use crate::isolation::types::CpuClass;
use crate::isolation::{CreateFault, job};
use fastgate_base::process::Identity;
use std::time::Duration;

#[test]
fn every_fault_keeps_the_lease_charged_and_names_its_cause() {
    harness::each(
        module_path!(),
        "every_fault_keeps_the_lease_charged_and_names_its_cause",
        &FAKES,
        each_fault,
    );
}

fn each_fault(subject: Subject) {
    let Subject::Fake(profile) = subject else {
        panic!("only a fake shows faults");
    };
    let mut shown = 0;
    for fault in Fault::ALL {
        if Driver::new(profile, &[fault]).is_err() {
            continue;
        }
        shown += 1;
        match fault {
            Fault::RefuseCreate => refused(subject),
            Fault::LostCreateReply => lost_reply(subject),
            Fault::CapKill | Fault::PolicedOver | Fault::CapReached => cap(subject, fault),
            Fault::RetireUnknown => retire_unknown(subject),
            Fault::EscapeOne => escape(subject, profile),
            Fault::SupervisorCrash => crash(subject, profile),
            Fault::SessionMismatch => session(subject),
            Fault::CpuRefused => cpu_refused(subject),
            Fault::CpuUndelegated => cpu_undelegated(subject),
            Fault::ProbeUnread => probe_unread(subject),
        }
    }
    assert!(shown >= 6, "{profile:?} showed only {shown} faults");
}

fn refused(subject: Subject) {
    let backend = subject.backend(&[Fault::RefuseCreate]);
    let recorded = std::cell::Cell::new(false);
    let made = backend.create(None, &subject.lease_spec(), &|_| {
        recorded.set(true);
        Ok(())
    });
    assert!(matches!(made, Err(CreateFault::Unsubmitted(_))));
    assert!(!recorded.get(), "a refused unit records nothing");
}

/// A unit whose maker heard no reply may exist, so its name keeps the room.
fn lost_reply(subject: Subject) {
    let backend = subject.backend(&[Fault::LostCreateReply]);
    let named = std::cell::RefCell::new(None);
    let made = backend.create(None, &subject.lease_spec(), &|claim| {
        if let crate::isolation::Claim::Handle(handle) = claim {
            named.replace(Some((*handle).clone()));
        }
        Ok(())
    });
    let fault = made.err().expect("no reply");
    assert!(fault.leaves_unit(), "{fault:?}");
    let handle = named
        .take()
        .expect("the unit was recorded before it was made");
    assert_eq!(backend.presence(&handle, None), Presence::Retiring);
    if let crate::isolation::handle::Handle::Fake { id } = handle {
        crate::isolation::fake::state::remove(id);
    }
}

/// Where the maker of a unit with no reply names it for the process that probes it.
const LOST_ENV: &str = "FG_TEST_CONTRACT_LOST";

#[test]
fn a_unit_with_no_reply_keeps_its_room_for_every_process() {
    harness::each(
        module_path!(),
        "a_unit_with_no_reply_keeps_its_room_for_every_process",
        &FAKES,
        lost_for_everyone,
    );
}

/// The maker hears no reply; another process that has only the unit's name finds it retiring.
fn lost_for_everyone(subject: Subject) {
    let probe = |id: u64| {
        let handle = crate::isolation::handle::Handle::Fake { id };
        subject.backend(&[]).presence(&handle, None)
    };
    if std::env::var_os(ROLE_ENV).is_some() {
        let id = std::env::var(LOST_ENV).expect("the unit's number");
        return assert_eq!(probe(id.parse().expect("a number")), Presence::Retiring);
    }
    let named = std::cell::Cell::new(None);
    let made =
        subject
            .backend(&[Fault::LostCreateReply])
            .create(None, &subject.lease_spec(), &|claim| {
                if let crate::isolation::Claim::Handle(crate::isolation::handle::Handle::Fake {
                    id,
                }) = claim
                {
                    named.set(Some(*id));
                }
                Ok(())
            });
    assert!(made.is_err_and(|fault| fault.leaves_unit()));
    let id = named.get().expect("the unit was recorded");
    let test = harness::test_name(
        module_path!(),
        "a_unit_with_no_reply_keeps_its_room_for_every_process",
    );
    let number = id.to_string();
    let probed = harness::run_child(
        &test,
        subject,
        &[
            (ROLE_ENV, std::path::Path::new("prober")),
            (LOST_ENV, std::path::Path::new(&number)),
        ],
    );
    crate::isolation::fake::state::remove(id);
    probed.expect("another process finds the unit retiring");
    assert_eq!(
        probe(id),
        Presence::Absent,
        "a forgotten unit holds nothing"
    );
}

fn cap(subject: Subject, fault: Fault) {
    let made = made(subject, &[fault]);
    let dir = folder();
    let mut running = made.run(dir.path(), "exec sleep 30", &[]);
    let retired = made.target.retire(StopReason::Cancel, GRACE);
    assert!(matches!(retired, Retirement::Proved(_)), "{retired:?}");
    let status = running.child.wait().expect("the workload ended");
    let seen = made.target.seen(made.target.kind().retirement());
    match fault {
        Fault::CapKill => {
            assert!(!status.success(), "a capped workload never passes");
            assert!(matches!(seen.cap, CapEvent::KernelKill { count } if count > 0));
        }
        Fault::PolicedOver => {
            assert!(!status.success(), "a policed workload never passes");
            assert!(
                matches!(seen.cap, CapEvent::Policed { .. }),
                "{:?}",
                seen.cap
            );
        }
        Fault::CapReached => {
            assert!(
                matches!(seen.cap, CapEvent::ReachedDuring { .. }),
                "{:?}",
                seen.cap
            );
        }
        _ => unreachable!("a cap fault"),
    }
    noted(subject, made.target.memory_note());
}

/// The target's note says how the limit acted, on the backends whose reports name it, and a
/// policed kill is never called a cap.
fn noted(subject: Subject, note: Option<String>) {
    match subject {
        Subject::Fake(Profile::Windows) => assert_eq!(
            note.as_deref(),
            Some("the run's commit cap was reached while this target ran")
        ),
        Subject::Fake(Profile::Macos) => {
            let note = note.expect("a policed kill is noted");
            assert!(note.starts_with("killed by fastgate: sampled"), "{note}");
            assert!(!note.contains("cap"), "{note}");
        }
        _ => assert_eq!(note, None, "a Linux report adds no note"),
    }
}

/// A census that cannot be read never proves retirement, and the room stays charged.
fn retire_unknown(subject: Subject) {
    let made = made(subject, &[Fault::RetireUnknown]);
    let dir = folder();
    let mut running = made.run(dir.path(), "exec sleep 30", &[]);
    match made.target.retire(StopReason::Cancel, GRACE) {
        Retirement::Unknown(why) => assert!(why.contains("census"), "{why}"),
        proved => panic!("an unreadable census proved {proved:?}"),
    }
    assert!(matches!(
        made.backend.presence(made.lease.handle(), None),
        Presence::Unknown(_)
    ));
    let _ = running.child.wait();
}

/// A grandchild that starts its own session is still ended, and a backend that tracks members
/// counts it.
fn escape(subject: Subject, profile: Profile) {
    let made = made(subject, &[Fault::EscapeOne]);
    let dir = folder();
    let mut running = made.run(dir.path(), "exec sleep 30", &[]);
    let found = crate::isolation::poll::wait(Duration::from_secs(5), || {
        matches!(
            made.target.census(),
            crate::isolation::handle::Census::Populated { members: Some(n) } if n >= 2
        )
    });
    assert!(found, "the escapee is a member");
    made.retire_target();
    let seen = made.target.seen(made.target.kind().retirement());
    match profile.declared().escape {
        Escape::SetsidPossible => assert!(seen.escaped >= 1, "{seen:?}"),
        Escape::BrokerOnly => assert_eq!(seen.escaped, 0, "a contained tree has no escapes"),
    }
    let _ = running.child.wait();
}

/// An owner cut off at release: a backend whose kernel ends a dead owner's tree ends it, and any
/// other keeps the room while the tree runs.
fn crash(subject: Subject, profile: Profile) {
    let made = made(subject, &[Fault::SupervisorCrash]);
    let dir = folder();
    let left = dir.path().join("left");
    let mut running = made.run(dir.path(), "sleep 30 & echo $! > \"$1\"; wait", &[&left]);
    let pid = pid_in(&left);
    if profile.declared().owner_death == crate::capabilities::OwnerDeath::KernelKill {
        assert!(
            crate::isolation::poll::wait(Duration::from_secs(10), || !alive(pid)),
            "the dead owner's tree is ended"
        );
    } else {
        std::thread::sleep(Duration::from_millis(300));
        assert!(alive(pid), "the tree runs on");
        assert_eq!(
            made.backend.presence(made.lease.handle(), None),
            Presence::Present
        );
    }
    made.retire_target();
    let _ = running.child.wait();
}

/// A prober that cannot see the unit keeps its room while the supervisor lives and after.
fn session(subject: Subject) {
    let made = made(subject, &[Fault::SessionMismatch]);
    let me = Identity::this().expect("this process");
    assert_eq!(
        made.backend.presence(made.lease.handle(), Some(&me)),
        Presence::Present
    );
    assert_eq!(
        made.backend.presence(made.lease.handle(), None),
        Presence::Retiring
    );
}

fn cpu_refused(subject: Subject) {
    let backend = subject.backend(&[Fault::CpuRefused]);
    let mut spec = subject.lease_spec();
    spec.cpu = Some(CpuClass::Suite);
    let lease = backend.create(None, &spec, &|_| Ok(())).expect("a lease");
    assert!(matches!(
        &lease.applied().cpu_weight,
        Limit::NotApplied { asked, why: NotApplied::Refused { os } }
            if *asked == job::limits::weight(CpuClass::Suite) && os.contains("error 50")
    ));
    let words = crate::capabilities::describe(lease.applied(), None).expect("degraded");
    assert!(
        words.line.contains("CPU weight refused by the OS"),
        "{}",
        words.line
    );
}

/// A systemd lease slice whose manager does not delegate the CPU controller reads its weight back
/// unverified while its memory and swap still hold. The words say so, but a run's report names
/// no limits on a Linux backend, so such a host adds no line to any run. The lease slice is the
/// queue's, above the run's own unit, which holds no limit, so it is read back with no unit made.
fn cpu_undelegated(subject: Subject) {
    let Subject::Fake(profile) = subject else {
        panic!("a fault shows only on a fake");
    };
    let driver = Driver::new(profile, &[Fault::CpuUndelegated]).expect("the fault");
    let mut spec = subject.lease_spec();
    spec.memory = Some(1 << 30);
    spec.cpu = Some(CpuClass::Suite);
    let applied = reported::applied(&driver, &spec).expect("the OS reports");
    assert!(matches!(
        &applied.cpu_weight,
        Limit::NotApplied { why: NotApplied::Unverified { why }, .. } if why.contains("cpu.weight")
    ));
    assert_eq!(applied.memory, Limit::Kernel(1 << 30));
    assert_eq!(applied.swap_off, Limit::Kernel(()));
    let words = crate::capabilities::describe(&applied, None).expect("degraded");
    assert!(
        words.line.contains("CPU weight unverified"),
        "{}",
        words.line
    );
    let kind = driver.declared().backend;
    let evidence = || reported::evidence(&driver, Proof::Kernel, CapEvent::None, 0);
    assert_eq!(
        kind.limits(&applied, evidence),
        None,
        "a Linux report names no limits"
    );
    assert_eq!(kind.memory_note(evidence), None);
}

fn probe_unread(subject: Subject) {
    let backend = subject.backend(&[Fault::ProbeUnread]);
    assert!(matches!(backend.declared().memory_cap, Probed::Unread(_)));
    let mut spec = subject.lease_spec();
    spec.memory = Some(1 << 30);
    let made = backend.create(None, &spec, &|_| Ok(()));
    let applied = match subject {
        // A run's own unit on Linux holds no cap, so asking one is refused before any probe
        // matters; a systemd lease's cap is held by the queue's slice above it, read back here
        // with no unit made.
        Subject::Fake(profile @ (Profile::LinuxGroup | Profile::LinuxSystemd)) => {
            assert!(matches!(made, Err(CreateFault::Unsubmitted(_))));
            if profile == Profile::LinuxGroup {
                return;
            }
            let driver = Driver::new(profile, &[Fault::ProbeUnread]).expect("the fault");
            reported::applied(&driver, &spec).expect("the OS reports")
        }
        _ => made.expect("a lease").applied().clone(),
    };
    assert!(matches!(
        applied.memory,
        Limit::NotApplied {
            why: NotApplied::Unverified { .. },
            ..
        }
    ));
}
