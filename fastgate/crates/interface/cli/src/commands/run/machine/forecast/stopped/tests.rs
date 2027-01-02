//! What a run hears after a stop at its own limit, what the next one then really gets, and what a
//! gate gets that runs in the place of the stopped one.

use super::super::tests::queue;
use super::{Extras, Raise, Stopped, narrower, width};
use fastgate_queue::history::WorkloadHistory;
use fastgate_queue::{Ended, Finished, Probe, Queue};
use fastgate_schedule::{Ask, Machine, Request, Wait};
use std::time::Duration;

const GIB: u64 = 1 << 30;

fn at_its_limit() -> Finished {
    Finished {
        ended: Ended::Retired("its limit".into()),
        wall_ms: 1,
        left: 0,
        measured: None,
        cap_at_peak: None,
        hard_memory_limit: true,
        memory_max_events: 1,
        kernel_memory_peak: None,
        write_cap: None,
        handoff_wait: None,
        temp: None,
        unmeasured: None,
        disk_low: None,
        ledger_warning: None,
    }
}

/// Runs that start on 9.5 GiB of a machine with 16, and may get 12.8.
struct Runs {
    queue: Queue,
    _dir: tempfile::TempDir,
}

impl Runs {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut queue = queue(dir.path());
        let floor = 3 * GIB / 2;
        queue.limits.memory_floor = fastgate_base::amount::Amount::Count(floor);
        queue.probe = Probe::Fixed(Machine::fixed(16, 16 * GIB, 19 * GIB / 2 + floor));
        Self { queue, _dir: dir }
    }

    fn sized(&self, threads: u32) -> (Request, WorkloadHistory) {
        let mut request = Request::fixture("next", 1, GIB);
        request.ask = Ask::resources(threads, 1);
        self.queue.size_first(&mut request).unwrap();
        let history = self.queue.size_from_history(&mut request, "work").unwrap();
        (request, history)
    }

    /// Stops the next run of work that can use `threads`, and gives what it is told and what a gate
    /// would do in its place.
    fn stop(&self, threads: u32) -> (String, Option<Raise>) {
        let (mut asked, history) = self.sized(threads);
        // Without a stop the run asks for what it is to start on.
        asked.ask.memory = asked.ask.memory.max(19 * GIB / 2);
        let lease = self
            .queue
            .admit(asked.clone(), Wait::No, &mut |_| {})
            .unwrap();
        assert_eq!(lease.runner_memory(), 19 * GIB / 2);
        let stopped = Stopped {
            queue: &self.queue,
            asked: &asked,
            lease: &lease,
            history: Some(&history),
            width: asked.ask.threads_max,
        };
        let raise = stopped.again();
        let told = stopped.teach(&at_its_limit(), Duration::from_secs(3600), || Extras::None);
        lease.release().unwrap();
        (told.unwrap(), raise)
    }
}

fn four_threads() -> Runs {
    use fastgate_base::amount::Amount;

    let mut runs = Runs::new();
    runs.queue.limits.reserve_memory = Some(Amount::Count(2 * GIB));
    runs.queue.limits.reserve_cpu = Amount::Count(0);
    runs.queue.probe = Probe::Fixed(Machine::fixed(4, 10 * GIB, 10 * GIB));
    runs
}

/// Four 1.9 GiB cases fit an 8 GiB grant. Five do not. Only a second stop without
/// extra tests says that four threads are too many.
#[test]
fn a_memory_stop_removes_extra_cases_before_halving_the_threads() {
    let runs = four_threads();
    for (extras, next) in [(Extras::Saved, 4), (Extras::None, 2)] {
        let (mut asked, history) = runs.sized(4);
        asked.ask.memory = 8 * GIB;
        let lease = runs
            .queue
            .admit(asked.clone(), Wait::No, &mut |_| {})
            .unwrap();
        assert_eq!((lease.threads(), lease.runner_memory()), (4, 8 * GIB));
        let stopped = Stopped {
            queue: &runs.queue,
            asked: &asked,
            lease: &lease,
            history: Some(&history),
            width: 4,
        };
        let mut retry = asked.clone();
        let raise = stopped.again().expect("the gate retries");
        raise.apply(&runs.queue, &mut retry).unwrap();
        let told = stopped
            .teach(&at_its_limit(), Duration::from_secs(60), || extras)
            .unwrap();
        lease.release().unwrap();
        assert_eq!(
            retry.ask.threads_max, 2,
            "the gate halves on its only retry"
        );
        assert_eq!(
            runs.sized(4).0.ask.threads_max,
            next,
            "run after {extras:?}"
        );
        assert_eq!(told.contains("without extra tests"), next == 4, "{told}");
    }
}

#[test]
fn a_stop_with_room_for_more_memory_never_restricts_an_extra_group() {
    let runs = Runs::new();
    let (mut asked, history) = runs.sized(4);
    asked.ask.memory = 8 * GIB;
    let lease = runs
        .queue
        .admit(asked.clone(), Wait::No, &mut |_| {})
        .unwrap();
    let stopped = Stopped {
        queue: &runs.queue,
        asked: &asked,
        lease: &lease,
        history: Some(&history),
        width: 4,
    };
    let retry = stopped.again().expect("the gate retries with more");
    assert!(retry.least > retry.had);
    assert_eq!(retry.fewer, None);
    let said = stopped.teach(&at_its_limit(), Duration::ZERO, || {
        panic!("must not save a group note when more memory is available")
    });
    assert!(said.unwrap().contains("when that much is free"));
    lease.release().unwrap();
    let (next, _) = runs.sized(4);
    assert!(next.ask.grow.unwrap().wanted > 8 * GIB);
    assert_eq!(next.ask.threads_max, 4);
}

#[test]
fn an_unsaved_limit_still_narrows_the_next_run() {
    let runs = four_threads();
    let (mut asked, history) = runs.sized(4);
    asked.ask.memory = 8 * GIB;
    let lease = runs
        .queue
        .admit(asked.clone(), Wait::No, &mut |_| {})
        .unwrap();
    let stopped = Stopped {
        queue: &runs.queue,
        asked: &asked,
        lease: &lease,
        history: Some(&history),
        width: 4,
    };
    let retry = stopped.again().expect("the gate can retry");
    assert_eq!(retry.fewer, Some((4, 2)));
    let said = stopped
        .teach(&at_its_limit(), Duration::ZERO, || Extras::Unsaved)
        .unwrap();
    assert!(said.contains("could not be saved"), "{said}");
    lease.release().unwrap();
    assert_eq!(runs.sized(4).0.ask.threads_max, 2);
}

/// The next run goes by the largest stop, not by the last one.
#[test]
fn a_run_stopped_again_hears_what_the_next_one_really_does() {
    let quarters = |n: u64| n * GIB / 4;
    for (kept, waits) in [(None, 38), (Some(20), 38), (Some(41), 41)] {
        let runs = Runs::new();
        if let Some(kept) = kept {
            let history = runs.sized(8).1;
            history.stopped(quarters(kept), false, None).unwrap();
        }
        let (told, raise) = runs.stop(8);
        assert_eq!(raise.unwrap().fewer, None, "more memory comes first");
        let next = runs.sized(8).0;
        assert_eq!(next.ask.grow.unwrap().known, quarters(waits), "{kept:?}");
        assert_eq!(next.ask.threads_max, 8, "{kept:?}");
        let says = format!(
            "waits up to 10m00s for {},",
            fastgate_base::format::bytes(quarters(waits))
        );
        assert!(told.contains(&says), "{kept:?}: {told}");
    }
}

/// An earlier run had nearly all of the 12.8 GiB that a run may get here, so the next one does not
/// wait for that, and does less at once instead. The gate in the place of this one does the same.
#[test]
fn a_run_that_had_all_it_may_have_gets_fewer_threads_next() {
    let runs = Runs::new();
    runs.sized(8).1.stopped(12 * GIB, false, None).unwrap();
    assert_eq!(runs.sized(8).0.ask.threads_max, 8, "nothing narrows it yet");
    let (told, raise) = runs.stop(8);
    assert_eq!(raise.unwrap().fewer, Some((8, 4)));
    let says = "an earlier run already had 12.0 GiB, about the most its limits allow, so the next \
                run gets at most 4 of its 8 threads.";
    assert!(told.starts_with(says), "{told}");
    assert!(told.contains("`reserve.memory`"), "{told}");

    let (next, history) = runs.sized(8);
    assert_eq!(next.ask.threads_max, 4);
    assert_eq!(next.ask.grow.as_ref().unwrap().known, 0, "it does not wait");
    let said = narrower(&history, 8, &next).unwrap();
    assert_eq!(said.code.id, "FG8039");
    let why = "this run gets at most 4 of 8 threads, because an earlier one on 8 was stopped at its \
               memory limit of 9.5 GiB, about the most its limits allow";
    assert_eq!(said.cause, why);
    // Work that can use no more than that loses nothing.
    let (small, history) = runs.sized(3);
    assert_eq!(small.ask.threads_max, 3);
    assert_eq!(width(&runs.queue, &small).unwrap(), 3);
    assert!(narrower(&history, 3, &small).is_none());
}

/// Work on one thread cannot do less at once, so only more memory helps.
#[test]
fn a_run_on_one_thread_hears_what_allows_it_more_memory() {
    let runs = Runs::new();
    runs.sized(1).1.stopped(12 * GIB, false, None).unwrap();
    let (told, raise) = runs.stop(1);
    assert_eq!(raise, None);
    let says = "an earlier run already had 12.0 GiB, about the most its limits allow. A smaller \
                `reserve.memory` in `~/.fastgate/fastgate.yaml` allows it more";
    assert_eq!(told, says);
    assert_eq!(runs.sized(1).0.ask.threads_max, 1);
}

/// A gate asks for more memory while there is more to have, and for half the threads after that.
#[test]
fn a_stopped_gate_asks_for_twice_what_it_had_or_for_half_the_threads() {
    for (had, threads, least, fewer) in [
        (2, 4, Some(4), None),
        (4, 4, Some(8), None),
        (9, 4, Some(9), Some((4, 2))),
        (9, 1, None, None),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut queue = queue(dir.path());
        queue.probe = Probe::Fixed(Machine::fixed(16, 12 * GIB, 12 * GIB));
        let mut asked = Request::fixture("gate", 1, had * GIB);
        asked.ask = Ask::resources(threads, had * GIB);
        let most = queue.most_memory(&asked).unwrap();
        assert!((9 * GIB..12 * GIB).contains(&most), "{most}");
        let lease = queue.admit(asked.clone(), Wait::No, &mut |_| {}).unwrap();
        let stopped = Stopped {
            queue: &queue,
            asked: &asked,
            lease: &lease,
            history: None,
            width: threads,
        };
        let raise = stopped.again();
        lease.release().unwrap();
        assert_eq!(raise.map(|raise| raise.least), least.map(|gib| gib * GIB));
        let Some(raise) = raise else { continue };
        assert_eq!((raise.had, raise.fewer), (had * GIB, fewer));
        // It never starts on less, also where the queue may give an ask it sized itself less.
        asked.ask.grow = Some(fastgate_schedule::model::Growth {
            most,
            ..Default::default()
        });
        raise.apply(&queue, &mut asked).unwrap();
        let known = asked.ask.grow.as_ref().unwrap().known;
        assert_eq!((asked.ask.memory, known), (raise.least, raise.least));
        let width = fewer.map_or(threads, |(_, next)| next);
        assert_eq!(asked.ask.threads_max, width);
        // An ask that is higher already stays.
        asked.ask.memory = most;
        raise.apply(&queue, &mut asked).unwrap();
        assert_eq!(asked.ask.memory, most);
    }
}

/// The limits allow 12.8 GiB, and what comes within a tenth of that counts as all of it.
#[test]
fn extra_tests_fit_while_twice_what_the_run_used_does() {
    let runs = Runs::new();
    let (asked, history) = runs.sized(4);
    let lease = runs
        .queue
        .admit(asked.clone(), Wait::No, &mut |_| {})
        .unwrap();
    let ran = Stopped {
        queue: &runs.queue,
        asked: &asked,
        lease: &lease,
        history: Some(&history),
        width: 4,
    };
    let fits = [Some(5 * GIB), Some(6 * GIB), None].map(|peak| ran.extras_fit(peak));
    lease.release().unwrap();
    assert_eq!(fits, [true, false, true]);
}

#[test]
fn a_split_stop_restores_its_offer_instead_of_doubling_the_part() {
    let runs = Runs::new();
    let (mut asked, history) = runs.sized(16);
    asked.ask.memory = 8 * GIB;
    let mut lease = runs
        .queue
        .admit(asked.clone(), Wait::No, &mut |_| {})
        .unwrap();
    lease.unsplit = Some(11 * GIB);
    let stopped = Stopped {
        queue: &runs.queue,
        asked: &asked,
        lease: &lease,
        history: Some(&history),
        width: 16,
    };
    let again = stopped.again().expect("the original grant");
    assert_eq!(again.least, 11 * GIB);
    assert_eq!(again.fewer, None);
    stopped
        .teach(&at_its_limit(), Duration::from_secs(3600), || Extras::None)
        .unwrap();
    let had = lease.most_memory();
    lease.release().unwrap();
    let (mut next, recorded) = runs.sized(16);
    assert!(recorded.was_stopped());
    assert!(recorded.least(u64::MAX) >= had);
    again.apply(&runs.queue, &mut next).unwrap();
    assert!(next.ask.memory >= 11 * GIB);
    assert!(next.ask.grow.unwrap().min_memory >= 11 * GIB);
}

#[test]
fn a_split_retry_waits_for_a_higher_current_request_and_never_splits_again() {
    let runs = Runs::new();
    let mut next = runs.sized(16).0;
    next.pace = fastgate_schedule::model::Pace::new(12_000, 72_000_000);
    next.ask.memory = 12 * GIB;
    let retry = Raise {
        had: 5 * GIB,
        least: 11 * GIB,
        split: true,
        recipe_on_disk: false,
        fewer: None,
    };
    retry.apply(&runs.queue, &mut next).unwrap();
    assert_eq!(next.ask.memory, 12 * GIB);
    assert!(next.pace.is_none());
}

#[test]
fn a_red_case_or_failed_cleanup_or_interrupt_vetoes_another_start() {
    assert!(Raise::allowed(true, false, false));
    assert!(!Raise::allowed(false, false, false));
    assert!(!Raise::allowed(true, true, false));
    assert!(!Raise::allowed(true, false, true));
}
