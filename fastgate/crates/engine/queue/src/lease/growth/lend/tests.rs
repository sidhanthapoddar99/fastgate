//! A machine of 16 threads, of which the reserve keeps 4.

use super::*;
use crate::lease::growth::tests::one_slot;
use crate::store::{LeaseFile, Store, TicketFile};
use crate::{Probe, Queue};
use fastgate_base::amount::Amount;
use fastgate_schedule::model;
use std::time::Duration;

const GIB: u64 = 1 << 30;

fn limits() -> model::Limits {
    model::Limits {
        reserve_cpu: Amount::Count(4),
        ..model::Limits::fixture(GIB / 4).lending(true)
    }
}

/// A run granted the 12 threads of the usual budget, with its watch on the queue.
struct Lone {
    store: Store,
    lease: Lease,
    events: CapacityEvents,
    _dir: tempfile::TempDir,
}

fn ticket(run: &str, threads: (u32, u32), seq: u64) -> Ticket {
    let mut ticket = Ticket::fixture(run, threads.1, GIB);
    ticket.ask.threads_min = threads.0;
    ticket.policy.kept.threads = 4;
    ticket.seq = seq;
    ticket
}

impl Lone {
    fn new() -> Self {
        Self::with(ticket("lone", (1, 64), 1))
    }

    /// One that borrowed and then went down to half of the usual budget for another run.
    fn half() -> Self {
        let lone = Self::new();
        assert_eq!(lone.adjust(12, 12), 16);
        let _waits = lone.waits(&ticket("second", (1, 64), 2));
        assert_eq!(lone.adjust(16, 6), 6);
        lone
    }

    fn with(ticket: Ticket) -> Self {
        let dir = tempfile::tempdir().expect("a folder");
        let store = Store::at(dir.path()).expect("a store");
        let mut queue = Queue::new(store.clone(), limits());
        queue.probe = Probe::Fixed(Machine::fixed(16, 64 * GIB, 64 * GIB));
        queue.cgroups.clear();
        let record = model::Lease::fixture(ticket, 12);
        let file = hold(&store, &record, Stage::Running);
        let lease = Lease::held(&queue, record, file, Duration::ZERO, GIB);
        let events = lease.subscribe(queue, 64, || {}).expect("a watch");
        Self {
            store,
            lease,
            events,
            _dir: dir,
        }
    }

    fn adjust(&self, width: u32, held: u32) -> u32 {
        let wanted = 64;
        self.settled(Use { width, wanted }, held)
    }

    /// The new width of a run whose work holds `held` threads by then.
    fn settled(&self, now: Use, held: u32) -> u32 {
        let settle = |_| Ok::<_, Box<Diagnostic>>(held);
        let next = self.events.adjust(&self.lease, now, settle);
        next.expect("adjusted")
    }

    /// What a gate does once its tests ended, with nothing held.
    fn back_to_grant(&self, width: u32) -> u32 {
        let (width, wanted) = (width.min(12), 12);
        self.settled(Use { width, wanted }, 0)
    }

    fn charged(&self) -> u32 {
        let scan = self.store.scan().expect("a scan");
        assert!(scan.damaged.is_empty(), "every reader takes the record");
        let own = scan.registered(&self.lease.registration());
        own.expect("the run").charged_threads()
    }

    fn waits(&self, ticket: &Ticket) -> TicketFile {
        let admission = self.store.admission().expect("the lock");
        self.store.write_ticket(&admission, ticket).expect("waits")
    }

    fn runs(&self, ticket: Ticket, threads: u32) -> LeaseFile {
        hold(
            &self.store,
            &model::Lease::fixture(ticket, threads),
            Stage::Admitted,
        )
    }
}

/// A lease whose command has got to `stage`. One that never started ends with its lock.
fn hold(store: &Store, record: &model::Lease, stage: Stage) -> LeaseFile {
    let mut launch = LaunchRecord::for_ticket(&record.ticket);
    launch.stage = stage;
    let admission = store.admission().expect("the lock");
    let held = store.write_lease_with_launch(&admission, record, &launch);
    held.expect("a lease")
}

#[test]
fn a_lone_run_borrows_and_comes_down_as_its_targets_end() {
    let lone = Lone::new();
    assert_eq!(lone.adjust(12, 12), 16);
    assert_eq!(lone.charged(), 16);

    let second = ticket("second", (1, 64), 2);
    let waits = lone.waits(&second);
    assert_eq!(lone.adjust(16, 16), 6, "the width goes down at once");
    assert_eq!(lone.charged(), 16, "the ledger keeps what targets hold");
    assert_eq!(lone.adjust(6, 11), 6);
    assert_eq!(lone.charged(), 11, "one thread is free for the second run");

    drop(waits);
    let second = lone.runs(second, 1);
    assert_eq!(lone.adjust(6, 9), 6);
    assert_eq!(lone.charged(), 9);
    assert_eq!(lone.adjust(6, 6), 6);
    assert_eq!(lone.charged(), 6);

    second.release().expect("the second run ended");
    assert_eq!(lone.adjust(6, 6), 16, "alone again");
    assert_eq!(lone.charged(), 16);
}

#[test]
fn a_run_that_waits_for_something_else_gets_only_the_reserve_back() {
    let more_memory = |mut ticket: Ticket| {
        ticket.ask.memory = 80 * GIB;
        ticket
    };
    let alone = |mut ticket: Ticket| {
        ticket.ask.alone = true;
        ticket
    };
    for (why, waiter) in [
        ("memory", more_memory(ticket("second", (1, 64), 2))),
        ("the machine to itself", alone(ticket("second", (1, 64), 2))),
        ("more than its part", ticket("second", (8, 8), 2)),
    ] {
        let lone = Lone::new();
        assert_eq!(lone.adjust(12, 12), 16);
        let _waits = lone.waits(&waiter);
        assert_eq!(lone.adjust(16, 16), 12, "{why}");
    }
}

#[test]
fn a_run_that_never_borrowed_shares_without_releasing_busy_threads() {
    let lone = Lone::new();
    let _waits = lone.waits(&ticket("second", (1, 64), 2));
    assert_eq!(lone.adjust(12, 12), 6);
    assert_eq!(lone.charged(), 12);
}

/// A second run that just started has not taken the rest of its part yet. Later, what is still
/// free is left over.
#[test]
fn threads_given_back_are_taken_again_only_once_the_other_run_had_its_time() {
    let lone = Lone::new();
    lone.adjust(12, 12);
    let second = ticket("second", (1, 64), 2);
    let mut young = model::Lease::fixture(second, 1);
    young.grant.at_ms = fastgate_base::time::now_ms();
    let held = hold(&lone.store, &young, Stage::Admitted);
    assert_eq!(lone.adjust(16, 16), 6);
    assert_eq!(lone.adjust(6, 6), 6, "it is down");
    assert_eq!(lone.adjust(6, 6), 6, "the other run is young");
    held.release().expect("released");
    let _old = lone.runs(ticket("older", (1, 64), 3), 1);
    assert_eq!(lone.adjust(6, 6), 11);
}

/// The gate keeps what is left after its tests: the rest runs another run's work now.
#[test]
fn a_gate_gives_back_what_it_borrowed_and_never_takes_threads_of_another_run() {
    let lone = Lone::new();
    lone.adjust(12, 12);
    assert_eq!(lone.back_to_grant(16), 12);
    assert_eq!(lone.charged(), 12);

    lone.adjust(12, 12);
    let second = lone.waits(&ticket("second", (1, 64), 2));
    lone.adjust(16, 6);
    assert_eq!(lone.charged(), 6);
    drop(second);
    let second = lone.runs(ticket("second", (1, 64), 2), 6);
    assert_eq!(lone.back_to_grant(6), 6);
    assert_eq!(
        lone.charged(),
        6,
        "with the six of the second run, the budget"
    );

    second.release().expect("the second run ended");
    assert_eq!(lone.back_to_grant(6), 12, "nobody has them now");
}

/// Every change has what the queue saw at the look that brought it.
#[test]
fn a_run_notes_what_it_borrows_and_what_it_gives_back_to_another() {
    let lone = Lone::new();
    lone.adjust(12, 12);
    let second = lone.runs(ticket("second", (1, 2), 2), 2);
    let waits = lone.waits(&ticket("third", (1, 64), 3));
    let width = lone.adjust(16, 5);
    assert_eq!(lone.adjust(width, 5), width, "no change, no entry");
    let widths = lone.lease.widths().expect("its changes").entries;
    let told = |at: usize| {
        let (width, saw) = (widths[at], widths[at].queue_saw.expect("a look"));
        (width.threads, width.memory_bytes, saw.granted.number())
    };
    assert_eq!(widths.len(), 2, "{widths:?}");
    assert_eq!(
        (told(0), told(1)),
        ((16, GIB, 0.0), (width.max(5), GIB, 2.0))
    );
    drop((waits, second));
}

/// What has not started yet is held to the new width before another run can see free threads.
#[test]
fn the_new_width_is_settled_before_the_ledger_goes_down() {
    let lone = Lone::new();
    lone.adjust(12, 12);
    let _waits = lone.waits(&ticket("second", (1, 64), 2));
    let mut seen = None;
    let now = Use {
        width: 16,
        wanted: 64,
    };
    let next = lone.events.adjust(&lone.lease, now, |next| {
        let own = lone.store.registered_launch(&lone.lease.registration())?;
        seen = Some((next, own.charged_width(12)));
        Ok::<_, Box<Diagnostic>>(4)
    });
    assert_eq!(next.expect("adjusted"), 6);
    assert_eq!(seen, Some((6, 16)));
    assert_eq!(lone.charged(), 6);
}

/// A build beside other targets can hold more than the run's threads. That is the run's own
/// affair: it is never charged for more than before.
#[test]
fn what_the_work_holds_never_raises_the_charge() {
    let lone = Lone::new();
    lone.adjust(12, 12);
    let _waits = lone.waits(&ticket("second", (1, 64), 2));
    assert_eq!(lone.adjust(16, 30), 6);
    assert_eq!(lone.charged(), 16);
    lone.adjust(6, 9);
    lone.adjust(6, 14);
    assert_eq!(lone.charged(), 9);
}

#[test]
fn a_run_that_could_not_settle_keeps_its_charge() {
    let lone = Lone::new();
    lone.adjust(12, 12);
    let _waits = lone.waits(&ticket("second", (1, 64), 2));
    let now = Use {
        width: 16,
        wanted: 64,
    };
    let unread = |_| Err(crate::store::unknown(lone.lease.run(), "unread"));
    let next = lone.events.adjust(&lone.lease, now, unread);
    assert!(next.is_err());
    assert_eq!(lone.charged(), 16);
}

/// The work gets more threads only once the ledger is charged for them. Here the record cannot be
/// written, so another run may take the threads that this one was about to borrow.
#[test]
fn a_loan_that_could_not_be_charged_gives_the_work_no_thread() {
    let lone = Lone::new();
    let record = lone.store.launch_path(lone.lease.run());
    let aside = lone.store.dir("").join("aside");
    let slots = std::cell::Cell::new(12);
    let now = Use {
        width: 12,
        wanted: 64,
    };
    let next = lone.events.adjust(&lone.lease, now, |next| {
        slots.set(next);
        std::fs::rename(&record, &aside).expect("moved away");
        std::fs::create_dir(&record).expect("no file can take its place");
        Ok::<_, Box<Diagnostic>>(12)
    });
    assert!(next.is_err(), "it was not written");
    assert_eq!(slots.get(), 12);
    std::fs::remove_dir(&record).expect("empty");
    std::fs::rename(&aside, &record).expect("moved back");
    assert_eq!(lone.charged(), 12);
    assert_eq!(lone.adjust(12, 12), 16, "the next look borrows");
}

/// The run keeps its width and its charge, so nothing it still owes counts as given back.
#[test]
fn a_look_the_queue_could_not_take_settles_nothing_and_the_next_one_does() {
    let mut lone = Lone::new();
    lone.adjust(12, 12);
    let _waits = lone.waits(&ticket("second", (1, 64), 2));
    let now = Use {
        width: 16,
        wanted: 64,
    };
    let known = lone.events.registration.clone();
    lone.events.registration.seq += 1;
    let never = |_| -> Result<u32> { panic!("the work settled on a width nobody gave") };
    let next = lone.events.adjust(&lone.lease, now, never);
    assert_eq!(next.expect("no fault"), 16);
    assert_eq!(lone.charged(), 16);
    lone.events.registration = known;
    assert_eq!(lone.adjust(16, 3), 6, "the next look settles");
    assert_eq!(lone.charged(), 6);
}

#[test]
fn a_nested_run_and_a_claim_of_names_leave_the_run_alone() {
    let lone = Lone::new();
    let mut child = ticket("child", (1, 4), 2);
    child.parent = Some(lone.lease.registration());
    let _child = lone.waits(&child);
    let mut claim = ticket("claim", (0, 0), 3);
    claim.ask.memory = 0;
    let _claim = lone.runs(claim, 0);
    assert_eq!(lone.adjust(12, 12), 16);
}

#[test]
fn an_entry_nobody_can_read_changes_nothing() {
    let lone = Lone::new();
    let bad = lone.store.dir("leases").join("bad.json");
    std::fs::write(bad, "{").expect("a damaged entry");
    assert_eq!(lone.adjust(12, 12), 12);
}

/// A run that borrowed held its grant. One that went below it for another run did not, also once it
/// is wide again, so its memory is no measure for its grant.
#[test]
fn a_run_that_went_below_its_grant_no_longer_says_what_its_threads_use() {
    let lone = Lone::new();
    assert_eq!(lone.lease.held_threads(), Some(12));
    assert!(!lone.lease.borrowed());
    assert_eq!(lone.adjust(12, 12), 16);
    assert!(lone.lease.borrowed());
    assert_eq!(lone.lease.held_threads(), Some(12));
    let waits = lone.waits(&ticket("second", (1, 64), 2));
    assert_eq!(lone.adjust(16, 16), 6);
    assert_eq!(lone.lease.held_threads(), None, "the width went down");
    assert_eq!(lone.adjust(6, 4), 6);
    assert!(lone.lease.borrowed(), "also once it gave them back");
    drop(waits);
    assert_eq!(lone.adjust(6, 6), 16);
    assert_eq!(lone.lease.held_threads(), None);
}

/// Only a run that can give threads back takes any of the reserve. The first step, which never gives
/// any back, stays within the usual budget on a machine that lends too.
#[test]
fn the_usual_part_takes_nothing_of_the_reserve() {
    let lone = Lone::new();
    let now = Use {
        width: 12,
        wanted: 64,
    };
    let usual = lone
        .events
        .within_usual(&lone.lease, now, &|| true, Work::Fixed);
    assert_eq!(usual.expect("the lock"), 12);
    assert_eq!(lone.adjust(12, 12), 16);
}

/// A loan brings no memory, so it goes only as far as the run's memory reaches, however high the
/// watch may let it grow in other ways. Beyond that every program calls the record damaged.
#[test]
fn a_loan_stays_within_the_memory_the_run_has() {
    let mut own = ticket("lone", (1, 64), 1);
    own.ask.grow = Some(model::Growth {
        per_thread: GIB / 14,
        most: 4 * GIB,
        ..Default::default()
    });
    let lone = Lone::with(own);
    assert_eq!(lone.adjust(12, 12), 14);
    assert!(lone.store.scan().unwrap().damaged.is_empty());
}

/// A run that waits for a slot takes no thread meanwhile, so it keeps nobody narrow. The next one at
/// the slot finds its floor free, a quarter of the budget.
#[test]
fn a_waiter_at_a_slot_does_not_keep_a_run_down_that_gave_way() {
    let lone = Lone::half();
    let at_the_slot = |run: &str, seq| {
        let mut ticket = ticket(run, (1, 64), seq);
        ticket.who.project = "other".into();
        ticket.ask.slots.insert("db".into(), one_slot());
        ticket
    };
    let _holds = lone.runs(at_the_slot("holds", 3), 2);
    let _waits = lone.waits(&at_the_slot("waits", 4));
    assert_eq!(lone.adjust(6, 6), 6, "it is down");
    assert!(!lone.events.borrows());
    assert_eq!(lone.adjust(6, 6), 7, "two are held and three kept");
}

/// The threads a run takes again after it gave them back were idle until now only because nobody
/// had them.
#[test]
fn threads_a_run_takes_again_count_as_used_before_it_could_use_them() {
    let lone = Lone::half();
    let _other = lone.runs(ticket("other", (1, 64), 3), 1);
    lone.adjust(6, 6);
    assert_eq!(lone.adjust(6, 6), 11);
    let scan = lone.store.scan().expect("a scan");
    let own = scan.registered(&lone.lease.registration());
    assert!(!own.expect("the run").can_share_cpu(0));
}

/// Another program took cores, so the run that is alone again stays below the threads its work still
/// holds. It has to come down from them before it counts as a run that never borrowed.
#[test]
fn a_run_that_holds_more_than_its_width_still_borrows() {
    let mut lone = Lone::new();
    assert_eq!(lone.adjust(12, 12), 16);
    let waits = lone.waits(&ticket("second", (1, 64), 2));
    assert_eq!(lone.adjust(16, 11), 6);
    drop(waits);
    let mut busy = Machine::fixed(16, 64 * GIB, 64 * GIB);
    busy.busy_threads = 24.0;
    lone.events.queue.probe = Probe::Fixed(busy);
    let width = lone.adjust(6, 11);
    assert!(width < 11, "{width}");
    assert_eq!(lone.charged(), 11);
    assert!(lone.events.borrows());
}

/// The run's result waits for the thread that looks, so a look that finds the lock taken must not
/// wait for it when the work has ended. A run below the usual budget asks for the lock twice.
#[test]
fn a_look_stops_waiting_for_the_lock_when_the_work_ends() {
    let lone = Lone::new();
    let _held = lone.store.admission().expect("the lock");
    for width in [6, 12] {
        let ended = std::sync::atomic::AtomicBool::new(false);
        let runs = || !ended.load(Ordering::Acquire);
        let never = |_| -> Result<u32> { panic!("the work settled on a width nobody gave") };
        let now = Use { width, wanted: 64 };
        let began = std::time::Instant::now();
        std::thread::scope(|scope| {
            let look = scope.spawn(|| lone.events.adjust_while(&lone.lease, now, &runs, never));
            std::thread::sleep(Duration::from_millis(50));
            ended.store(true, Ordering::Release);
            assert_eq!(look.join().expect("no panic").expect("no fault"), width);
        });
        assert!(began.elapsed() < Duration::from_secs(8), "it waited on");
    }
}

/// A run whose record is lost may have borrowed, but only on a machine that lends.
#[test]
fn a_stop_counts_as_one_on_a_loan_only_where_the_machine_lends() {
    let lone = Lone::new();
    std::fs::remove_file(lone.store.launch_path(lone.lease.run())).expect("the record");
    assert!(lone.lease.borrowed(), "nobody can tell");
    for lends in [false, true] {
        let history = || {
            let history = lone.store.workload_history("p", "t", model::Class::Suite);
            history.expect("a history")
        };
        let recorded = history().record_runner_stop(&lone.lease, lends, None);
        recorded.expect("recorded");
        assert_eq!(history().stopped_on_loan(), lends);
    }
}

#[test]
fn changed_reserve_limits_new_work_before_live_threads_return() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join(fastgate_base::config_files::MAIN);
    let mut store = Store::at(dir.path()).unwrap();
    store.fixture_reserve(dir.path(), |home| {
        let cpu = std::fs::read_to_string(home.join(fastgate_base::config_files::MAIN)).unwrap();
        Ok(model::Limits {
            reserve_cpu: Amount::Count(cpu.parse().unwrap()),
            ..limits().lending(false)
        })
    });
    let mut queue = Queue::new(store.clone(), limits().lending(false));
    queue.probe = Probe::Fixed(Machine::fixed(16, 64 * GIB, 64 * GIB));
    let mut t = ticket("live", (1, 16), 1);
    t.who.home = store.home().map(str::to_owned);
    let mut record = model::Lease::fixture(t, 12);
    record.kept = Some(record.ticket.policy.kept);
    let file = hold(&store, &record, Stage::Running);
    let lease = Lease::held(&queue, record, file, Duration::ZERO, GIB);
    let events = lease.subscribe(queue, 16, || {}).unwrap();
    let lone = Lone {
        store,
        lease,
        events,
        _dir: dir,
    };
    let memory = lone.lease.runner_memory();
    std::fs::write(&config, "10").unwrap();
    assert_eq!(lone.adjust(12, 12), 6);
    assert_eq!(lone.charged(), 12);
    assert_eq!(lone.adjust(6, 6), 6);
    assert_eq!(lone.charged(), 6);
    std::fs::write(&config, "0").unwrap();
    assert_eq!(lone.adjust(6, 6), 16);
    assert_eq!(lone.charged(), 16);
    assert_eq!(lone.lease.runner_memory(), memory);
}

#[test]
fn ordinary_capacity_returns_to_a_peer_and_recovers_after_exit() {
    let mut lone = Lone::new();
    lone.events.queue.limits.lends = false;
    let second = ticket("second", (1, 64), 2);
    let waits = lone.waits(&second);
    assert_eq!(lone.adjust(12, 12), 6);
    assert_eq!(lone.charged(), 12, "do not give away a running compiler");
    assert_eq!(lone.adjust(6, 8), 6);
    assert_eq!(lone.charged(), 8);
    let record = lone
        .store
        .registered_launch(&lone.lease.registration())
        .unwrap();
    assert_eq!(record.sharing.returned, 4);
    assert_eq!(record.sharing.for_runs, ["second"]);
    assert_eq!(lone.adjust(6, 6), 6);
    assert_eq!(lone.charged(), 6);
    drop(waits);
    let peer = lone.runs(second, 6);
    assert_eq!(lone.adjust(6, 6), 6);
    peer.release().unwrap();
    assert_eq!(lone.adjust(6, 6), 12);
    assert_eq!(lone.charged(), 12);
}

#[test]
fn ordinary_capacity_stays_put_for_an_unrelated_wait() {
    let mut lone = Lone::new();
    lone.events.queue.limits.lends = false;
    let mut too_large = ticket("large", (1, 64), 2);
    too_large.ask.memory = 80 * GIB;
    let _waits = lone.waits(&too_large);
    assert_eq!(lone.adjust(12, 12), 12);
    assert_eq!(lone.charged(), 12);
}

#[test]
fn an_ordinary_run_regrows_beside_a_waiter_for_a_busy_slot() {
    let mut lone = Lone::new();
    lone.events.queue.limits.lends = false;
    let waits = lone.waits(&ticket("second", (1, 64), 2));
    assert_eq!(lone.adjust(12, 6), 6);
    drop(waits);
    let mut holder = ticket("holds", (1, 2), 3);
    let mut waiter = ticket("waits", (1, 64), 4);
    for t in [&mut holder, &mut waiter] {
        t.who.project = "other".into();
        t.ask.slots.insert("db".into(), one_slot());
    }
    let _holds = lone.runs(holder, 2);
    let _waits = lone.waits(&waiter);
    assert_eq!(lone.adjust(6, 6), 7, "two held, three left for the slot");
}
