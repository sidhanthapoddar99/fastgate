use super::*;
use crate::InputKind;
use std::{collections::BTreeSet, process::Command, sync::mpsc, thread};

const SHORT_BUDGET: Duration = Duration::from_millis(25);
const FIXTURE_DEADLINE: Duration = Duration::from_secs(2);

#[test]
fn tracer_preflight_respects_the_remaining_producer_budget() {
    let mut recorder = Recorder::new(
        Policy::project("/fixture".into()),
        RunIdentity {
            run_id: "run".into(),
            target: "target".into(),
            lane: "whole".into(),
        },
    );
    let error = recorder
        .begin(Some(Instant::now()))
        .err()
        .expect("expired producer cap");
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert!(
        recorder
            .finish()
            .unkeyable()
            .contains(&Unkeyable::AuditProbeTimedOut)
    );
}

#[test]
fn a_retained_writer_cannot_hold_the_trace_open() {
    let trace = Trace::start("/fixture".into(), None, Setup::Audit).unwrap();
    let retained = rustix::io::dup(&trace.writer).unwrap();
    let (release, hold) = mpsc::channel::<()>();
    let owner = thread::spawn(move || {
        let _ = hold.recv_timeout(FIXTURE_DEADLINE);
        drop(retained);
    });
    let result = trace.finish(Instant::now() + SHORT_BUDGET);
    drop(release);
    owner.join().unwrap();
    assert_eq!(
        result.err().expect("trace deadline").kind(),
        io::ErrorKind::TimedOut
    );
}

#[test]
fn a_stuck_post_run_probe_refuses_evidence_and_releases_the_launcher() {
    let mut recorder = Recorder::new(
        Policy::project("/fixture".into()),
        RunIdentity {
            run_id: "run".into(),
            target: "target".into(),
            lane: "whole".into(),
        },
    );
    let (release, stalled) = mpsc::channel::<()>();
    let (started, seen) = mpsc::channel();
    recorder.collect(Instant::now() + SHORT_BUDGET, move || {
        started.send(()).unwrap();
        let _ = stalled.recv_timeout(FIXTURE_DEADLINE);
        Err(io::Error::other("fixture probe finished"))
    });
    drop(release);
    seen.recv_timeout(FIXTURE_DEADLINE).expect("probe started");
    let evidence = recorder.finish();
    assert!(evidence.inputs().is_empty());
    assert!(
        evidence
            .unkeyable()
            .contains(&Unkeyable::FinalizationTimedOut)
    );
}

#[test]
fn the_recorder_keeps_environment_names_only() {
    let mut recorder = Recorder::new(
        Policy::project("/fixture".into()),
        RunIdentity {
            run_id: "run".into(),
            target: "target".into(),
            lane: "whole".into(),
        },
    );
    recorder.environment(["_VALID2", "OTHER", "OTHER=fixture-secret", ""].map(str::to_owned));
    let evidence = recorder.finish();
    assert_eq!(
        evidence.declared_environment(),
        &BTreeSet::from(["_VALID2".into(), "OTHER".into()])
    );
    assert!(
        evidence
            .unkeyable()
            .contains(&Unkeyable::InvalidEnvironmentName)
    );
}

#[test]
fn contradictory_or_unknown_presence_cannot_supply_a_key() {
    let mut recorder = Recorder::new(
        Policy::project("/fixture".into()),
        RunIdentity {
            run_id: "run".into(),
            target: "target".into(),
            lane: "whole".into(),
        },
    );
    for presence in [Presence::Present, Presence::Missing, Presence::Unknown] {
        recorder.classifier.policy.record(
            &mut recorder.evidence,
            trace::Access {
                kind: InputKind::Metadata,
                path: "/fixture/input".into(),
                resolved: None,
                presence,
            },
        );
    }
    let evidence = recorder.finish();
    assert_eq!(evidence.inputs().len(), 3);
    assert!(
        evidence
            .unkeyable()
            .contains(&Unkeyable::ContradictoryPresence)
    );
    assert!(evidence.unkeyable().contains(&Unkeyable::UnknownPresence));
}

#[test]
fn the_pinned_tracer_refuses_system_v_shared_memory() {
    assert!(
        version::supported(STRACE, Instant::now() + FIXTURE_DEADLINE).unwrap(),
        "the recorder requires strace 7.0"
    );
    let root = std::env::current_dir().expect("fixture working directory");
    let trace = Trace::start(root, None, Setup::Audit).expect("trace pipe");
    let prefix = trace.prefix();
    let status = Command::new(&prefix[0])
        .args(&prefix[1..])
        .args([
            "/usr/bin/perl",
            "-e",
            r"use IPC::SysV qw(IPC_PRIVATE IPC_RMID);
              my $id = shmget(IPC_PRIVATE, 4096, 0600);
              defined($id) or die 'private shmget failed';
              shmctl($id, IPC_RMID, 0) or die 'private shmctl IPC_RMID failed';",
        ])
        .status()
        .expect("trace the private shared-memory fixture");
    assert!(status.success(), "the shared-memory syscall must succeed");
    let observed = trace
        .finish(Instant::now() + FIXTURE_DEADLINE)
        .expect("trace reader");
    assert!(observed.matches_exit(Some(0)));
    assert!(
        observed
            .faults
            .contains(&Unkeyable::UnsupportedOperation("shmget".to_owned())),
        "{:?}",
        observed.faults
    );
}

#[test]
fn the_audit_reading_still_refuses_a_real_fanotify_group() {
    let root = std::env::current_dir().expect("fixture working directory");
    let trace = Trace::start(root, None, Setup::Audit).expect("trace pipe");
    let prefix = trace.prefix();
    let status = Command::new(&prefix[0])
        .args(&prefix[1..])
        .args([
            "/usr/bin/perl",
            "-e",
            r#"require "syscall.ph";
               syscall(&SYS_fanotify_init, 0x200, 0) >= 0 or die "fanotify_init: $!";"#,
        ])
        .status()
        .expect("trace the fanotify fixture");
    assert!(status.success(), "the fanotify group must be made");
    let observed = trace
        .finish(Instant::now() + FIXTURE_DEADLINE)
        .expect("trace reader");
    assert!(observed.matches_exit(Some(0)));
    assert!(
        observed
            .faults
            .contains(&Unkeyable::UnsupportedOperation("fanotify_init".to_owned())),
        "{:?}",
        observed.faults
    );
}

mod modes;
mod narrow;
mod narrow_deleted;
