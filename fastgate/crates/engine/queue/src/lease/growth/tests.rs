#[cfg(all(test, target_os = "linux"))]
mod late;
#[cfg(all(test, target_os = "linux"))]
mod loan;
#[cfg(all(test, target_os = "linux"))]
mod nested;
mod raise;
#[cfg(all(test, target_os = "linux"))]
mod slice;
mod waiters;
mod widths;

use super::*;
use crate::{Probe, Queue, Store};
use fastgate_base::test_wait::HUNG;
use fastgate_base::widths::{Kind, Width, Widths};
use fastgate_schedule::{Request, Wait};
use model::{Machine, Ticket};
use std::sync::mpsc;

const GIB: u64 = 1 << 30;

/// All of a slot that one run has at a time.
pub(super) fn one_slot() -> model::Slot {
    model::Slot {
        count: 1,
        capacity: 1,
    }
}

fn running(store: &Store) -> (Lease, Queue) {
    running_beside(store, 16, 8)
}

/// A live run on one thread that could use `most`, in the queue of a machine with `threads`.
fn running_beside(store: &Store, threads: u32, most: u32) -> (Lease, Queue) {
    let mut q = Queue::new(store.clone(), model::Limits::fixture(GIB / 4));
    q.probe = Probe::Fixed(Machine::fixed(threads, 64 * GIB, 64 * GIB));
    let mut ticket = Ticket::fixture("run", most, GIB);
    ticket.ask.threads_min = 1;
    let record = model::Lease::fixture(ticket, 1);
    let admission = store.admission().unwrap();
    let mut launch = LaunchRecord::for_ticket(&record.ticket);
    launch.stage = Stage::Running;
    let file = store
        .write_lease_with_launch(&admission, &record, &launch)
        .unwrap();
    let lease = Lease::held(&q, record, file, Duration::ZERO, GIB);
    (lease, q)
}

/// The width of a run of `width` threads after a look for up to `wanted`, when its work holds all it
/// has.
fn grow(events: &CapacityEvents, lease: &Lease, width: u32, wanted: u32) -> u32 {
    let holds = |width| Ok::<_, Box<fastgate_diag::Diagnostic>>(width);
    let next = events.adjust(lease, Use { width, wanted }, holds);
    next.expect("the queue took it")
}

#[test]
fn a_waiter_goes_first_and_its_departure_wakes_growth_without_a_timer() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    let (lease, q) = running(&store);
    let ticket = Ticket::fixture("waiter", 8, GIB);
    let held = store
        .write_ticket(&store.admission().unwrap(), &ticket)
        .unwrap();
    let (send, receive) = mpsc::channel();
    let events = lease
        .subscribe(q, 8, move || {
            let _ = send.send(());
        })
        .unwrap();
    assert_eq!(grow(&events, &lease, 1, 6), 1);
    drop(held);
    receive.recv_timeout(HUNG).expect("release notification");
    assert_eq!(grow(&events, &lease, 1, 6), 6);
    assert!(!lease.borrowed(), "nothing is lent here");
    let scan = store.scan().unwrap();
    let live = scan.registered(&lease.registration()).unwrap();
    assert_eq!(live.charged_threads(), 6);
    assert_eq!(live.lease.grant.memory, GIB);
    let original = store
        .read_lease(&store.lease_path(lease.run()))
        .unwrap()
        .unwrap();
    assert_eq!(original.grant.threads, 1);
    lease.narrow(3).unwrap();
    assert_eq!(store.scan().unwrap().leases[0].charged_threads(), 3);
    assert_eq!(grow(&events, &lease, 3, 8), 3);
}

/// The width of a run after a peer ended. It has a part of the usual budget, on memory that holds
/// three threads by plan and more by what its last run used.
fn width_after_a_release(no_loan: bool) -> u32 {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    let mut q = Queue::new(store.clone(), model::Limits::fixture(GIB / 4).lending(true));
    q.probe = Probe::Fixed(Machine::fixed(6, 64 * GIB, 64 * GIB));
    let mut ticket = Ticket::fixture("run", 6, 12 * GIB);
    ticket.ask.threads_min = 1;
    ticket.ask.no_loan = no_loan;
    ticket.ask.grow = Some(model::Growth {
        per_thread: 4 * GIB,
        measured: 5 * GIB / 3,
        most: 32 * GIB,
        ..Default::default()
    });
    ticket.ask.borrow_by_measure();
    let record = model::Lease::fixture(ticket, 3);
    let file = {
        let mut launch = LaunchRecord::for_ticket(&record.ticket);
        launch.stage = Stage::Running;
        let admission = store.admission().unwrap();
        store
            .write_lease_with_launch(&admission, &record, &launch)
            .unwrap()
    };
    let lease = Lease::held(&q, record, file, Duration::ZERO, 12 * GIB);
    let ceiling = lease.width_limit();
    if ceiling <= lease.threads() {
        return lease.threads();
    }
    let peer = store
        .write_ticket(
            &store.admission().unwrap(),
            &Ticket::fixture("peer", 3, GIB),
        )
        .unwrap();
    let events = lease.subscribe(q, ceiling, || {}).unwrap();
    assert_eq!(grow(&events, &lease, 3, 6), 3);
    assert!(!lease.borrowed());
    drop(peer);
    let width = grow(&events, &lease, 3, 6);
    assert_eq!(lease.borrowed(), width > 3, "more threads than its grant");
    width
}

/// The measure says little about a run that was stopped on more threads than its grant, so it may
/// not widen it within the usual budget either.
#[test]
fn a_run_that_may_not_borrow_grows_by_its_plan_alone() {
    assert_eq!(width_after_a_release(false), 6);
    assert_eq!(width_after_a_release(true), 3);
}

/// The run's result waits for the thread that looks, so a look must not wait for the lock when the
/// work has ended.
#[test]
fn a_look_stops_waiting_for_the_lock_when_the_work_ends() {
    let now = Use {
        width: 1,
        wanted: 6,
    };
    let holds = |width| Ok::<_, Box<fastgate_diag::Diagnostic>>(width);
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    let (lease, q) = running(&store);
    let events = lease.subscribe(q, 8, || {}).unwrap();
    let held = store.admission().unwrap();
    let ended = AtomicBool::new(false);
    let began = Instant::now();
    let runs = || !ended.load(Ordering::Acquire);
    std::thread::scope(|scope| {
        let look = scope.spawn(|| events.adjust_while(&lease, now, &runs, holds));
        std::thread::sleep(Duration::from_millis(50));
        ended.store(true, Ordering::Release);
        assert_eq!(look.join().unwrap().unwrap(), 1);
    });
    assert!(began.elapsed() < Duration::from_secs(8), "it waited on");
    drop(held);
}

#[test]
fn an_expansion_cannot_follow_a_reused_name_or_exceed_its_funded_limit() {
    let mut ticket = Ticket::fixture("run", 8, 4 * GIB);
    ticket.ask.threads_min = 1;
    ticket.ask.grow = Some(model::Growth {
        per_thread: 2 * GIB,
        most: 16 * GIB,
        ..Default::default()
    });
    let mut launch = LaunchRecord::for_ticket(&ticket);
    let mut lease = model::Lease::fixture(ticket, 1);
    launch.expanded_threads = Some(3);
    assert!(launch.apply_width(&mut lease).is_err());
    launch.expanded_threads = Some(2);
    lease.ticket.seq += 1;
    launch.apply_width(&mut lease).unwrap();
    assert_eq!(lease.grant.threads, 1);
}

/// Services hold a part of the grant, so a wider run neither asks for that part nor counts on it.
#[test]
fn a_run_that_shares_its_grant_with_services_grows_within_its_own_part() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    let (mut lease, q) = running(&store);
    let mut record = store.registered_launch(&lease.registration()).unwrap();
    record.external_memory = std::num::NonZeroU64::new(GIB / 4);
    let admission = store.admission().unwrap();
    store
        .write_launch(&admission, lease.run(), &record)
        .unwrap();
    admission.release().unwrap();
    lease.runner_memory = (GIB * 3 / 4).into();
    lease.external_memory = GIB / 4;
    let events = lease.subscribe(q, 8, || {}).unwrap();
    assert_eq!(grow(&events, &lease, 1, 6), 6);
    let record = store.registered_launch(&lease.registration()).unwrap();
    assert_eq!(record.expanded_threads, Some(6));
    assert_eq!(record.expanded_memory, None);
    assert_eq!(lease.runner_memory(), GIB * 3 / 4);
}

/// The threads a run took a moment ago are not idle, however long it had the first ones.
#[test]
fn new_threads_of_a_grown_run_are_not_lent_before_it_could_use_them() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    let (lease, q) = running(&store);
    let idle = || {
        let scan = store.scan().unwrap();
        let live = scan.registered(&lease.registration()).unwrap();
        live.can_share_cpu(0)
    };
    assert!(idle());
    let events = lease.subscribe(q, 8, || {}).unwrap();
    assert_eq!(grow(&events, &lease, 1, 6), 6);
    assert!(!idle());
    let rewrite = |since: Option<u64>| {
        let mut record = store.registered_launch(&lease.registration()).unwrap();
        record.width_since_ms = since;
        let admission = store.admission().unwrap();
        store
            .write_launch(&admission, lease.run(), &record)
            .unwrap();
    };
    // The record is new, and its width is not.
    rewrite(Some(crate::clock::boot_ms().saturating_sub(2_000)));
    assert!(idle());
    // An older version does not write since when, so there the time of the file says it.
    rewrite(None);
    assert!(!idle());
    let record = std::fs::OpenOptions::new()
        .write(true)
        .open(store.launch_path(lease.run()))
        .unwrap();
    let before = std::time::SystemTime::now() - Duration::from_secs(2);
    record.set_modified(before).unwrap();
    assert!(idle());
}

/// The memory a run has now is charged like a grant, and a number it was never funded for is refused.
#[test]
fn a_grown_run_is_charged_for_the_memory_it_has_now() {
    let mut ticket = Ticket::fixture("run", 8, 4 * GIB);
    ticket.ask.threads_min = 1;
    ticket.ask.grow = Some(model::Growth {
        per_thread: 2 * GIB,
        most: 16 * GIB,
        ..Default::default()
    });
    let fixed = ticket.clone();
    ticket.ask = ticket.ask.granted(4 * GIB);
    let read = |ticket: &Ticket, threads, memory| {
        let mut launch = LaunchRecord::for_ticket(ticket);
        (launch.expanded_threads, launch.expanded_memory) = (Some(threads), Some(memory * GIB));
        let mut lease = model::Lease::fixture(ticket.clone(), 1);
        launch.apply_width(&mut lease).ok()?;
        Some((lease.grant.threads, lease.grant.memory / GIB))
    };
    assert_eq!(read(&ticket, 6, 12), Some((6, 12)));
    assert_eq!(read(&ticket, 8, 16), Some((8, 16)));
    assert_eq!(read(&ticket, 7, 12), None, "more threads than its memory");
    assert_eq!(read(&ticket, 8, 17), None, "more than it may grow to");
    assert_eq!(read(&ticket, 1, 3), None, "less than its grant");
    assert_eq!(
        read(&fixed, 6, 12),
        None,
        "its lease says nothing of growth"
    );
    // A program of 0.6.1 knows no such memory, and accepts the width all the same.
    let lease = model::Lease::fixture(ticket, 1);
    assert_eq!(accepted_by_0_6_1(&lease, 4 * GIB), 8);
}

/// The width a program of 0.6.1 accepts for `lease`, by its own rule: as many threads as the memory
/// pays for, until that memory is `growth.most`.
fn accepted_by_0_6_1(lease: &model::Lease, runner_memory: u64) -> u32 {
    let ask = &lease.ticket.ask;
    let growth = ask.grow.unwrap();
    let funded = u32::try_from(runner_memory / growth.per_thread).unwrap();
    let limit = match runner_memory < growth.most {
        true => ask.threads_max.min(funded),
        false => ask.threads_max,
    };
    lease.grant.threads.max(limit)
}

/// Programs of several versions share one queue. One that finds a width it does not accept calls
/// the record damaged, and starts nothing while that run lives.
#[test]
fn an_older_program_accepts_every_width_this_one_borrows() {
    // A start on all 24 threads has 70 GiB of the 100 for the first run, and so 2.9 GiB for a thread.
    for (memory, borrowed) in [(20, 6), (31, 9), (32, 24), (40, 24), (100, 24)] {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::at(temp.path()).unwrap();
        let mut q = Queue::of_a_run(store.clone(), model::Limits::test_defaults());
        q.probe = Probe::Fixed(Machine::fixed(32, 128 * GIB, 128 * GIB));
        let mut own = Request::fixture("run", 24, memory * GIB);
        own.ask.threads_min = 1;
        own.ask.grow = Some(model::Growth {
            per_thread: 4 * GIB,
            most: 100 * GIB,
            ..Default::default()
        });
        let mut peer = Request::fixture("peer", 20, GIB);
        peer.ask.threads_min = 20;
        let peer = q.admit(peer, Wait::No, &mut |_| {}).unwrap();
        let mut lease = q.admit(own, Wait::No, &mut |_| {}).unwrap();
        // The memory for its own work, whatever the grant added to its ask.
        lease.runner_memory = (memory * GIB).into();
        let start = lease.threads();
        let ceiling = lease.record.width_limit(lease.runner_memory());
        peer.release().unwrap();
        assert_eq!(
            ceiling,
            borrowed.max(start),
            "{memory} GiB: {:?}",
            lease.record
        );
        let written = store
            .read_lease(&store.lease_path(lease.run()))
            .unwrap()
            .unwrap();
        let accepted = accepted_by_0_6_1(&written, lease.runner_memory());
        assert!(
            ceiling <= accepted,
            "{memory} GiB: borrows {ceiling}, accepted {accepted}"
        );
        lease.release().unwrap();
    }
}

fn bad_peer(store: &Store, bad_width: bool) -> crate::store::LeaseFile {
    let ticket = Ticket::fixture("bad", 2, GIB);
    let lease = model::Lease::fixture(ticket, 1);
    let admission = store.admission().unwrap();
    let mut record = LaunchRecord::for_ticket(&lease.ticket);
    if bad_width {
        record.expanded_threads = Some(3);
    } else {
        record.registered = Some(lease.ticket.seq + 1);
    }
    store
        .write_lease_with_launch(&admission, &lease, &record)
        .unwrap()
}

#[test]
fn an_unrelated_damaged_entry_withholds_only_the_extra_threads() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    let (lease, q) = running(&store);
    let _peer = bad_peer(&store, false);
    let events = lease.subscribe(q, 8, || {}).unwrap();
    assert!(store.scan().unwrap().require_complete().is_err());
    assert_eq!(grow(&events, &lease, 1, 8), 1);
}

#[test]
fn invalid_expansion_leaves_other_registrations_visible_but_blocks_admission() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    let (lease, _) = running(&store);
    let _peer = bad_peer(&store, true);
    let scan = store.scan().expect("the rest of the queue is readable");
    assert!(scan.registered(&lease.registration()).is_some());
    assert_eq!(scan.damaged.len(), 1);
    assert_eq!(scan.damaged[0].run, "bad");
    assert!(scan.damaged[0].lease);
    assert!(scan.require_complete().is_err());
}

#[test]
fn capacity_notices_ignore_reads_and_heartbeats_but_wake_on_peer_releases() {
    use notify::event::{CreateKind, RemoveKind, RenameMode};
    use std::path::Path;
    let wakes_with = |lends, kind, path: &str| {
        let event = Event::new(kind).add_path(path.into());
        changed(&event, Path::new("leases/own.run"), lends)
    };
    let wakes = |kind, path| wakes_with(false, kind, path);
    let modify = EventKind::Modify(ModifyKind::Any);
    let rename = EventKind::Modify(ModifyKind::Name(RenameMode::To));
    let remove = EventKind::Remove(RemoveKind::File);
    let create = EventKind::Create(CreateKind::File);
    let close = |mode| EventKind::Access(AccessKind::Close(mode));
    assert!(!wakes(modify, "tickets/peer.json"));
    assert!(!wakes(
        EventKind::Access(AccessKind::Open(AccessMode::Read)),
        "leases/peer.json"
    ));
    assert!(!wakes(close(AccessMode::Read), "leases/peer.json"));
    for kind in [modify, create, rename] {
        assert!(!wakes(kind, "leases/own.run"));
    }
    assert!(wakes(close(AccessMode::Write), "leases/peer.json"));
    assert!(wakes(modify, "leases/peer.json"));
    assert!(wakes(remove, "tickets/peer.json"));
    assert!(
        wakes_with(true, create, "tickets/peer.json"),
        "a new waiter"
    );
    assert!(!wakes(create, "tickets/peer.json"), "it can give nothing");
    assert!(wakes(remove, "leases/peer.json"));
    for kind in [create, rename, modify] {
        assert!(wakes(kind, "leases/peer.run"), "{kind:?}");
    }
}

#[test]
fn a_supplemental_claim_under_a_grown_parent_never_inherits_parent_accounting() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    let (lease, q) = running(&store);
    let events = lease.subscribe(q, 8, || {}).unwrap();
    assert_eq!(grow(&events, &lease, 1, 4), 4);

    let mut claim_queue = Queue::new(store.clone(), model::Limits::fixture(GIB / 4));
    claim_queue.probe = Probe::Fixed(Machine::fixed(16, 64 * GIB, 64 * GIB));
    claim_queue.cgroups.clear();
    let mut ask = model::Ask::none();
    ask.slots.insert("claimed".into(), one_slot());
    let _claim = claim_queue
        .grant_supplemental_claim(&lease, ask)
        .expect("grant supplemental claim under grown parent");

    let scan = store.scan().expect("queue scan succeeds");
    scan.require_complete()
        .expect("grown parent plus supplemental claim must not trigger FG8003");
    let claim = scan
        .leases
        .iter()
        .find(|live| live.lease.ticket.supplemental_parent().is_some())
        .expect("supplemental claim lease present");
    assert_eq!(claim.charged_threads(), 0);
    let record = store
        .launch_record(claim.lease.run())
        .expect("read claim launch record")
        .expect("claim launch record exists");
    assert_eq!(record.expanded_threads, None);
    assert_eq!(record.remaining_threads, None);
    assert_eq!(record.external_memory, None);
    assert!(record.external_services.is_empty());
    assert_eq!(record.reservation, None);
    assert_eq!(record.ack, None);
}

fn noted() -> Widths {
    let mut widths = Widths::default();
    widths.push(Width {
        kind: Kind::Changed,
        at_ms: 12,
        threads: 4,
        memory_bytes: GIB,
        runner_memory_bytes: None,
        service_memory_bytes: None,
        queue_saw: None,
    });
    widths
}

fn populated_parent() -> LaunchRecord {
    use crate::scope::SliceOwnership;
    use crate::store::reservation::Reservation;
    use fastgate_exec::isolation::handle::Handle;
    use std::num::NonZeroU64;
    use std::path::PathBuf;

    LaunchRecord {
        format: LaunchRecord::admitted().format,
        stage: Stage::Running,
        boot_id: Some("boot-1".into()),
        registered: Some(10),
        ack: Some("ack-10".into()),
        witness_ack: None,
        slice: Some("fg-run.slice".into()),
        slice_dir: Some(PathBuf::from("/sys/fs/cgroup/fg-run.slice")),
        scope: Some("fg-run.scope".into()),
        slice_ownership: SliceOwnership::Created {
            claim: fastgate_exec::isolation::ownership::description("fixture+abc.ack"),
        },
        supervisor: Some((123, 456)),
        group: Some((789, 1011)),
        unit: Some(Handle::Group {
            leader: fastgate_base::process::Identity {
                pid: 123,
                birth: fastgate_base::process::Birth::Windows { creation: 7 },
            },
        }),
        reservation: Some(Reservation::Returned),
        cases: Some(7),
        expanded_threads: Some(8),
        expanded_memory: None,
        promised_memory: None,
        remaining_threads: Some(4),
        gave_way: true,
        exec_follows: None,
        yielded_to: Vec::new(),
        width_since_ms: Some(12),
        widths: noted(),
        borrowed: true,
        external_memory: NonZeroU64::new(GIB),
        containers: None,
        service_fixed: None,
        service_reading: None,
        used_services: Default::default(),
        external_services: ["pg-1".into()].into_iter().collect(),
    }
}

#[test]
fn supplemental_claim_launch_keeps_tree_identity_and_clears_parent_accounting() {
    let parent = populated_parent();
    let expected = LaunchRecord {
        format: LaunchRecord::admitted().format,
        stage: parent.stage,
        boot_id: parent.boot_id.clone(),
        registered: Some(99),
        ack: None,
        witness_ack: parent.ack.clone(),
        slice: parent.slice.clone(),
        slice_dir: parent.slice_dir.clone(),
        scope: parent.scope.clone(),
        slice_ownership: parent.slice_ownership.clone(),
        supervisor: parent.supervisor,
        group: parent.group,
        unit: parent.unit.clone(),
        reservation: None,
        cases: None,
        expanded_threads: None,
        expanded_memory: None,
        promised_memory: None,
        remaining_threads: None,
        gave_way: false,
        exec_follows: None,
        yielded_to: Vec::new(),
        width_since_ms: None,
        widths: Widths::default(),
        borrowed: false,
        external_memory: None,
        containers: None,
        service_fixed: None,
        service_reading: None,
        used_services: Default::default(),
        external_services: Default::default(),
    };
    assert_eq!(LaunchRecord::for_supplemental_claim(parent, 99), expected);
}

#[test]
fn a_run_with_services_raises_runner_memory_while_keeping_service_memory_apart() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    let limits = model::Limits::fixture(GIB / 4);
    let mut q = Queue::new(store.clone(), limits);
    q.probe = Probe::Fixed(Machine::fixed(16, 64 * GIB, 64 * GIB));
    let mut ticket = Ticket::fixture("run", 8, 6 * GIB);
    ticket.ask.threads_min = 1;
    ticket.ask.shared_memory.insert("pg".into(), 2 * GIB);
    ticket.ask.grow = Some(model::Growth {
        base: 2 * GIB,
        per_thread: 2 * GIB,
        most: 16 * GIB,
        ..Default::default()
    });
    ticket.ask = ticket.ask.granted(6 * GIB);
    let record = model::Lease::fixture(ticket, 1);
    let mut launch = LaunchRecord::for_ticket(&record.ticket);
    launch.stage = Stage::Running;
    launch.slice_dir = Some(store.root().join("run.slice"));
    launch.external_memory = std::num::NonZeroU64::new(2 * GIB);
    let admission = store.admission().unwrap();
    let file = store
        .write_lease_with_launch(&admission, &record, &launch)
        .unwrap();
    admission.release().unwrap();
    let lease = Lease::held(&q, record.clone(), file, Duration::ZERO, GIB);
    assert!(
        lease.raises(),
        "a run with services may still raise its runner memory"
    );

    launch.expanded_threads = Some(4);
    launch.expanded_memory = Some(10 * GIB);
    assert_eq!(launch.runner_memory(&record).unwrap(), 8 * GIB);
    assert_eq!(launch.most_allowed(&record).unwrap(), 14 * GIB);
    let mut applied = record.clone();
    launch.apply_width(&mut applied).unwrap();
    assert_eq!(applied.grant.threads, 4);
    assert_eq!(applied.grant.memory, 10 * GIB);
}

#[test]
fn a_gate_with_services_never_grows_past_the_machines_budget() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    // 16 GiB machine with 4 GiB reserve -> 12 GiB budget.
    let limits = model::Limits::new(
        fastgate_base::amount::Amount::Count(0),
        Some(fastgate_base::amount::Amount::Count(4 * GIB)),
        fastgate_base::amount::Amount::Count(GIB),
        fastgate_base::amount::Amount::Count(0).into(),
        Duration::from_secs(30),
    );
    let mut q = Queue::new(store.clone(), limits);
    q.probe = Probe::Fixed(Machine::fixed(16, 16 * GIB, 16 * GIB));
    let mut ticket = Ticket::fixture("gate", 8, 6 * GIB);
    ticket.ask.threads_min = 1;
    ticket.ask.service_bytes = 2 * GIB;
    ticket.ask.shared_memory.insert("pg".into(), 2 * GIB);
    ticket.ask.grow = Some(model::Growth {
        base: 2 * GIB,
        per_thread: 2 * GIB,
        most: 12 * GIB,
        ..Default::default()
    });
    ticket.ask = ticket.ask.granted(6 * GIB);
    let record = model::Lease::fixture(ticket, 1);
    let mut launch = LaunchRecord::for_ticket(&record.ticket);
    launch.stage = Stage::Running;
    launch.slice_dir = Some(store.root().join("gate.slice"));
    launch.external_memory = std::num::NonZeroU64::new(2 * GIB);
    let admission = store.admission().unwrap();
    let file = store
        .write_lease_with_launch(&admission, &record, &launch)
        .unwrap();
    admission.release().unwrap();
    let mut lease = Lease::held(&q, record, file, Duration::ZERO, GIB);
    lease.runner_memory = (4 * GIB).into();
    lease.external_memory = 2 * GIB;
    let events = lease.subscribe(q, 8, || {}).unwrap();
    let admission = store.admission().unwrap();
    let offer = |sample| {
        events
            .offer(
                &store,
                &admission,
                (1, 8),
                (4 * GIB, 2 * GIB, true),
                sample,
                None,
            )
            .expect("offer")
    };
    let ordinary = offer(None);
    let offer = offer(Some(2));
    assert_eq!(
        (offer.width, offer.memory),
        (ordinary.width, ordinary.memory),
        "a measured step cannot displace a larger ordinary grant"
    );
    assert!(
        offer.memory > 6 * GIB && offer.memory <= 12 * GIB,
        "total charge (runner + service) grows within 12 GiB budget: {offer:?}"
    );
    assert!(
        offer.width > 2 && offer.width <= 5,
        "runner memory <= 10 GiB funds 3..=5 threads at 2 GiB/thread: {offer:?}"
    );
}
