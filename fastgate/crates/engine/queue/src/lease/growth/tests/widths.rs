//! Each place that changes the threads of a run notes it in the run's record, with what the queue saw
//! where it looked at the queue for it.

use super::*;
use crate::store::fake_cpu::Counters;
use fastgate_base::widths::Cores;

/// The changes of the run so far: the threads, the memory in GiB, and the threads that the queue saw
/// with other runs, if it looked.
pub(super) fn changes(lease: &Lease) -> Vec<(u32, u64, Option<f64>)> {
    let entries = lease
        .widths()
        .map_or_else(Vec::new, |widths| widths.entries);
    let told = |width: Width| {
        assert_eq!(width.kind, Kind::Changed);
        let granted = width.queue_saw.map(|saw| saw.granted.number());
        (width.threads, width.memory_bytes / GIB, granted)
    };
    entries.into_iter().map(told).collect()
}

pub(super) fn store() -> (tempfile::TempDir, Store) {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    (temp, store)
}

fn peer(store: &Store, threads: u32) -> crate::store::LeaseFile {
    let peer = model::Lease::fixture(Ticket::fixture("peer", threads, GIB), threads);
    let admission = store.admission().unwrap();
    store.write_lease(&admission, &peer).unwrap()
}

#[test]
fn a_run_notes_the_threads_that_it_takes_and_those_that_it_gives_back() {
    let (_temp, store) = store();
    let (lease, q) = running(&store);
    let _peer = peer(&store, 5);
    let events = lease.subscribe(q, 8, || {}).unwrap();
    assert_eq!(lease.widths(), None, "nothing to say yet");
    assert_eq!(grow(&events, &lease, 1, 6), 6);
    assert_eq!(grow(&events, &lease, 6, 6), 6);
    assert_eq!(changes(&lease), [(6, 1, Some(5.0))], "no change, no entry");
    lease.narrow(3).unwrap();
    assert_eq!(changes(&lease), [(6, 1, Some(5.0)), (3, 1, None)]);
    let saw = lease.widths().unwrap().entries[0].queue_saw.unwrap();
    assert_eq!((saw.busy, saw.others), (None, None), "no time was measured");
}

/// The queue tells the threads that a run gave back from those it has, for as long as the run did
/// not take more again. The record of an older version says nothing of it.
#[test]
fn the_queue_knows_when_a_run_gave_threads_back_last() {
    let (_temp, store) = store();
    let (lease, q) = running(&store);
    let gave_back = || {
        let scan = store.scan().unwrap();
        let live = scan.registered(&lease.registration()).unwrap();
        (live.charged_threads(), live.narrowed_at_ms)
    };
    let last = || lease.widths().unwrap().entries.last().unwrap().at_ms;
    assert_eq!(gave_back(), (1, None), "it has its grant");
    let events = lease.subscribe(q, 8, || {}).unwrap();
    assert_eq!(grow(&events, &lease, 1, 6), 6);
    assert_eq!(gave_back(), (6, None), "it took more");
    lease.narrow(3).unwrap();
    assert_eq!(gave_back(), (3, Some(last())));
    let rewrite = |change: &dyn Fn(&mut LaunchRecord)| {
        let mut record = store.registered_launch(&lease.registration()).unwrap();
        change(&mut record);
        let admission = store.admission().unwrap();
        store
            .write_launch(&admission, lease.run(), &record)
            .unwrap();
    };
    rewrite(&|record| record.set_width((Some(6), Some(5)), (1, GIB), None));
    assert_eq!(gave_back(), (5, None), "it took some of them again");
    lease.narrow(2).unwrap();
    assert_eq!(gave_back(), (2, Some(last())));
    rewrite(&|record| record.widths.left_out = 1);
    assert_eq!(gave_back(), (2, None), "the last change had no room");
    rewrite(&|record| record.widths = Widths::default());
    assert_eq!(gave_back(), (2, None), "an older version wrote it");
}

/// It gave threads back twice since the reading that the look is measured from. It counts for the
/// 3 that it has now, and what it used on the other 3 comes off the machine's busy cores once.
#[test]
fn a_run_that_gave_threads_back_twice_in_one_window_counts_for_what_it_has_now() {
    let (_temp, store) = store();
    let (lease, q) = running(&store);
    let events = lease.subscribe(q, 8, || {}).unwrap();
    assert_eq!(grow(&events, &lease, 1, 6), 6);
    let counters = Counters {
        cpus: 16,
        // Another program keeps 2 cores busy.
        busy: 8,
        runs: [("run", 6)].into(),
    };
    counters.clone().set();
    store.seed_cpu(&counters, 500, &store.scan().unwrap().leases);
    lease.narrow(4).unwrap();
    lease.narrow(3).unwrap();
    let mut leases = store.scan().unwrap().leases;
    let admission = store.admission().unwrap();
    let (busy, window) = store
        .sample_cpu(&[], &admission, &mut leases, 0.0, None)
        .unwrap();
    assert!(window.is_some_and(|ms| ms >= 500), "{window:?}");
    let used = leases[0].cpu_threads.unwrap();
    assert!((used - 3.0).abs() < 0.1, "{used} by the run");
    assert!((busy - 5.0).abs() < 0.1, "{busy} by all");
}

/// A gate keeps usual-budget growth across steps and takes back only threads borrowed from the
/// reserve.
#[test]
fn a_gate_keeps_usual_growth_and_takes_back_only_borrowed_reserve_threads() {
    let (_temp, store) = store();
    let (lease, q) = running(&store);
    let events = lease.subscribe(q.clone(), 8, || {}).unwrap();
    assert_eq!(grow(&events, &lease, 1, 6), 6);
    lease.end_loans(&q).unwrap();
    assert_eq!(changes(&lease), [(6, 1, Some(0.0))]);

    // With 2 kept reserve threads on 8 cores, usual budget is 6 threads; borrowing to 8 trims back to 6.
    let (_temp2, store2) = self::store();
    let limits = model::Limits::new(
        fastgate_base::amount::Amount::Count(2),
        None,
        fastgate_base::amount::Amount::Count(GIB / 4),
        fastgate_base::amount::Amount::Count(0).into(),
        Duration::from_secs(30),
    )
    .lending(true);
    let mut q = Queue::new(store2.clone(), limits);
    q.probe = Probe::Fixed(Machine::fixed(8, 64 * GIB, 64 * GIB));
    let mut ticket = Ticket::fixture("run", 8, GIB);
    ticket.ask.threads_min = 1;
    ticket.policy.kept.threads = 2;
    let record = model::Lease::fixture(ticket, 1);
    let admission = store2.admission().unwrap();
    let mut launch = LaunchRecord::for_ticket(&record.ticket);
    launch.stage = Stage::Running;
    let file = store2
        .write_lease_with_launch(&admission, &record, &launch)
        .unwrap();
    admission.release().unwrap();
    let lease = Lease::held(&q, record, file, Duration::ZERO, GIB);
    let events = lease.subscribe(q.clone(), 8, || {}).unwrap();
    assert_eq!(grow(&events, &lease, 1, 8), 8);
    lease.end_loans(&q).unwrap();
    assert_eq!(
        changes(&lease),
        [(6, 1, Some(0.0)), (8, 1, Some(0.0)), (6, 1, None)]
    );

    // When a waiter can start with what the gate grew by, end_loans returns back to the grant.
    let waiter = Ticket::fixture("waiter", 5, GIB);
    let _held = store2
        .write_ticket(&store2.admission().unwrap(), &waiter)
        .unwrap();
    lease.end_loans(&q).unwrap();
    assert_eq!(
        changes(&lease),
        [
            (6, 1, Some(0.0)),
            (8, 1, Some(0.0)),
            (6, 1, None),
            (1, 1, None),
        ]
    );
}

/// The record of a run that an older version started has no entries, and stays readable.
#[test]
fn a_record_without_entries_opens_and_gets_the_next_one() {
    let (_temp, store) = store();
    let (lease, q) = running(&store);
    let registration = lease.registration();
    let record = store.registered_launch(&registration).unwrap();
    let written = serde_json::to_value(&record).unwrap();
    assert!(
        written.get("widths").is_none(),
        "as an older one: {written}"
    );
    let events = lease.subscribe(q, 8, || {}).unwrap();
    assert_eq!(grow(&events, &lease, 1, 4), 4);
    let entry = lease.widths().unwrap().entries[0];
    assert_eq!((entry.threads, entry.memory_bytes), (4, GIB));
    let since = store.registered_launch(&registration).unwrap();
    assert_eq!(since.width_since_ms, Some(entry.at_ms));
    assert_eq!(entry.queue_saw.unwrap().granted, Cores::default());
}

/// A heavy build in the history priced each thread at 4 GiB. The checks
/// that follow it are small, and the machine can give them 28 threads.
#[test]
fn real_use_funds_waiting_checks_above_the_measured_start_without_a_loan() {
    use fastgate_schedule::run_table::Allowance;
    let (_temp, store) = store();
    let (lease, events) = measured_service(&store);
    let (_dir, _run, turns) = crate::run_table::tests::turns(52 * GIB);
    let mut width = lease.threads();
    let mut allowance = Allowance {
        memory: 52 * GIB,
        most: None,
    };
    turns.width(Some(width)).unwrap();
    let launch = |i| case(&turns, i);
    let mut jobs: Vec<_> = (1..=13).map(|i| launch(i).unwrap()).collect();
    let measure = |used| {
        turns
            .measured_look(None, |_| Some(used), None, Duration::from_secs(5))
            .unwrap()
    };
    assert!(ready_cases(&turns, 14, 15).is_none());
    assert_eq!(measure(5 * GIB), (0, true, None));
    events
        .adjust_table(&lease, 28, &|| true, &turns, &mut width, &mut allowance)
        .unwrap();
    assert_eq!(width, 28, "all 28 full charges fit");
    jobs.extend((14..=28).map(|i| launch(i).unwrap()));
    assert_eq!(lease.sync_growth().unwrap(), 28);
    assert_eq!(lease.runner_memory(), 52 * GIB);
    assert!(!lease.borrowed());
    assert_eq!(measure(51 * GIB), (0, false, None));
    jobs.pop().unwrap().end().unwrap();
    assert!(launch(29).is_none());
    for job in jobs {
        job.end().unwrap();
    }
}

fn measured_service(store: &Store) -> (Lease, CapacityEvents) {
    let mut q = Queue::new(store.clone(), model::Limits::fixture(GIB));
    q.probe = Probe::Fixed(Machine::fixed(32, 123 * GIB, 123 * GIB));
    let mut ticket = Ticket::fixture("checks", 28, 55 * GIB);
    ticket.ask.threads_min = 1;
    ticket.ask.grow = Some(model::Growth {
        base: 3 * GIB,
        most: 55 * GIB,
        measured: 4 * GIB,
        ..Default::default()
    });
    ticket.ask.service_bytes = 3 * GIB;
    ticket.ask = ticket.ask.granted(55 * GIB);
    ticket.ask.allow_samples(55 * GIB);
    let record = model::Lease::fixture(ticket, 13);
    let mut launch = LaunchRecord::for_ticket(&record.ticket);
    launch.stage = Stage::Running;
    launch.external_memory = std::num::NonZeroU64::new(3 * GIB);
    launch.slice_dir = Some(store.root().join("run.slice"));
    let file = store
        .write_lease_with_launch(&store.admission().unwrap(), &record, &launch)
        .unwrap();
    let mut lease = Lease::held(&q, record, file, Duration::ZERO, GIB);
    lease.runner_memory = (52 * GIB).into();
    lease.external_memory = 3 * GIB;
    let events = lease.subscribe(q, 28, || {}).unwrap();
    (lease, events)
}

fn case(turns: &crate::run_table::Turns, i: u32) -> Option<crate::run_table::Grant> {
    ready_cases(turns, i, 1)
}

fn ready_cases(
    turns: &crate::run_table::Turns,
    i: u32,
    ready: u32,
) -> Option<crate::run_table::Grant> {
    use fastgate_schedule::run_table::{Next, Takes};
    let next = Next::Case {
        failed: false,
        takes: Takes::Unknown,
    };
    turns
        .launch_ready((&format!("target{i}"), i), next, (3 * GIB / 2, None), ready)
        .unwrap()
}

#[test]
fn a_peer_does_not_erase_an_expansion_paid_for_by_the_native_table() {
    let (_temp, store) = store();
    let (lease, events) = measured_service(&store);
    let _peer = peer(&store, 2);
    let change = |width, wanted, funded| {
        events
            .adjust_checks(
                &lease,
                Use { width, wanted },
                fastgate_schedule::run_table::Demand::funded(funded),
                Ok::<_, Box<fastgate_diag::Diagnostic>>,
            )
            .unwrap()
    };
    assert_eq!(change(13, 28, 24), 24);
    assert_eq!(lease.sync_growth().unwrap(), 24);
    assert_eq!(change(24, 28, 24), 24);
    assert_eq!(lease.runner_memory(), 52 * GIB);
}

#[test]
fn an_idle_peer_does_not_look_new_again_after_admission() {
    let (_temp, store) = store();
    let (lease, q) = running_beside(&store, 32, 28);
    let mut older = model::Lease::fixture(Ticket::fixture("idle", 24, GIB), 24);
    older.grant.at_ms = fastgate_base::time::now_ms() - 1200;
    let _file = store
        .write_lease(&store.admission().unwrap(), &older)
        .unwrap();
    let counters = Counters {
        cpus: 32,
        busy: 1,
        runs: [("run", 1), ("idle", 0)].into(),
    };
    counters.clone().set();
    store.seed_windows(&counters, &[1800, 600], &store.scan().unwrap().leases);
    let events = lease.subscribe(q, 28, || {}).unwrap();
    assert_eq!(grow(&events, &lease, 1, 28), 28);
}

/// The preceding stage filled the CPU grant. A missing slice makes the
/// kernel refuse the additional memory. It must have been asked, and the
/// worker must never be told it may spend the unconfirmed bytes.
#[test]
fn at_the_thread_ceiling_memory_can_still_be_requested_and_refused() {
    use fastgate_schedule::run_table::Allowance;
    let (_temp, store) = store();
    let mut q = Queue::new(store.clone(), model::Limits::fixture(GIB));
    q.probe = Probe::Fixed(Machine::fixed(4, 64 * GIB, 64 * GIB));
    let mut ticket = Ticket::fixture("wave", 4, 6 * GIB);
    ticket.ask.threads_min = 1;
    ticket.ask.service_bytes = 3 * GIB;
    ticket.ask.grow = Some(model::Growth {
        base: 3 * GIB,
        per_thread: 4 * GIB,
        most: 32 * GIB,
        ..Default::default()
    });
    ticket.ask = ticket.ask.granted(6 * GIB);
    ticket.ask.allow_samples(6 * GIB);
    let record = model::Lease::fixture(ticket, 4);
    let mut launch = LaunchRecord::for_ticket(&record.ticket);
    launch.stage = Stage::Running;
    launch.external_memory = std::num::NonZeroU64::new(3 * GIB);
    launch.slice_dir = Some(store.root().join("missing.slice"));
    let file = store
        .write_lease_with_launch(&store.admission().unwrap(), &record, &launch)
        .unwrap();
    let mut lease = Lease::held(&q, record, file, Duration::ZERO, GIB);
    lease.runner_memory = (3 * GIB).into();
    lease.external_memory = 3 * GIB;
    let events = lease.subscribe(q, 4, || {}).unwrap();
    let mut allowance = Allowance {
        memory: 3 * GIB,
        most: None,
    };
    let (_dir, _run, turns) = crate::run_table::tests::turns(allowance.memory);
    let mut width = 4;
    turns.width(Some(width)).unwrap();
    let jobs = [case(&turns, 1).unwrap(), case(&turns, 2).unwrap()];
    assert!(case(&turns, 3).is_none());
    turns
        .measured_look(None, |_| Some(3 * GIB), None, Duration::from_secs(5))
        .unwrap();
    events
        .adjust_table(&lease, 4, &|| true, &turns, &mut width, &mut allowance)
        .unwrap();
    for job in jobs {
        job.end().unwrap();
    }
    assert!(
        lock(&lease.raises).refused,
        "the limit was never asked to grow"
    );
    assert_eq!((width, allowance.memory), (4, 3 * GIB));
    assert_eq!(lease.runner_memory(), 3 * GIB);
}
