//! A grant reads the machine once under the lock: the reading it planned on also gives the reserve
//! its lease records.

use crate::probe::READS;
use crate::{Probe, Queue, Store};
use fastgate_base::RunId;
use fastgate_base::amount::Amount;
use fastgate_diag::codes::queue as code;
use fastgate_schedule::Wait;
use fastgate_schedule::model::{Kept, Limits, Machine};
use std::cell::Cell;
use std::time::{Duration, Instant};

const GIB: u64 = 1 << 30;

fn reads() -> usize {
    READS.with(Cell::get)
}

#[test]
fn a_grant_records_the_reserve_of_the_machine_reading_it_planned_on() {
    let dir = tempfile::tempdir().expect("temp");
    let limits = Limits {
        reserve_cpu: Amount::Count(1),
        reserve_memory: Some(Amount::Count(2 * GIB)),
        ..Limits::fixture(GIB)
    };
    let mut queue = Queue::new(Store::at(&dir.path().join("queue")).expect("store"), limits);
    queue.scopes = false;
    queue.cgroups.clear();
    queue.probe = Probe::Fixed(Machine::fixed(8, 64 * GIB, 64 * GIB));
    let run = RunId::new("granted").expect("id");
    let request = crate::ticket::fixture(run, dir.path(), "p", "t", 2, GIB);

    let before = reads();
    let lease = queue
        .admit(request, Wait::No, &mut |_| {})
        .expect("a lease");
    assert_eq!(reads() - before, 2, "machine reads for one grant");
    assert_eq!(
        lease.record().kept,
        Some(Kept {
            threads: 1,
            memory: 2 * GIB,
            floor: GIB,
        })
    );
}

/// A waiter sweeps the trees earlier scans claimed before it reads the machine, so a waiter that
/// then finds its own disk below its floor has still ended them.
#[test]
fn a_waiter_whose_disk_check_fails_still_sweeps_the_claimed_orphans() {
    let dir = tempfile::tempdir().expect("temp");
    let limits = Limits {
        reserve_memory: None,
        disk_floor: Amount::Count(u64::MAX >> 1).into(),
        ..Limits::fixture(0)
    };
    let mut queue = Queue::new(Store::at(&dir.path().join("queue")).expect("store"), limits);
    queue.scopes = false;
    queue.cgroups.clear();
    queue.probe = Probe::Fixed(Machine::fixed(8, 64 * GIB, 64 * GIB));
    // The root filesystem is measured, where a temporary folder may be in memory and is not.
    queue.disk_paths = vec![std::path::PathBuf::from("/")];
    let run = RunId::new("short-of-disk").expect("id");
    let request = crate::ticket::fixture(run, dir.path(), "p", "t", 1, GIB);
    let sweeps = || crate::store::SWEEPS.with(Cell::get);
    let before = sweeps();
    let refused = queue
        .admit(request, Wait::No, &mut |_| {})
        .expect_err("its disk is below the floor");
    assert_eq!(
        refused.code.id,
        fastgate_diag::codes::queue::NEVER_FITS.id,
        "{}",
        refused.cause
    );
    assert_eq!(sweeps() - before, 1, "the claimed trees were swept first");
}

thread_local! {
    /// How many times this thread gave other runs a moment to register.
    pub(super) static HELD: Cell<usize> = const { Cell::new(0) };
}

/// A suite that keeps two of the eight threads busy for `wall_ms`.
fn paced(dir: &std::path::Path, run: &str, wall_ms: u64) -> fastgate_schedule::Request {
    let run = RunId::new(run).expect("id");
    let mut request = crate::ticket::fixture(run, dir, "p", "t", 8, GIB);
    request.ask.threads_min = 1;
    request.pace = fastgate_schedule::model::Pace::new(wall_ms, wall_ms * 2_000);
    request
}

fn eight_threads(dir: &std::path::Path) -> Queue {
    let mut queue = Queue::new(
        Store::at(&dir.join("queue")).expect("store"),
        Limits::fixture(GIB),
    );
    queue.scopes = false;
    queue.cgroups.clear();
    queue.probe = Probe::Fixed(Machine::fixed(8, 64 * GIB, 64 * GIB));
    queue
}

/// The same three threads can have three different causes. Read the grant back after
/// any rival has left, so a guess from current availability cannot pass.
#[test]
fn start_reason_survives_a_change_in_the_queue() {
    for (tools, busy, expected) in [
        (8, 0, "6.0 GiB for its tests, 2.0 GiB per thread"),
        (8, 5, "Started on 3 of the 8 requested"),
        (3, 0, "its tools asked for 3 threads"),
    ] {
        let dir = tempfile::tempdir().expect("temp");
        let queue = eight_threads(dir.path());
        let request = |name, width| {
            let id = RunId::new(name).unwrap();
            crate::ticket::fixture(id, dir.path(), "p", "t", width, 4 * GIB)
        };
        let admit = |req| queue.admit(req, Wait::No, &mut |_| {}).expect("a lease");
        let other = (busy > 0).then(|| admit(request("other", busy)));
        let mut run = request("run", tools);
        run.ask.threads_min = 1;
        run.ask.service_bytes = 3 * GIB;
        run.ask.grow = Some(fastgate_schedule::model::Growth {
            base: 3 * GIB,
            per_thread: 2 * GIB,
            most: 9 * GIB,
            ..Default::default()
        });
        let lease = admit(run);
        assert_eq!(lease.threads(), 3);
        drop(other);
        let view = serde_json::to_value(queue.snapshot().unwrap()).unwrap();
        let row = view["running"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["run"] == "run")
            .unwrap();
        assert_eq!(row["threads_max"], tools);
        assert_eq!(row["start"]["threads"], 3);
        let kind = match (tools, busy) {
            (3, _) => "tools",
            (_, 5) => "threads",
            _ => {
                assert_eq!(row["start"]["runner_memory_bytes"], 6 * GIB);
                assert_eq!(row["start"]["bytes_per_thread"], 2 * GIB);
                "memory"
            }
        };
        assert_eq!(row["start"]["kind"], kind);
        let reason = row["start_reason"].as_str().unwrap_or_default();
        assert!(reason.contains(expected), "{expected} in {row}");
        let mut threads = serde_json::json!({
            "maximum": tools, "allowed_now": 3, "busy": null, "used": null,
        });
        // It keeps the width of its start, and the run that it shared the threads with is gone, so
        // nothing that holds now holds it back.
        if kind != "threads" {
            let held_back = if kind == "tools" { "own-tests" } else { kind };
            threads["held_back_by"] = held_back.into();
        }
        assert_eq!(row["thread_use"], threads, "{row}");
        let all = &view["thread_use"];
        assert_eq!(
            (&all["maximum"], &all["allowed_now"]),
            (&8.into(), &3.into())
        );
    }
}

#[test]
fn only_the_first_of_the_long_suites_waits_for_others_to_register() {
    let dir = tempfile::tempdir().expect("temp");
    let queue = eight_threads(dir.path());
    let wait = || Wait::Until(Instant::now() + Duration::from_secs(3_600));
    let held = |request, wait| {
        let before = HELD.with(Cell::get);
        let lease = queue.admit(request, wait, &mut |_| {}).expect("a lease");
        (HELD.with(Cell::get) - before, lease)
    };
    let (moments, first) = held(paced(dir.path(), "first", 60_000), wait());
    assert_eq!((moments, first.threads()), (1, 8), "alone, it gets it all");
    drop(first);
    assert_eq!(held(paced(dir.path(), "short", 2_000), wait()).0, 0);
    assert_eq!(held(paced(dir.path(), "refused", 60_000), Wait::No).0, 0);
    let mut narrow = paced(dir.path(), "narrow", 60_000);
    narrow.ask.threads_max = 4;
    let (moments, _running) = held(narrow, wait());
    assert_eq!(moments, 1);
    assert_eq!(held(paced(dir.path(), "second", 60_000), wait()).0, 0);
}

/// Another run holds seven of the eight threads and ends within eight seconds. On the one that is
/// free, the suite takes 80 s instead of 10.
#[test]
fn a_run_with_a_limit_of_minutes_waits_for_threads_and_one_of_seconds_starts_at_once() {
    let dir = tempfile::tempdir().expect("temp");
    let queue = eight_threads(dir.path());
    let id = RunId::new("holder").expect("id");
    let mut holder = crate::ticket::fixture(id, dir.path(), "p", "t", 7, GIB);
    holder.expected_ms = Some(8_000);
    let _holder = queue.admit(holder, Wait::No, &mut |_| {}).expect("a lease");
    // The threads it starts on now, or none when it waits for more.
    let starts_on = |wait| {
        let mut request = paced(dir.path(), "suite", 10_000);
        request.pace = fastgate_schedule::model::Pace::new(10_000, 80_000_000);
        request.expected_ms = Some(10_000);
        let waiting_for = super::WaitFor(wait, None);
        let mut pending = queue
            .publish(request, None, waiting_for)
            .expect("registers");
        match queue.attempt(&mut pending, waiting_for).expect("a plan") {
            super::Step::Granted(lease) => Some(lease.threads()),
            _ => None,
        }
    };
    let within = |secs| Wait::Until(Instant::now() + Duration::from_secs(secs));
    for minutes in [60, 10, 5, 1] {
        assert_eq!(starts_on(within(minutes * 60)), None, "{minutes} minutes");
    }
    assert_eq!(starts_on(within(5)), Some(1));
    assert_eq!(starts_on(Wait::No), Some(1));
}

/// The waiter's deadline also cuts a read of the queue's files short. The answer names the
/// deadline then, while a real fault of the files keeps its own code.
#[test]
fn a_deadline_that_cuts_a_read_short_is_no_fault_of_the_files() {
    let dir = tempfile::tempdir().expect("temp");
    let store = Store::at(&dir.path().join("queue")).expect("store");
    let run = RunId::new("late").expect("id");
    let now = Instant::now();
    let read = || {
        fastgate_base::bounded_io::within(Some(now), || store.scan())
            .map(|_| ())
            .expect_err("no time to read")
    };
    let answer = |fault, end: Instant, why| {
        super::late(fault, super::WaitFor(Wait::Until(end), None), &run, why)
    };
    assert_eq!(read().code.id, code::QUEUE_IO.id, "what the store says");
    let fault = answer(read(), now, None);
    assert_eq!(fault.code.id, code::COMMAND_NOT_RUN.id);
    assert!(
        fault.cause.contains("the admission deadline expired"),
        "{fault:?}"
    );
    let fault = answer(read(), now, Some("it needs 2 threads"));
    assert!(fault.cause.contains("it needs 2 threads"), "{fault:?}");

    let early = answer(read(), now + Duration::from_secs(60), None);
    assert_eq!(
        early.code.id,
        code::QUEUE_IO.id,
        "the waiter still had time"
    );
    let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
    let real = answer(crate::store::io(dir.path(), "read", &denied), now, None);
    assert_eq!(real.code.id, code::QUEUE_IO.id, "a real fault");
}

/// A machine sample can run out of the very same time as a queue file.
#[test]
fn an_expired_wait_interrupting_a_machine_read_reports_the_admission_deadline() {
    let now = Instant::now();
    let run = RunId::new("late").expect("id");
    let answer = |end, error: std::io::Error| {
        let cause = format!("memory.max could not be read: {error}");
        let fault = fastgate_diag::Diagnostic::error(&code::MACHINE_UNREADABLE, cause);
        super::late(
            fault.boxed(),
            super::WaitFor(Wait::Until(end), None),
            &run,
            None,
        )
    };
    let timeout = fastgate_base::bounded_io::read_timeout;
    assert_eq!(answer(now, timeout()).code.id, code::COMMAND_NOT_RUN.id);
    let early = answer(now + Duration::from_secs(60), timeout());
    assert_eq!(early.code.id, code::MACHINE_UNREADABLE.id);
    let denied = answer(now, std::io::ErrorKind::PermissionDenied.into());
    assert_eq!(denied.code.id, code::MACHINE_UNREADABLE.id);
}
