//! I9: a sweeper never touches a unit whose supervisor lives, or one it cannot prove is the run's,
//! and two sweepers that race end the tree once and reach nothing outside it. Whether a lease's
//! lock is held is the queue's to read, so the locked half of I9 is tested with the queue's claim.

use super::harness::{self, ROLE_ENV, SUBJECTS, Subject, alive, ends, folder, made, pid_in};
use super::retirement::{Orphaned, orphaned, supervise, sweep_refusal, try_end_tree};
use crate::capabilities::OwnerDeath;
use crate::isolation::handle::{Census, Handle, Presence, Swept};
use fastgate_base::process::{Birth, Identity};
use std::os::unix::process::CommandExt;
use std::time::Duration;

#[test]
fn i9_a_sweeper_never_touches_a_unit_whose_supervisor_lives() {
    harness::each(
        module_path!(),
        "i9_a_sweeper_never_touches_a_unit_whose_supervisor_lives",
        &SUBJECTS,
        supervisor_lives,
    );
}

fn supervisor_lives(subject: Subject) {
    let made = made(subject, &[]);
    let dir = folder();
    let left = dir.path().join("left");
    let mut running = made.run(
        dir.path(),
        "sleep 30 & echo $! > \"$1\"; exec sleep 30",
        &[&left],
    );
    let pid = pid_in(&left);
    // The lease's supervisor is this process, or the live leader of the lease's group, which is
    // the only supervisor a group's sweep accepts.
    let supervisor = match made.lease.handle() {
        Handle::Group { leader } => leader.clone(),
        _ => Identity::this().expect("this process"),
    };
    let refused = made
        .backend
        .sweep(
            made.lease.handle(),
            &supervisor,
            Some(&dir.path().join("ledger")),
        )
        .expect_err("its supervisor lives");
    // A group named with its own leader passes every check but the death one.
    let reason = match made.lease.handle() {
        Handle::Group { .. } => "still runs",
        _ => sweep_refusal(subject).unwrap_or("still runs"),
    };
    assert!(refused.contains(reason), "{subject:?}: {refused}");
    // A supervisor named with no start time cannot be proved dead either, whatever else refuses.
    let unread = Identity {
        birth: match supervisor.birth {
            Birth::LinuxTicks { boot, .. } => Birth::LinuxTicks { ticks: 0, boot },
            other => other,
        },
        ..supervisor
    };
    assert!(
        made.backend
            .sweep(
                made.lease.handle(),
                &unread,
                Some(&dir.path().join("ledger"))
            )
            .is_err(),
        "{subject:?}: an unread start proves nothing"
    );
    std::thread::sleep(Duration::from_millis(100));
    assert!(alive(pid), "the tree was not touched");
    assert!(matches!(made.target.census(), Census::Populated { .. }));
    made.retire_target();
    let _ = running.child.wait();
}

#[test]
fn i9_two_racing_sweepers_end_the_tree_once() {
    harness::each(
        module_path!(),
        "i9_two_racing_sweepers_end_the_tree_once",
        &SUBJECTS,
        racing_sweepers,
    );
}

fn racing_sweepers(subject: Subject) {
    if std::env::var_os(ROLE_ENV).is_some() {
        return supervise(subject);
    }
    let test = harness::test_name(module_path!(), "i9_two_racing_sweepers_end_the_tree_once");
    let orphan = orphaned(subject, &test);
    let backend = subject.backend(&[]);
    let kernel_kills = backend.declared().owner_death == OwnerDeath::KernelKill;
    if kernel_kills {
        assert!(
            ends(orphan.grandchild),
            "the kernel ends a dead owner's tree"
        );
    }
    // A process outside every unit, in a group of its own.
    let mut outside = fastgate_base::reaper::spawn(
        std::process::Command::new("sleep")
            .arg("30")
            .process_group(0),
    )
    .expect("a bystander");
    let sweepers = [0, 1].map(|_| {
        let (backend, handle) = (backend.clone(), orphan.handle.clone());
        let (supervisor, ledger) = (orphan.supervisor.clone(), orphan.ledger.clone());
        std::thread::spawn(move || backend.sweep(&handle, &supervisor, Some(&ledger)))
    });
    let results = sweepers.map(|sweeper| sweeper.join().expect("a sweeper"));
    // Checked before the clean-up below, which kills every descendant of this process.
    assert_eq!(
        outside.try_wait().expect("asked"),
        None,
        "{subject:?}: no process outside the tree was reached"
    );
    let _ = outside.kill();
    let _ = outside.wait();
    sweeps_end_the_tree_once(subject, &results, &orphan, kernel_kills);
    assert!(
        crate::isolation::poll::wait(Duration::from_secs(10), || {
            backend.presence_in(
                &orphan.handle,
                Some(&orphan.supervisor),
                Some(&orphan.ledger),
            ) == Presence::Absent
        }),
        "{subject:?}: the room comes back once the tree is gone"
    );
    orphan.clear();
}

/// Checks what two racing sweepers of `orphan` said: where the subject refuses, both refuse and
/// nothing is sent, so the test ends the tree itself; elsewhere one sent the stop, the other sent
/// it too or found the tree gone, and the tree ended.
fn sweeps_end_the_tree_once(
    subject: Subject,
    results: &[Result<Swept, String>],
    orphan: &Orphaned,
    kernel_kills: bool,
) {
    let Some(reason) = sweep_refusal(subject) else {
        for result in results {
            assert!(
                matches!(result, Ok(Swept::Sent | Swept::Gone(_))),
                "{subject:?}: {result:?}"
            );
        }
        assert!(
            results.iter().any(|result| result == &Ok(Swept::Sent)),
            "{subject:?}: one sweeper sent the stop: {results:?}"
        );
        assert!(ends(orphan.grandchild), "the tree ended");
        return;
    };
    for result in results {
        assert!(
            result.as_ref().is_err_and(|why| why.contains(reason)),
            "{subject:?}: {result:?}"
        );
    }
    if !kernel_kills {
        assert!(alive(orphan.grandchild), "a refused sweep sends nothing");
        // The test's own kill is repeated while the tree lives, because a kill whose read timed
        // out sends nothing; the tree must still end.
        let mut sent = Err(String::from("never tried"));
        let ended = crate::isolation::poll::wait(Duration::from_secs(10), || {
            if !alive(orphan.grandchild) {
                return true;
            }
            sent = try_end_tree(&orphan.handle);
            false
        });
        assert!(
            ended,
            "{subject:?}: the test's own kill ends the tree: {sent:?}"
        );
    }
}
