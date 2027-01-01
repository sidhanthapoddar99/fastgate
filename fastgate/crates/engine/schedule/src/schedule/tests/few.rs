//! When a run has few threads for no reason but fastgate's own count, and what only looks like it.

use super::*;
use crate::model::{Growth, Start};

const MIB: u64 = 1 << 20;

/// 32 threads of which the run keeps 4 busy and nobody else any, as measured over three seconds. Other
/// programs hold most of the memory.
fn quiet() -> Machine {
    Machine {
        memory_available: 10 * GIB,
        busy_threads: 4.0,
        cpu_window_ms: Some(3_000),
        ..machine()
    }
}

/// A run on 4 of 24 threads, as one that began beside another run and is alone now. Each thread has
/// 2 GiB by fastgate's count, and its four tests use 512 MiB each. Its memory may grow by half of what
/// is free, which pays for no fifth thread.
fn kept_on_few() -> Live {
    let mut run = live(ticket("a", "p", Class::Suite, (1, u32::MAX), 4, 0), 4);
    run.lease.grant.memory = 8 * GIB;
    run.lease.ticket.ask.grow = Some(Growth {
        per_thread: 2 * GIB,
        most: 32 * GIB,
        ..Default::default()
    });
    run.lease.ticket.ask = run.lease.ticket.ask.clone().granted(8 * GIB);
    run.slice = Some(PathBuf::from("/slice"));
    (run.held, run.cpu_threads) = (2 * GIB, Some(4.0));
    run
}

fn of(machine: &Machine, leases: &[Live]) -> Option<Spare> {
    spare(machine, leases, &leases[0], &[], 4)
}

#[test]
fn a_run_alone_on_few_threads_with_room_for_more_of_its_tests_is_kept_back_by_the_count() {
    let expected = Spare {
        most: 24,
        idle_cores: 28.0,
        free_memory: 10 * GIB,
        each: 512 * MIB,
    };
    assert_eq!(of(&quiet(), &[kept_on_few()]), Some(expected));
    // Earlier runs showed that one of its tests can use more.
    let mut run = kept_on_few();
    run.lease.ticket.ask.grow.as_mut().expect("grows").measured = GIB;
    let each = of(&quiet(), &[run]).map(|spare| spare.each);
    assert_eq!(each, Some(GIB));
}

#[test]
fn a_run_with_another_reason_for_its_threads_is_not_kept_back_by_the_count() {
    let changed = |change: fn(&mut Live)| {
        let mut run = kept_on_few();
        change(&mut run);
        of(&quiet(), &[run])
    };
    assert!(changed(|_| ()).is_some());
    for (why, found) in [
        (
            "it has more than a quarter",
            changed(|run| run.lease.grant.threads = 7),
        ),
        (
            "the user gave it no more",
            changed(|run| run.lease.ticket.ask.threads_max = 8),
        ),
        (
            "a cap of the user on memory",
            changed(|run| run.lease.ticket.cap.memory = Some(2 * GIB)),
        ),
        (
            "a limit of the user on its memory",
            changed(|run| {
                let grow = run.lease.ticket.ask.grow.as_mut().expect("grows");
                grow.live = Some(2 * GIB);
            }),
        ),
        (
            "its width is fixed",
            changed(|run| {
                run.lease.ticket.ask.alone = true;
                run.lease.grant.start = Some(Start::Memory {
                    threads: 4,
                    runner: 8 * GIB,
                    each: 2 * GIB,
                });
            }),
        ),
        (
            "it gave threads back",
            changed(|run| run.remaining_threads = Some(2)),
        ),
        ("nobody measured it", changed(|run| run.held = 0)),
        (
            "there is memory for it by the count too",
            changed(|run| run.lease.ticket.ask.grow = None),
        ),
    ] {
        assert_eq!(found, None, "{why}");
    }
}

#[test]
fn a_computer_without_the_room_keeps_a_run_back_by_itself() {
    let changed = |change: fn(&mut Machine)| {
        let mut machine = quiet();
        change(&mut machine);
        of(&machine, &[kept_on_few()])
    };
    assert!(changed(|_| ()).is_some());
    for (why, found) in [
        (
            "nobody measured the cores",
            changed(|machine| machine.cpu_window_ms = None),
        ),
        (
            "programs wait for memory",
            changed(|machine| {
                machine.memory_full10 = Some(100.0);
                machine.memory_available = 8 * GIB;
            }),
        ),
        (
            "few cores are idle",
            changed(|machine| machine.busy_threads = 17.0),
        ),
        (
            "other programs use them",
            changed(|machine| machine.busy_threads = 10.0),
        ),
        (
            "the memory is used",
            changed(|machine| machine.memory_available = 512 * MIB),
        ),
        (
            "there is memory for the count, so the run grows",
            changed(|machine| machine.memory_available = 20 * GIB),
        ),
    ] {
        assert_eq!(found, None, "{why}");
    }
    let run = kept_on_few();
    let beside = [run.clone(), live(suite("b", "q", 1), 1)];
    assert_eq!(of(&quiet(), &beside), None, "another run");
    let bound = |read| Bound {
        dir: PathBuf::from("/limits"),
        read,
    };
    let within = |read| {
        spare(
            &quiet(),
            std::slice::from_ref(&run),
            &run,
            &[bound(read)],
            4,
        )
    };
    let limit = |max| Ok(CgroupMemory { max, used: 3 * GIB });
    assert!(within(limit(8 * GIB)).is_some());
    assert_eq!(within(limit(3 * GIB + 512 * MIB)), None, "a limit above it");
    assert_eq!(within(Err("gone".into())), None, "a limit nobody can read");
}
